use super::*;
use animation_asset::{Child, Definition, Mode, Path, Value};
use animation_rig::{Bone, solve_two_bone};
use std::borrow::Cow;

/// Host-owned inputs for one character. Sampling borrows these immutably.
pub struct Instance<'a> {
	player: &'a Player,
	parameters: Vec<Value>,
	clocks: Vec<Option<f64>>,
	rigs: BTreeMap<usize, RigInputs>,
	display_scale: f64,
}

#[derive(Debug, Clone, Copy)]
pub struct Layer<'a> {
	pub clip: &'a str,
	pub tick: f64,
	pub looping: bool,
	pub weight: f64,
	/// Optional list of root target IDs affected by this layer's continuous channels.
	pub mask: Option<&'a [&'a str]>,
}

impl<'a> Layer<'a> {
	pub fn new(clip: &'a str, tick: f64) -> Self {
		Self {
			clip,
			tick,
			looping: false,
			weight: 1.,
			mask: None,
		}
	}
}

#[derive(Debug, PartialEq)]
pub struct Frame<'a> {
	poses: Vec<Option<Pose<'a>>>,
}

impl<'a> Frame<'a> {
	/// Visible poses in instance order, breadth first with the root first.
	pub fn poses(&self) -> impl Iterator<Item = &Pose<'a>> {
		self.poses.iter().flatten()
	}

	pub fn root(&self) -> &Pose<'a> {
		self.poses[0].as_ref().unwrap()
	}

	/// Follow instance IDs from the root. Hidden descendants have no pose.
	pub fn pose(&self, path: &[&str]) -> Option<&Pose<'a>> {
		let mut pose = self.root();
		for &id in path {
			let Target::Child(child) = pose.targets.get(id)? else { return None };
			pose = self.poses[pose.first_child + child].as_ref()?;
		}
		Some(pose)
	}
}

#[derive(Debug, PartialEq)]
pub struct Pose<'a> {
	pub definition: &'a str,
	pub tick: f64,
	pub world: DAffine2,
	clip: usize,
	first_child: usize,
	targets: &'a Names<Target>,
	parameter_ids: &'a Names,
	parameters: Vec<Value>,
	transforms: Vec<TransformPose>,
	slots: Vec<SlotPose<'a>>,
}

#[derive(Debug, PartialEq)]
pub struct TransformPose {
	pub local: Transform,
	pub world: DAffine2,
}

#[derive(Debug, PartialEq)]
pub struct SlotPose<'a> {
	pub id: &'a str,
	pub attachment: Option<&'a str>,
	pub world: DAffine2,
	/// World-space anchors and handles. Paths index this pool in drawing order.
	pub points: Vec<DVec2>,
	pub paths: &'a [Path],
	pub surface_sockets: Vec<SurfacePose<'a>>,
	pub mesh: MeshPose<'a>,
	pub(super) weights: Vec<f64>,
}

impl Player {
	pub fn instance(&self) -> Instance<'_> {
		Instance {
			player: self,
			parameters: defaults(self.root_definition()),
			clocks: vec![None; self.clocks.len()],
			rigs: BTreeMap::new(),
			display_scale: 1.,
		}
	}
}

fn defaults(definition: &Definition) -> Vec<Value> {
	definition.parameters.iter().map(|p| p.default).collect()
}

struct BoundLayer<'a> {
	clip: usize,
	tick: f64,
	weight: f64,
	mask: Option<Cow<'a, [Target]>>,
	input: Option<&'a LayerInput>,
}

impl<'a> Instance<'a> {
	/// Pixels per world unit for mesh cache selection. Defaults to one.
	pub fn set_display_scale(&mut self, scale: f64) -> Result<()> {
		if !scale.is_finite() || scale <= 0. {
			return Err(Error::Invalid("display scale must be finite and positive".into()));
		}
		self.display_scale = scale;
		Ok(())
	}

	pub fn set_parameter(&mut self, name: &str, value: Value) -> Result<()> {
		let id = lookup(&self.player.root().parameters, "parameter", name)?;
		if !self.player.root_definition().parameters[id].accepts(value) {
			return Err(Error::Parameter(name.to_owned()));
		}
		self.parameters[id] = value;
		Ok(())
	}

