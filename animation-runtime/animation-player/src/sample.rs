use super::*;
use animation_asset::{Child, Definition, Mode, Path, Value};
use animation_rig::{Bone, solve_two_bone};
use std::ops::Range;

/// Host-owned inputs for one character. Sampling borrows these immutably.
pub struct Instance<'a> {
	player: &'a Player,
	parameters: Vec<Value>,
	clocks: Vec<Option<f64>>,
	rigs: BTreeMap<usize, Controls>,
	display_scale: f64,
}

/// Sparse, placement-local authoring overrides. Parameters take precedence over
/// parent channels, joint rotations follow motion layers, then IK runs as usual.
/// Empty maps restore the authored pose. These inputs never modify the asset.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct PoseOverrides {
	pub parameters: BTreeMap<String, Value>,
	pub rotations: BTreeMap<String, f64>,
	pub ik_clockwise: BTreeMap<String, bool>,
}

#[derive(Default)]
struct Controls {
	rig: RigInputs,
	pose: PoseOverrides,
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

#[derive(Debug, Default, PartialEq)]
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

/// Reusable scratch buffers and output frame storage for allocation-free steady-state sampling.
///
/// Create once via [`Player::scratch`] or [`SampleScratch::new`], then pass to
/// [`Instance::sample_into`] or [`Instance::blend_into`]. A single scratch buffer may be reused
/// across frames and across multiple [`Instance`]s sharing the same [`Player`].
#[derive(Debug, Default)]
pub struct SampleScratch<'a> {
	owner: Option<usize>,
	frame: Frame<'a>,
	recycled_poses: Vec<Option<Pose<'a>>>,
	samples: Vec<f64>,
	palette: Vec<DAffine2>,
	mesh_vertices_pool: Vec<Vec<DVec2>>,
	layers: Vec<BoundLayerSpec>,
	masks: Vec<Target>,
}

impl<'a> SampleScratch<'a> {
	pub fn new() -> Self {
		Self::default()
	}

	/// Reset cached poses while retaining heap capacity in reusable scratch buffers.
	pub fn clear(&mut self) {
		for mut pose in self.frame.poses.drain(..).rev().flatten().chain(self.recycled_poses.drain(..).rev().flatten()) {
			pose.recycle_meshes(&mut self.mesh_vertices_pool);
		}
		self.owner = None;
		self.samples.clear();
		self.palette.clear();
		self.layers.clear();
		self.masks.clear();
	}
}

#[derive(Debug)]
struct BoundLayerSpec {
	clip: usize,
	tick: f64,
	weight: f64,
	mask: Option<Range<usize>>,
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

