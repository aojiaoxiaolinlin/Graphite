use super::*;
use animation_asset::{Clip, Definition, Mode, ParameterType, Slot, VERSION};
use std::collections::BTreeSet;

impl Player {
	pub fn compile(mut asset: Asset) -> Result<Self> {
		if asset.version != VERSION {
			return Err(Error::Version(asset.version));
		}
		if asset.ticks_per_second == 0 {
			return Err(Error::Invalid("ticksPerSecond must be positive".into()));
		}
		let ids = index("definition", asset.definitions.iter().map(|d| &d.id))?;
		let root = lookup(&ids, "root definition", &asset.root)?;
		let mut plans = Vec::new();
		for definition in &mut asset.definitions {
			for clip in &mut definition.clips {
				clip.markers.sort_by_key(|marker| marker.time);
			}
			plans.push(Plan::build(definition, &ids)?);
		}

		// Resolve every definition, including ones outside the selected root.
		let dependencies = plans.iter().map(|plan| plan.children.iter().map(|child| child.definition).collect()).collect();
		dependency_order("definition", dependencies, |i| &asset.definitions[i].id)?;
		let mut clocks = Names::new();
		for (i, definition) in asset.definitions.iter().enumerate() {
			let compiler = ClipCompiler {
				asset: &asset,
				plans: &plans,
				definition,
				plan: &plans[i],
			};
			plans[i].clips = definition.clips.iter().map(|clip| compiler.compile(clip, &mut clocks)).collect::<Result<_>>()?;
		}

		let mut nodes = vec![Node { definition: root, first_child: 0 }];
		let mut next = 0;
		while next < nodes.len() {
			let children = &plans[nodes[next].definition].children;
			// Even a small, acyclic graph can expand exponentially.
			if nodes.len() + children.len() > 1_000_000 {
				return Err(Error::Invalid("expanded instance count exceeds 1,000,000".into()));
			}
			nodes[next].first_child = nodes.len();
			nodes.extend(children.iter().map(|child| Node {
				definition: child.definition,
				first_child: 0,
			}));
			next += 1;
		}
		Ok(Self { asset, plans, nodes, clocks })
	}
}

fn insert<T>(names: &mut Names<T>, kind: &'static str, id: &str, value: T) -> Result<()> {
	if id.is_empty() {
		return Err(Error::Invalid(format!("empty {kind} ID")));
	}
	if names.insert(id.to_owned(), value).is_some() {
		return Err(Error::Duplicate { kind, id: id.to_owned() });
	}
	Ok(())
}

fn index<'a>(kind: &'static str, ids: impl Iterator<Item = &'a String>) -> Result<Names> {
	let mut names = Names::new();
	for (i, id) in ids.enumerate() {
		insert(&mut names, kind, id, i)?;
	}
	Ok(names)
}

fn intern(names: &mut Names, id: &str) -> usize {
	let next = names.len();
	*names.entry(id.to_owned()).or_insert(next)
}

fn clock(clocks: &mut Names, id: Option<&str>) -> Result<Option<usize>> {
	if id == Some("") {
		return Err(Error::Invalid("empty timeChannel".into()));
	}
	Ok(id.map(|name| intern(clocks, name)))
}

/// Iterative postorder traversal handles deep hierarchies without using the call stack.
fn dependency_order<'a>(kind: &'static str, dependencies: Vec<Vec<usize>>, name: impl Fn(usize) -> &'a str) -> Result<Vec<usize>> {
	let mut active = vec![false; dependencies.len()];
	let mut done = vec![false; dependencies.len()];
	let mut order = Vec::with_capacity(dependencies.len());
	let mut stack = Vec::new();
	for start in 0..dependencies.len() {
		stack.push((start, false));
		while let Some((node, leaving)) = stack.pop() {
			if done[node] {
				continue;
			}
			if leaving {
				active[node] = false;
				done[node] = true;
				order.push(node);
			} else if active[node] {
				let mut path: Vec<_> = stack.iter().filter(|(_, exit)| *exit).skip_while(|(id, _)| *id != node).map(|(id, _)| name(*id).to_owned()).collect();
				path.push(name(node).to_owned());
				return Err(Error::Cycle { kind, path });
			} else {
				active[node] = true;
				stack.push((node, true));
				stack.extend(dependencies[node].iter().map(|&child| (child, false)));
			}
		}
	}
	Ok(order)
}