	/// Replace the live controls for one placement. An empty path selects the root.
	/// Resolve and validate everything before replacing the previous controls.
	pub fn set_rig(&mut self, path: &[&str], inputs: &RigInputs) -> Result<()> {
		let mut index = 0;
		for &id in path {
			let node = &self.player.nodes[index];
			let plan = &self.player.plans[node.definition];
			let Target::Child(child) = lookup(&plan.targets, "instance", id)? else {
				return Err(Error::Invalid(format!("{id}: expected instance")));
			};
			index = node.first_child + child;
		}
		let definition = self.player.nodes[index].definition;
		let plan = &self.player.plans[definition];
		let def = &self.player.asset.definitions[definition];
		if let Some(name) = &inputs.skin
			&& !plan.skins.contains_key(name)
		{
			return Err(Error::Unknown { kind: "skin", id: name.clone() });
		}
		for (tip, weight) in &inputs.ik_weights {
			if !def.rig.two_bone_ik.iter().any(|ik| ik.tip == *tip) || !(0.0..=1.).contains(weight) {
				return Err(Error::Invalid(format!("{tip}: invalid IK weight or tip")));
			}
		}
		for (id, input) in &inputs.layers {
			if !def.rig.layers.iter().any(|layer| layer.id == *id) || !input.valid() {
				return Err(Error::Invalid(format!("{id}: invalid motion layer input")));
			}
			for (name, &value) in &input.parameters {
				let parameter = lookup(&plan.parameters, "layer parameter", name)?;
				if !def.parameters[parameter].accepts(value) {
					return Err(Error::Parameter(name.clone()));
				}
			}
		}
		self.rigs.insert(index, inputs.clone());
		Ok(())
	}

	/// Supply a local tick directly, or use None to follow the authored time mapping again.
	pub fn set_time(&mut self, name: &str, tick: Option<f64>) -> Result<()> {
		let id = lookup(&self.player.clocks, "time channel", name)?;
		if tick.is_some_and(|t| !t.is_finite()) {
			return Err(Error::Invalid(format!("non-finite time for {name}")));
		}
		self.clocks[id] = tick;
		Ok(())
	}

	pub fn sample(&self, clip: &str, tick: f64) -> Result<Frame<'a>> {
		self.blend(&[Layer::new(clip, tick)], 0)
	}

	fn bind(&self, layer: &Layer) -> Result<BoundLayer<'static>> {
		let plan = self.player.root();
		let clip = lookup(&plan.clip_ids, "clip", layer.clip)?;
		if !layer.tick.is_finite() || !(0.0..=1.0).contains(&layer.weight) {
			return Err(Error::Invalid(format!("{}: invalid layer time or weight", layer.clip)));
		}
		let mask = layer
			.mask
			.map(|names| names.iter().map(|id| lookup(&plan.targets, "mask target", id)).collect::<Result<Vec<_>>>())
			.transpose()?;
		let duration = self.player.root_definition().clips[clip].duration;
		Ok(BoundLayer {
			clip,
			tick: local_time(layer.tick, duration, layer.looping),
			weight: layer.weight,
			mask: mask.map(Cow::Owned),
			input: None,
		})
	}

	/// Apply layers in order from the rest pose. The designated layer selects exposures
	/// and child clips. Their parameters are blended before child evaluation.
	pub fn blend(&self, layers: &[Layer], discrete: usize) -> Result<Frame<'a>> {
		let layers = layers.iter().map(|layer| self.bind(layer)).collect::<Result<Vec<_>>>()?;
		let selected = layers.get(discrete).ok_or_else(|| Error::Invalid("missing discrete layer".into()))?;
		let player = self.player;
		let mut poses: Vec<_> = player.nodes.iter().map(|_| None).collect();
		let mut samples = Vec::new();
		poses[0] = Some(Pose::new(player, 0, selected.clip, selected.tick, self.parameters.clone()));
		for (i, node) in player.nodes.iter().enumerate() {
			let (parents, descendants) = poses.split_at_mut(node.first_child);
			let Some(pose) = &mut parents[i] else { continue };
			let plan = &player.plans[node.definition];
			let definition = &player.asset.definitions[node.definition];
			let children = &mut descendants[..plan.children.len()];
			let clip = &definition.clips[pose.clip];
			let compiled = &plan.clips[pose.clip];
			// Once keeps the continuous endpoint and the last visible half-open interval.
			let visible_tick = pose.tick.min(f64::from(clip.duration).next_down());
			for (track, child) in compiled.children.iter().zip(&clip.children) {
				if visible_tick < f64::from(child.start) || child.end.is_some_and(|end| visible_tick >= f64::from(end)) {
					continue;
				}
				let child_def = &player.asset.definitions[plan.children[track.instance].definition];
				let clock = track.clock.and_then(|id| self.clocks[id]);
				let time = child_time(child, pose.tick, clock, child_def.clips[track.clip].duration);
				children[track.instance] = Some(Pose::new(player, node.first_child + track.instance, track.clip, time, defaults(child_def)));
			}

			let nested = [BoundLayer {
				clip: pose.clip,
				tick: pose.tick,
				weight: 1.,
				mask: None,
				input: None,
			}];
			let active = if i == 0 { layers.as_slice() } else { &nested };
			for layer in active {
				pose.apply(layer, definition, plan, &self.clocks, children, &mut samples)?;
			}
			let inputs = self.rigs.get(&i);
			for (layer, binding) in definition.rig.layers.iter().zip(&plan.layers) {
				let input = inputs.and_then(|controls| controls.layers.get(&layer.id));
				let tick = input.and_then(|value| value.tick).unwrap_or(pose.tick);
				let bound = BoundLayer {
					clip: binding.clip,
					tick: local_time(tick, definition.clips[binding.clip].duration, input.is_some_and(|value| value.looping)),
					weight: input.and_then(|value| value.weight).unwrap_or(layer.weight),
					mask: Some(Cow::Borrowed(&binding.mask)),
					input,
				};
				pose.apply(&bound, definition, plan, &self.clocks, children, &mut samples)?;
			}
			pose.solve(plan, definition, visible_tick, children, self.display_scale, inputs)?;
		}
		Ok(Frame { poses })
	}
}