	/// Allocate a reusable [`SampleScratch`] pre-sized for this player's instance hierarchy.
	pub fn scratch(&self) -> SampleScratch<'_> {
		let nodes = self.nodes.len();
		SampleScratch {
			owner: Some(self as *const Player as usize),
			frame: Frame {
				poses: (0..nodes).map(|_| None).collect(),
			},
			recycled_poses: (0..nodes).map(|_| None).collect(),
			samples: Vec::new(),
			palette: Vec::new(),
			mesh_vertices_pool: Vec::new(),
			layers: Vec::new(),
			masks: Vec::new(),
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
	mask: Option<&'a [Target]>,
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

	fn placement(&self, path: &[&str]) -> Result<usize> {
		let mut index = 0;
		for &id in path {
			let node = &self.player.nodes[index];
			let plan = &self.player.plans[node.definition];
			let Target::Child(child) = lookup(&plan.targets, "instance", id)? else {
				return Err(Error::Invalid(format!("{id}: expected instance")));
			};
			index = node.first_child + child;
		}
		Ok(index)
	}

	/// Replace the pose overrides for one placement after validating all inputs.
	pub fn set_pose_overrides(&mut self, path: &[&str], pose: PoseOverrides) -> Result<()> {
		let index = self.placement(path)?;
		let definition = self.player.nodes[index].definition;
		let plan = &self.player.plans[definition];
		let def = &self.player.asset.definitions[definition];
		for (name, &value) in &pose.parameters {
			let id = lookup(&plan.parameters, "parameter", name)?;
			if !def.parameters[id].accepts(value) {
				return Err(Error::Parameter(name.clone()));
			}
		}
		for (name, angle) in &pose.rotations {
			if !angle.is_finite() || !matches!(plan.targets.get(name), Some(Target::Transform(i)) if *i < def.joints.len()) {
				return Err(Error::Invalid(format!("{name}: invalid joint or rotation")));
			}
		}
		for tip in pose.ik_clockwise.keys() {
			if !def.rig.two_bone_ik.iter().any(|ik| ik.tip == *tip) {
				return Err(Error::Unknown { kind: "IK tip", id: tip.clone() });
			}
		}
		self.rigs.entry(index).or_default().pose = pose;
		Ok(())
	}

	/// Replace the live controls for one placement. An empty path selects the root.
	/// Resolve and validate everything before replacing the previous controls.
	pub fn set_rig(&mut self, path: &[&str], inputs: &RigInputs) -> Result<()> {
		let index = self.placement(path)?;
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
		self.rigs.entry(index).or_default().rig.clone_from(inputs);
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

	/// Sample a single clip into a reusable [`SampleScratch`], avoiding per-frame heap allocations
	/// once the scratch buffers have warmed up.
	pub fn sample_into<'s>(&self, clip: &str, tick: f64, scratch: &'s mut SampleScratch<'a>) -> Result<&'s Frame<'a>> {
		self.blend_into(&[Layer::new(clip, tick)], 0, scratch)
	}

	fn bind_into(&self, layer: &Layer, masks: &mut Vec<Target>) -> Result<BoundLayerSpec> {
		let plan = self.player.root();
		let clip = lookup(&plan.clip_ids, "clip", layer.clip)?;
		if !layer.tick.is_finite() || !(0.0..=1.0).contains(&layer.weight) {
			return Err(Error::Invalid(format!("{}: invalid layer time or weight", layer.clip)));
		}
		let mask = if let Some(names) = layer.mask {
			let start = masks.len();
			for id in names {
				masks.push(lookup(&plan.targets, "mask target", id)?);
			}
			Some(start..masks.len())
		} else {
			None
		};
		let duration = self.player.root_definition().clips[clip].duration;
		Ok(BoundLayerSpec {
			clip,
			tick: local_time(layer.tick, duration, layer.looping),
			weight: layer.weight,
			mask,
		})
	}

	/// Apply layers in order from the rest pose. The designated layer selects exposures
	/// and child clips. Their parameters are blended before child evaluation.
	pub fn blend(&self, layers: &[Layer], discrete: usize) -> Result<Frame<'a>> {
		let mut scratch = self.player.scratch();
		self.blend_into(layers, discrete, &mut scratch)?;
		Ok(scratch.frame)
	}

	/// Apply layers in order from the rest pose into a reusable [`SampleScratch`].
	/// Produces output numerically identical to [`Instance::blend`].
	pub fn blend_into<'s>(&self, layers: &[Layer], discrete: usize, scratch: &'s mut SampleScratch<'a>) -> Result<&'s Frame<'a>> {
		scratch.layers.clear();
		scratch.masks.clear();
		for layer in layers {
			let spec = self.bind_into(layer, &mut scratch.masks)?;
			scratch.layers.push(spec);
		}
		let selected = scratch.layers.get(discrete).ok_or_else(|| Error::Invalid("missing discrete layer".into()))?;
		let selected_clip = selected.clip;
		let selected_tick = selected.tick;

		let player = self.player;
		let owner = player as *const Player as usize;
		if scratch.owner != Some(owner) {
			for mut pose in scratch
				.frame
				.poses
				.drain(..)
				.rev()
				.flatten()
				.chain(scratch.recycled_poses.drain(..).rev().flatten())
			{
				pose.recycle_meshes(&mut scratch.mesh_vertices_pool);
			}
			scratch.frame.poses.resize_with(player.nodes.len(), || None);
			scratch.recycled_poses.resize_with(player.nodes.len(), || None);
			scratch.owner = Some(owner);
		} else {
			for (slot, pool) in scratch.frame.poses.iter_mut().zip(&mut scratch.recycled_poses).rev() {
				if let Some(mut pose) = slot.take() {
					pose.recycle_meshes(&mut scratch.mesh_vertices_pool);
					*pool = Some(pose);
				}
			}
		}

		let mut root_pose = scratch.recycled_poses[0].take().unwrap_or_else(|| Pose::empty(player, 0));
		root_pose.reset_with_params(player, 0, selected_clip, selected_tick, &self.parameters);
		scratch.frame.poses[0] = Some(root_pose);