impl Binding {
	fn new(parent: Option<usize>, local: Transform) -> Result<Self> {
		if !local.rotation.is_finite() || !finite(local.translation) || !finite(local.scale) {
			return Err(Error::Invalid("non-finite transform".into()));
		}
		Ok(Self { parent, local })
	}
}

fn finite([x, y]: [f64; 2]) -> bool {
	x.is_finite() && y.is_finite()
}

impl Plan {
	fn build(def: &Definition, ids: &Names) -> Result<Self> {
		let parameters = index("parameter", def.parameters.iter().map(|p| &p.name))?;
		for parameter in &def.parameters {
			if parameter.name == "time" {
				return Err(Error::Invalid("'time' is reserved for the clip clock".into()));
			}
			if !parameter.accepts(parameter.default) {
				return Err(Error::Parameter(parameter.name.clone()));
			}
		}
		let clip_ids = index("clip", def.clips.iter().map(|c| &c.name))?;
		let joints = index("joint", def.joints.iter().map(|j| &j.id))?;
		let joint = |id: &str| lookup(&joints, "joint", id);
		let mut targets = Names::new();
		let mut transforms = Vec::new();
		for item in &def.joints {
			insert(&mut targets, "target", &item.id, Target::Transform(transforms.len()))?;
			transforms.push(Binding::new(item.parent.as_deref().map(joint).transpose()?, item.rest)?);
		}
		let parents = transforms.iter().map(|binding| binding.parent.into_iter().collect()).collect();
		let mut order = dependency_order("joint", parents, |i| &def.joints[i].id)?;
		for socket in &def.sockets {
			insert(&mut targets, "target", &socket.id, Target::Transform(transforms.len()))?;
			order.push(transforms.len());
			transforms.push(Binding::new(Some(joint(&socket.joint)?), socket.local)?);
		}
		let mut slots = Vec::new();
		for slot in &def.slots {
			insert(&mut targets, "target", &slot.id, Target::Slot(slots.len()))?;
			slots.push(SlotPlan::build(slot, slot.joint.as_deref().map(joint).transpose()?, &transforms[..def.joints.len()])?);
		}
		let mut children = Vec::new();
		for child in &def.instances {
			let parent = match &child.parent {
				None => None,
				Some(id) => match targets.get(id) {
					Some(Target::Transform(i)) => Some(*i),
					_ => {
						return Err(Error::Unknown {
							kind: "joint or socket",
							id: id.clone(),
						});
					}
				},
			};
			insert(&mut targets, "target", &child.id, Target::Child(children.len()))?;
			children.push(ChildPlan {
				definition: lookup(ids, "definition", &child.definition)?,
				binding: Binding::new(parent, child.local)?,
			});
		}
		let mut plan = Self {
			parameters,
			targets,
			clip_ids,
			transforms,
			order,
			slots,
			children,
			clips: Vec::new(),
			layers: Vec::new(),
			ik: Vec::new(),
			skins: Names::new(),
		};
		plan.compile_rig(def)?;
		Ok(plan)
	}

	fn compile_rig(&mut self, def: &Definition) -> Result<()> {
		// A terminal editor joint may have been published as a socket.
		let transform = |id: &str| match lookup(&self.targets, "rig transform", id)? {
			Target::Transform(i) => Ok(i),
			_ => Err(Error::Invalid(format!("{id}: expected joint or socket"))),
		};
		let mut tips = BTreeSet::new();
		for ik in &def.rig.two_bone_ik {
			let root = transform(&ik.root)?;
			let mid = transform(&ik.mid)?;
			let tip = transform(&ik.tip)?;
			if !tips.insert(tip) || ik.target.x == ik.target.y || !(0.0..=1.).contains(&ik.weight) {
				return Err(Error::Invalid(format!("{}: invalid IK constraint", ik.tip)));
			}
			for (parent, child) in [(root, mid), (mid, tip)] {
				let bone = &self.transforms[child];
				if bone.parent != Some(parent) || bone.local.translation == [0.; 2] {
					return Err(Error::Invalid(format!("{}: expected two consecutive nonzero bones", ik.tip)));
				}
			}
			let x = scalar(self, def, &ik.target.x)?;
			let y = scalar(self, def, &ik.target.y)?;
			self.ik.push(IkPlan { root, mid, tip, x, y });
		}
		for (name, mapping) in &def.rig.skins {
			if name.trim().is_empty() || mapping.is_empty() {
				return Err(Error::Invalid(format!("empty skin or skin name '{name}'")));
			}
			let mut remap = BTreeMap::new();
			for (id, drawing) in mapping {
				let Target::Slot(slot) = lookup(&self.targets, "skin slot", id)? else {
					return Err(Error::Invalid(format!("{id}: expected skin slot")));
				};
				remap.insert(slot, lookup(&self.slots[slot].attachments, "skin attachment", drawing)?);
			}
			self.skins.insert(name.clone(), remap);
		}
		let mut ids = BTreeSet::new();
		for layer in &def.rig.layers {
			if layer.id.trim().is_empty() || !ids.insert(&layer.id) || !(0.0..=1.).contains(&layer.weight) || layer.mask.is_empty() {
				return Err(Error::Invalid(format!("{}: invalid motion layer", layer.id)));
			}
			let clip = lookup(&self.clip_ids, "motion layer clip", &layer.clip)?;
			let mut mask = Vec::new();
			let mut seen = BTreeSet::new();
			for id in &layer.mask {
				if !seen.insert(id) {
					return Err(Error::Duplicate { kind: "masked joint", id: id.clone() });
				}
				mask.push(Target::Transform(transform(id)?));
			}
			self.layers.push(LayerPlan { clip, mask });
		}
		Ok(())
	}
}