fn local_time(tick: f64, duration: Tick, looping: bool) -> f64 {
	let end = f64::from(duration);
	if looping { tick.rem_euclid(end).min(end.next_down()) } else { tick.clamp(0., end) }
}

fn child_time(child: &Child, parent: f64, clock: Option<f64>, duration: Tick) -> f64 {
	let offset = f64::from(child.offset);
	let tick = match child.mode {
		Mode::Fixed => offset,
		_ => clock.unwrap_or_else(|| (parent - f64::from(child.start)) * child.rate + offset),
	};
	local_time(tick, duration, child.mode == Mode::Loop)
}

fn affine(transform: Transform) -> DAffine2 {
	DAffine2::from_scale_angle_translation(transform.scale.into(), transform.rotation, transform.translation.into())
}

impl<'a> Pose<'a> {
	fn new(player: &'a Player, index: usize, clip: usize, tick: f64, parameters: Vec<Value>) -> Self {
		let node = &player.nodes[index];
		let plan = &player.plans[node.definition];
		let definition = &player.asset.definitions[node.definition];
		let transforms = plan
			.transforms
			.iter()
			.map(|binding| TransformPose {
				local: binding.local,
				world: DAffine2::IDENTITY,
			})
			.collect();
		let slots = definition
			.slots
			.iter()
			.zip(&plan.slots)
			.map(|(slot, plan)| SlotPose {
				id: &slot.id,
				attachment: None,
				world: DAffine2::IDENTITY,
				points: Vec::new(),
				paths: &[],
				surface_sockets: Vec::new(),
				mesh: MeshPose::Uncached,
				weights: vec![0.; plan.weights.len()],
			})
			.collect();
		Self {
			definition: &definition.id,
			tick,
			world: DAffine2::IDENTITY,
			clip,
			first_child: node.first_child,
			targets: &plan.targets,
			parameter_ids: &plan.parameters,
			parameters,
			transforms,
			slots,
		}
	}

	/// Look up a joint or socket, including its blended local transform.
	pub fn transform(&self, id: &str) -> Option<&TransformPose> {
		let Target::Transform(index) = self.targets.get(id)? else { return None };
		Some(&self.transforms[*index])
	}

	pub fn parameter(&self, id: &str) -> Option<Value> {
		Some(self.parameters[*self.parameter_ids.get(id)?])
	}