		for (i, node) in player.nodes.iter().enumerate() {
			let (parents, descendants) = scratch.frame.poses.split_at_mut(node.first_child);
			let Some(pose) = &mut parents[i] else { continue };
			let plan = &player.plans[node.definition];
			let definition = &player.asset.definitions[node.definition];
			let children = &mut descendants[..plan.children.len()];
			let recycled_children = &mut scratch.recycled_poses[node.first_child..node.first_child + plan.children.len()];
			let clip = &definition.clips[pose.clip];
			let compiled = &plan.clips[pose.clip];
			// Once keeps the continuous endpoint and the last visible half-open interval.
			let visible_tick = pose.tick.min(f64::from(clip.duration).next_down());
			for (track, child) in compiled.children.iter().zip(&clip.children) {
				if visible_tick < f64::from(child.start) || child.end.is_some_and(|end| visible_tick >= f64::from(end)) {
					continue;
				}
				let child_index = node.first_child + track.instance;
				let child_def = &player.asset.definitions[plan.children[track.instance].definition];
				let clock = track.clock.and_then(|id| self.clocks[id]);
				let time = child_time(child, pose.tick, clock, child_def.clips[track.clip].duration);
				let mut child_pose = recycled_children[track.instance].take().unwrap_or_else(|| Pose::empty(player, child_index));
				child_pose.reset_defaults(player, child_index, track.clip, time);
				children[track.instance] = Some(child_pose);
			}

			let inputs = self.rigs.get(&i);
			if let Some(controls) = inputs {
				for (name, &value) in &controls.pose.parameters {
					pose.parameters[plan.parameters[name]] = value;
				}
			}
			if i == 0 {
				for spec in &scratch.layers {
					let bound = BoundLayer {
						clip: spec.clip,
						tick: spec.tick,
						weight: spec.weight,
						mask: spec.mask.as_ref().map(|range| &scratch.masks[range.clone()]),
						input: None,
					};
					pose.apply(&bound, definition, plan, &self.clocks, children, &mut scratch.samples)?;
				}
			} else {
				let bound = BoundLayer {
					clip: pose.clip,
					tick: pose.tick,
					weight: 1.,
					mask: None,
					input: None,
				};
				pose.apply(&bound, definition, plan, &self.clocks, children, &mut scratch.samples)?;
			}

			for (layer, binding) in definition.rig.layers.iter().zip(&plan.layers) {
				let input = inputs.and_then(|controls| controls.rig.layers.get(&layer.id));
				let tick = input.and_then(|value| value.tick).unwrap_or(pose.tick);
				let bound = BoundLayer {
					clip: binding.clip,
					tick: local_time(tick, definition.clips[binding.clip].duration, input.is_some_and(|value| value.looping)),
					weight: input.and_then(|value| value.weight).unwrap_or(layer.weight),
					mask: Some(binding.mask.as_slice()),
					input,
				};
				pose.apply(&bound, definition, plan, &self.clocks, children, &mut scratch.samples)?;
			}
			if let Some(controls) = inputs {
				for (name, &value) in &controls.pose.rotations {
					let Target::Transform(joint) = plan.targets[name] else { unreachable!("validated joint") };
					pose.transforms[joint].local.rotation = value;
				}
			}
			pose.solve(
				plan,
				definition,
				visible_tick,
				children,
				self.display_scale,
				inputs,
				&mut scratch.palette,
				&mut scratch.mesh_vertices_pool,
			)?;
		}
		Ok(&scratch.frame)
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
	fn empty(player: &'a Player, index: usize) -> Self {
		let node = &player.nodes[index];
		let plan = &player.plans[node.definition];
		let definition = &player.asset.definitions[node.definition];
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
			tick: 0.,
			world: DAffine2::IDENTITY,
			clip: 0,
			first_child: node.first_child,
			targets: &plan.targets,
			parameter_ids: &plan.parameters,
			parameters: Vec::with_capacity(definition.parameters.len()),
			transforms: Vec::with_capacity(plan.transforms.len()),
			slots,
		}
	}

	fn recycle_meshes(&mut self, pool: &mut Vec<Vec<DVec2>>) {
		for slot in self.slots.iter_mut().rev() {
			if let MeshPose::Reuse { vertices, .. } = std::mem::replace(&mut slot.mesh, MeshPose::Uncached) {
				pool.push(vertices);
			}
		}
	}

	fn reset_common(&mut self, player: &'a Player, index: usize, clip: usize, tick: f64) {
		let node = &player.nodes[index];
		let plan = &player.plans[node.definition];
		let definition = &player.asset.definitions[node.definition];
		self.definition = &definition.id;
		self.tick = tick;
		self.world = DAffine2::IDENTITY;
		self.clip = clip;
		self.first_child = node.first_child;
		self.targets = &plan.targets;
		self.parameter_ids = &plan.parameters;
		self.transforms.clear();
		self.transforms.extend(plan.transforms.iter().map(|binding| TransformPose {
			local: binding.local,
			world: DAffine2::IDENTITY,
		}));
		if self.slots.len() != definition.slots.len() {
			self.slots.clear();
			self.slots.extend(definition.slots.iter().zip(&plan.slots).map(|(slot, plan)| SlotPose {
				id: &slot.id,
				attachment: None,
				world: DAffine2::IDENTITY,
				points: Vec::new(),
				paths: &[],
				surface_sockets: Vec::new(),
				mesh: MeshPose::Uncached,
				weights: vec![0.; plan.weights.len()],
			}));
		} else {
			for (slot_pose, (slot, plan)) in self.slots.iter_mut().zip(definition.slots.iter().zip(&plan.slots)) {
				slot_pose.id = &slot.id;
				slot_pose.attachment = None;
				slot_pose.world = DAffine2::IDENTITY;
				slot_pose.points.clear();
				slot_pose.paths = &[];
				slot_pose.surface_sockets.clear();
				slot_pose.mesh = MeshPose::Uncached;
				slot_pose.weights.clear();
				slot_pose.weights.resize(plan.weights.len(), 0.);
			}
		}
	}

	fn reset_with_params(&mut self, player: &'a Player, index: usize, clip: usize, tick: f64, parameters: &[Value]) {
		self.reset_common(player, index, clip, tick);
		self.parameters.clear();
		self.parameters.extend_from_slice(parameters);
	}

	fn reset_defaults(&mut self, player: &'a Player, index: usize, clip: usize, tick: f64) {
		self.reset_common(player, index, clip, tick);
		let definition = &player.asset.definitions[player.nodes[index].definition];
		self.parameters.clear();
		self.parameters.extend(definition.parameters.iter().map(|p| p.default));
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

	fn solve_ik(&mut self, plan: &Plan, definition: &Definition, inputs: Option<&Controls>) -> Result<()> {
		for (ik, binding) in definition.rig.two_bone_ik.iter().zip(&plan.ik) {
			let weight = inputs.and_then(|controls| controls.rig.ik_weights.get(&ik.tip)).copied().unwrap_or(ik.weight);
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
			let clockwise = inputs.and_then(|controls| controls.pose.ik_clockwise.get(&ik.tip)).copied().unwrap_or(ik.clockwise);
			let [root, mid] = solve_two_bone(parent, bone(binding.root), bone(binding.mid), tip, target, clockwise, weight);
			if !root.is_finite() || !mid.is_finite() {
				return Err(Error::Invalid(format!("{}: non-finite IK solution", ik.tip)));
			}
			self.transforms[binding.root].local.rotation = root;
			self.transforms[binding.mid].local.rotation = mid;
		}
		Ok(())
	}

	#[allow(clippy::too_many_arguments)]
	fn solve(
		&mut self,
		plan: &Plan,
		definition: &'a Definition,
		tick: f64,
		children: &mut [Option<Self>],
		display_scale: f64,
		inputs: Option<&Controls>,
		palette: &mut Vec<DAffine2>,
		mesh_vertices_pool: &mut Vec<Vec<DVec2>>,
	) -> Result<()> {
		for (parameter, &value) in definition.parameters.iter().zip(&self.parameters) {
			if !parameter.accepts(value) {
				return Err(Error::Parameter(parameter.name.clone()));
			}
		}
		self.solve_ik(plan, definition, inputs)?;
		let skin = inputs.and_then(|controls| controls.rig.skin.as_ref()).map(|name| &plan.skins[name]);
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
				self.slots[i].draw(art, &slot.drawings[index], &self.transforms, display_scale, palette, mesh_vertices_pool)?;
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