impl SlotPlan {
	fn build(slot: &Slot, parent: Option<usize>, joints: &[Binding]) -> Result<Self> {
		let binding = Binding::new(parent, slot.local)?;
		let attachments = index("attachment", slot.attachments.iter().map(|a| &a.id))?;
		let default = slot.default_attachment.as_ref().map(|id| lookup(&attachments, "attachment", id)).transpose()?;
		let mut weights = Names::new();
		let mut drawings = Vec::new();
		for art in &slot.attachments {
			if !art.points.iter().copied().all(finite) {
				return Err(Error::Invalid(format!("{}: non-finite point", art.id)));
			}
			index("morph", art.morphs.iter().map(|m| &m.name))?;
			let mut indices = Vec::new();
			for morph in &art.morphs {
				let mut points = BTreeSet::new();
				for offset in &morph.offsets {
					if offset.point >= art.points.len() || !finite(offset.delta) || !points.insert(offset.point) {
						return Err(Error::Invalid(format!("{}: invalid or repeated point {} in {}", art.id, offset.point, morph.name)));
					}
				}
				indices.push(intern(&mut weights, &morph.name));
			}
			index("surface socket", art.surface_sockets.iter().map(|s| &s.id))?;
			drawings.push(geometry::DrawingPlan::build(art, indices, joints)?);
		}
		Ok(Self {
			binding,
			attachments,
			default,
			weights,
			drawings,
		})
	}
}

struct ClipCompiler<'a> {
	asset: &'a Asset,
	plans: &'a [Plan],
	definition: &'a Definition,
	plan: &'a Plan,
}

fn scalar(plan: &Plan, definition: &Definition, id: &str) -> Result<usize> {
	let i = lookup(&plan.parameters, "parameter", id)?;
	if definition.parameters[i].kind != ParameterType::Scalar {
		return Err(Error::Type(id.to_owned()));
	}
	Ok(i)
}