	pub fn slot(&self, id: &str) -> Option<&SlotPose<'a>> {
		let Target::Slot(index) = self.targets.get(id)? else { return None };
		Some(&self.slots[*index])
	}

	/// Slots in authored drawing order, including hidden slots.
	pub fn slots(&self) -> &[SlotPose<'a>] {
		&self.slots
	}

	fn scalar(input: Value) -> f64 {
		let Value::Scalar(value) = input else { unreachable!("checked scalar binding") };
		value
	}

	fn apply(&mut self, layer: &BoundLayer, definition: &Definition, plan: &Plan, clocks: &[Option<f64>], children: &mut [Option<Self>], samples: &mut Vec<f64>) -> Result<()> {
		if layer.weight == 0. {
			return Ok(());
		}
		let clip = &definition.clips[layer.clip];
		let compiled = &plan.clips[layer.clip];
		let scalar = |i: usize| {
			let value = layer.input.and_then(|input| input.parameters.get(&definition.parameters[i].name));
			Self::scalar(value.copied().unwrap_or(self.parameters[i]))
		};
		samples.clear();
		for (sampler, input) in clip.samplers.iter().zip(&compiled.inputs) {
			let value = match input {
				Input::Time(id) => id.and_then(|i| clocks[i]).unwrap_or(layer.tick),
				Input::Parameter(i) => scalar(*i),
			};
			samples.push(curve::evaluate(sampler, value));
		}
		for track in &compiled.tracks {
			if layer.mask.as_ref().is_some_and(|mask| !mask.contains(&track.target)) {
				continue;
			}
			let mut value = match track.source {
				Source::Sampler(i) => samples[i],
				Source::Parameter(i) => scalar(i),
			};
			if let Some(i) = track.scale_by {
				value *= scalar(i);
			}
			if !value.is_finite() {
				return Err(Error::Invalid(format!("{}: non-finite channel output", clip.name)));
			}
			let previous = match (track.target, track.property) {
				(Target::Transform(i), Property::X) => &mut self.transforms[i].local.translation[0],
				(Target::Transform(i), Property::Y) => &mut self.transforms[i].local.translation[1],
				(Target::Transform(i), Property::Rotation) => &mut self.transforms[i].local.rotation,
				(Target::Transform(i), Property::ScaleX) => &mut self.transforms[i].local.scale[0],
				(Target::Transform(i), Property::ScaleY) => &mut self.transforms[i].local.scale[1],
				(Target::Slot(i), Property::Weight(j)) => &mut self.slots[i].weights[j],
				(Target::Child(i), Property::Parameter(j)) => {
					let Some(child) = &mut children[i] else { continue };
					let Value::Scalar(value) = &mut child.parameters[j] else {
						unreachable!("checked child parameter")
					};
					value
				}
				_ => unreachable!("checked property type"),
			};
			*previous = (1. - layer.weight) * *previous + layer.weight * value;
		}
		Ok(())
	}

	fn parent_world(&self, binding: &Binding) -> DAffine2 {
		binding.parent.map_or(self.world, |index| self.transforms[index].world)
	}

	fn solve_ik(&mut self, plan: &Plan, definition: &Definition, inputs: Option<&RigInputs>) -> Result<()> {
		for (ik, binding) in definition.rig.two_bone_ik.iter().zip(&plan.ik) {
			let weight = inputs.and_then(|controls| controls.ik_weights.get(&ik.tip)).copied().unwrap_or(ik.weight);
			let target = DVec2::new(Self::scalar(self.parameters[binding.x]), Self::scalar(self.parameters[binding.y]));
			// Compose only the ancestor chain. Earlier constraints are already in the locals.
			let mut parent = DAffine2::IDENTITY;
			let mut ancestor = plan.transforms[binding.root].parent;
			while let Some(i) = ancestor {
				parent = affine(self.transforms[i].local) * parent;
				ancestor = plan.transforms[i].parent;
			}
			let bone = |index: usize| {
				let local = self.transforms[index].local;
				Bone {
					translation: local.translation.into(),
					rotation: local.rotation,
					scale: local.scale.into(),
				}
			};
			let tip = self.transforms[binding.tip].local.translation.into();
			let [root, mid] = solve_two_bone(parent, bone(binding.root), bone(binding.mid), tip, target, ik.clockwise, weight);
			if !root.is_finite() || !mid.is_finite() {
				return Err(Error::Invalid(format!("{}: non-finite IK solution", ik.tip)));
			}
			self.transforms[binding.root].local.rotation = root;
			self.transforms[binding.mid].local.rotation = mid;
		}
		Ok(())
	}

	fn solve(&mut self, plan: &Plan, definition: &'a Definition, tick: f64, children: &mut [Option<Self>], display_scale: f64, inputs: Option<&RigInputs>) -> Result<()> {
		for (parameter, &value) in definition.parameters.iter().zip(&self.parameters) {
			if !parameter.accepts(value) {
				return Err(Error::Parameter(parameter.name.clone()));
			}
		}
		self.solve_ik(plan, definition, inputs)?;
		let skin = inputs.and_then(|controls| controls.skin.as_ref()).map(|name| &plan.skins[name]);
		for &i in &plan.order {
			let parent = self.parent_world(&plan.transforms[i]);
			self.transforms[i].world = parent * affine(self.transforms[i].local);
		}
		for (i, slot) in plan.slots.iter().enumerate() {
			self.slots[i].world = self.parent_world(&slot.binding) * affine(slot.binding.local);
			let spans = &plan.clips[self.clip].exposures[i];
			let next = spans.partition_point(|span| f64::from(span.end) <= tick);
			let active = spans.get(next).filter(|span| f64::from(span.start) <= tick);
			// A skin supplies the slot drawing, while an explicit blank exposure still hides it.
			if active.is_some_and(|span| span.attachment.is_none()) {
				continue;
			}
			let remap = skin.and_then(|mapping| mapping.get(&i)).copied();
			if let Some(index) = remap.or_else(|| active.map_or(slot.default, |span| span.attachment)) {
				let art = &definition.slots[i].attachments[index];
				self.slots[i].draw(art, &slot.drawings[index], &self.transforms, display_scale)?;
			}
		}
		for (child, compiled) in children.iter_mut().zip(&plan.children) {
			if let Some(child) = child {
				child.world = self.parent_world(&compiled.binding) * affine(compiled.binding.local);
			}
		}
		Ok(())
	}
}