impl ClipCompiler<'_> {
	fn compile(&self, clip: &Clip, clocks: &mut Names) -> Result<ClipPlan> {
		if clip.duration == 0 {
			return Err(Error::Invalid(format!("{}: zero duration", clip.name)));
		}
		for marker in &clip.markers {
			if marker.name.is_empty() || marker.time > clip.duration {
				return Err(Error::Invalid(format!("{}: invalid marker '{}'", clip.name, marker.name)));
			}
		}
		let mut inputs = Vec::new();
		for (i, sampler) in clip.samplers.iter().enumerate() {
			curve::validate(sampler, clip.duration).map_err(|reason| Error::Invalid(format!("{} sampler {i}: {reason}", clip.name)))?;
			inputs.push(if sampler.input == "time" {
				Input::Time(clock(clocks, sampler.time_channel.as_deref())?)
			} else {
				Input::Parameter(scalar(self.plan, self.definition, &sampler.input)?)
			});
		}
		Ok(ClipPlan {
			inputs,
			tracks: self.tracks(clip)?,
			exposures: self.exposures(clip)?,
			children: self.children(clip, clocks)?,
		})
	}

	fn tracks(&self, clip: &Clip) -> Result<Vec<Track>> {
		let parameter = |id: &str| scalar(self.plan, self.definition, id);
		let mut tracks = Vec::new();
		let mut writes = BTreeSet::new();
		for channel in &clip.channels {
			let target = lookup(&self.plan.targets, "target", &channel.target)?;
			let property = self.property(target, &channel.property)?;
			if !writes.insert((&channel.target, &channel.property)) {
				return Err(Error::DuplicateWrite {
					clip: clip.name.clone(),
					target: channel.target.clone(),
					property: channel.property.clone(),
				});
			}
			let source = match (channel.sampler, &channel.parameter) {
				(Some(i), None) if i < clip.samplers.len() => Source::Sampler(i),
				(Some(i), None) => return Err(Error::Unknown { kind: "sampler", id: i.to_string() }),
				(None, Some(id)) => Source::Parameter(parameter(id)?),
				_ => return Err(Error::Invalid(format!("{}: expected one sampler or parameter", clip.name))),
			};
			let scale_by = channel.scale_by.as_deref().map(parameter).transpose()?;
			tracks.push(Track { source, scale_by, target, property });
		}
		Ok(tracks)
	}

	fn children(&self, clip: &Clip, clocks: &mut Names) -> Result<Vec<ChildTrack>> {
		let mut children = Vec::new();
		let mut bound = BTreeSet::new();
		for child in &clip.children {
			let Some(&Target::Child(instance)) = self.plan.targets.get(&child.instance) else {
				return Err(Error::Unknown {
					kind: "instance",
					id: child.instance.clone(),
				});
			};
			if !bound.insert(instance) {
				return Err(Error::Duplicate {
					kind: "child binding",
					id: child.instance.clone(),
				});
			}
			let end = child.end.unwrap_or(clip.duration);
			if child.start >= end || end > clip.duration || !child.rate.is_finite() || !(f64::from(end - child.start) * child.rate).is_finite() {
				return Err(Error::Invalid(format!("{}: invalid time mapping for {}", clip.name, child.instance)));
			}
			let def = self.plan.children[instance].definition;
			let clip_index = lookup(&self.plans[def].clip_ids, "child clip", &child.clip)?;
			if child.mode == Mode::Fixed && child.time_channel.is_some() {
				return Err(Error::Invalid(format!("{}: fixed child cannot bind a clock", child.instance)));
			}
			children.push(ChildTrack {
				instance,
				clip: clip_index,
				clock: clock(clocks, child.time_channel.as_deref())?,
			});
		}
		Ok(children)
	}

	fn property(&self, target: Target, id: &str) -> Result<Property> {
		match target {
			Target::Transform(_) => match id {
				"x" => Ok(Property::X),
				"y" => Ok(Property::Y),
				"rotation" => Ok(Property::Rotation),
				"scaleX" => Ok(Property::ScaleX),
				"scaleY" => Ok(Property::ScaleY),
				_ => Err(Error::Unknown {
					kind: "transform property",
					id: id.to_owned(),
				}),
			},
			Target::Slot(i) => Ok(Property::Weight(lookup(&self.plan.slots[i].weights, "morph", id)?)),
			Target::Child(i) => {
				let def = self.plan.children[i].definition;
				Ok(Property::Parameter(scalar(&self.plans[def], &self.asset.definitions[def], id)?))
			}
		}
	}

	fn exposures(&self, clip: &Clip) -> Result<Vec<Vec<Span>>> {
		let mut groups: Vec<Vec<Span>> = self.plan.slots.iter().map(|_| Vec::new()).collect();
		for exposure in &clip.exposures {
			let Some(&Target::Slot(slot)) = self.plan.targets.get(&exposure.slot) else {
				return Err(Error::Unknown {
					kind: "slot",
					id: exposure.slot.clone(),
				});
			};
			if exposure.start >= exposure.end || exposure.end > clip.duration {
				return Err(Error::Invalid(format!("{}: invalid exposure for {}", clip.name, exposure.slot)));
			}
			let names = &self.plan.slots[slot].attachments;
			let attachment = exposure.attachment.as_ref().map(|id| lookup(names, "attachment", id)).transpose()?;
			groups[slot].push(Span {
				start: exposure.start,
				end: exposure.end,
				attachment,
			});
		}
		for (slot, spans) in groups.iter_mut().enumerate() {
			spans.sort_by_key(|span| span.start);
			if spans.windows(2).any(|pair| pair[0].end > pair[1].start) {
				return Err(Error::Overlap {
					clip: clip.name.clone(),
					slot: self.definition.slots[slot].id.clone(),
				});
			}
		}
		Ok(groups)
	}
}
