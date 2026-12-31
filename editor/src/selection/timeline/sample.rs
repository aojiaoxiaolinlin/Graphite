use super::{ContourPose, Editor, Error, skin::MorphWeights};
use crate::messages::animation::PlaybackPosition;
use crate::messages::portfolio::document::utility_types::document_metadata::LayerNodeIdentifier;
use crate::messages::portfolio::document::utility_types::network_interface::NodeNetworkInterface;
use crate::selection::symbols::placement_matrix;
use document_format::animation::{
	Animation, Child, Clip, ClipId, DefinitionId, InstanceId, Interpolation, LocalTransform, Mode, ParameterValue, Property, Rig, Sampler, Source, Target, TimelineError,
};
use glam::{DAffine2, DVec2};
use graph_craft::document::NodeId;
use kurbo::{CubicBez, ParamCurve, common::solve_itp};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SampleTimeline {
	pub instance_id: InstanceId,
	/// Omit to evaluate the editor's live playhead, including its fractional remainder.
	pub tick: Option<u64>,
	#[serde(default)]
	pub looping: bool,
	#[serde(default)]
	pub parameters: BTreeMap<String, ParameterValue>,
	/// Local ticks supplied by the host for this placement and this sample only.
	#[serde(default)]
	pub clocks: BTreeMap<String, f64>,
}

#[derive(Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Pose {
	/// Instance path relative to the sampled root, empty for the root itself.
	pub path: Vec<InstanceId>,
	pub instance_id: InstanceId,
	pub definition_id: DefinitionId,
	pub clip_id: ClipId,
	pub tick: f64,
	pub frame: u64,
	pub parameters: BTreeMap<String, ParameterValue>,
	pub local: LocalTransform,
	pub world: DAffine2,
	pub opacity: f64,
	pub joints: BTreeMap<String, JointPose>,
	pub slots: Vec<SlotPose>,
}

#[derive(Debug, PartialEq, Serialize)]
pub struct JointPose {
	pub local: LocalTransform,
	pub world: DAffine2,
}

#[derive(Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SlotPose {
	pub id: String,
	pub attachment: Option<String>,
	pub layer_id: Option<u64>,
	pub world: DAffine2,
	/// Deformed attachments supply world-space geometry. Other drawings follow the slot transform.
	#[serde(skip_serializing_if = "Vec::is_empty")]
	pub points: Vec<DVec2>,
	#[serde(skip_serializing_if = "Vec::is_empty")]
	pub contours: Vec<ContourPose>,
}

fn evaluate(sampler: &Sampler, input: f64) -> f64 {
	let right = sampler.keys.partition_point(|&key| f64::from(key) <= input);
	if right == 0 {
		return sampler.values[0];
	}
	let left = right - 1;
	let start = f64::from(sampler.keys[left]);
	let value = sampler.values[left];
	if right == sampler.keys.len() || input == start || sampler.interpolation == Interpolation::Hold {
		return value;
	}
	let end = f64::from(sampler.keys[right]);
	let next = sampler.values[right];
	let fraction = (input - start) / (end - start);
	if sampler.interpolation == Interpolation::Linear {
		// Match the player through zero crossings by weighting integer distances first.
		let sum = (end - input) * value + (input - start) * next;
		if sum.is_finite() {
			return sum / (end - start);
		}
		return (1. - fraction) * value + fraction * next;
	}
	let [[x1, y1], [x2, y2]] = sampler.handles[left];
	let curve = CubicBez::new((0., 0.), (x1, y1), (x2, y2), (1., 1.));
	let t = solve_itp(|t| curve.eval(t).x - fraction, 0., 1., 1e-12, 1, 0.2, -fraction, 1. - fraction);
	let weight = curve.eval(t).y;
	(1. - weight) * value + weight * next
}

fn set_property(transform: &mut LocalTransform, property: Property, value: f64) {
	match property {
		Property::X => transform.translation[0] = value,
		Property::Y => transform.translation[1] = value,
		Property::Rotation => transform.rotation = value,
		Property::ScaleX => transform.scale[0] = value,
		Property::ScaleY => transform.scale[1] = value,
	}
}

fn local_time(tick: f64, clip: &Clip, looping: bool) -> f64 {
	let end = f64::from(clip.duration.get());
	if looping { tick.rem_euclid(end).min(end.next_down()) } else { tick.clamp(0., end) }
}

fn validate_clocks(animation: &Animation, root: ClipId, clocks: &BTreeMap<String, f64>) -> Result<(), TimelineError> {
	if clocks.is_empty() {
		return Ok(());
	}
	let mut remaining: BTreeSet<_> = clocks.keys().collect();
	let mut visited = BTreeSet::new();
	let mut stack = vec![root];
	while let Some(id) = stack.pop() {
		if !visited.insert(id) {
			continue;
		}
		let timeline = &animation.clips[&id].timeline;
		for name in timeline
			.samplers
			.iter()
			.filter_map(|s| s.time_channel.as_ref())
			.chain(timeline.children.iter().filter_map(|c| c.time_channel.as_ref()))
		{
			if clocks.get(name).is_some_and(|t| t.is_finite()) {
				remaining.remove(name);
			}
		}
		stack.extend(timeline.children.iter().map(|c| c.clip));
	}
	if let Some(name) = remaining.first() {
		return Err(TimelineError::reference("time channel", name));
	}
	Ok(())
}

impl Pose {
	fn rest(rig: &Rig, definition_id: DefinitionId, instance_id: InstanceId, clip_id: ClipId, path: Vec<InstanceId>, tick: f64) -> Self {
		let parameters: BTreeMap<_, _> = rig.parameters.iter().map(|(name, parameter)| (name.clone(), parameter.default_value())).collect();
		Pose {
			path,
			instance_id,
			definition_id,
			clip_id,
			tick,
			frame: 0,
			parameters,
			local: LocalTransform::default(),
			world: DAffine2::IDENTITY,
			opacity: 1.,
			joints: rig
				.joints
				.iter()
				.map(|joint| {
					(
						joint.id.clone(),
						JointPose {
							local: joint.rest,
							world: DAffine2::IDENTITY,
						},
					)
				})
				.collect(),
			slots: Vec::new(),
		}
	}

	/// A clip edit belongs to its definition, independent of scene placements and their overrides.
	pub(super) fn clip_slot(animation: &Animation, network: &NodeNetworkInterface, clip_id: ClipId, slot: &str, tick: u32) -> Result<SlotPose, Error> {
		let clip = &animation.clips[&clip_id];
		let definition = &animation.definitions[&clip.definition_id];
		let mut pose = Self::rest(&definition.rig, clip.definition_id, InstanceId(0), clip_id, Vec::new(), f64::from(tick));
		let morphs = pose.apply_channels(clip, &BTreeMap::new(), &mut BTreeMap::new())?;
		pose.solve(&definition.rig, clip, pose.tick.min(f64::from(clip.duration.get()).next_down()))?;
		pose.deform(definition, network, &morphs)?;
		pose.slots.into_iter().find(|drawing| drawing.id == slot).ok_or_else(|| TimelineError::reference("slot", slot).into())
	}

	fn apply_channels<'a>(&mut self, clip: &'a Clip, clocks: &BTreeMap<String, f64>, children: &mut BTreeMap<InstanceId, Pose>) -> Result<MorphWeights<'a>, TimelineError> {
		let mut morphs = MorphWeights::new();
		let samples: Vec<_> = clip
			.timeline
			.samplers
			.iter()
			.map(|sampler| {
				let clock = sampler.time_channel.as_ref().and_then(|name| clocks.get(name)).copied();
				evaluate(sampler, clock.unwrap_or(self.tick))
			})
			.collect();
		let scalar = |name: &str| match self.parameters[name] {
			ParameterValue::Scalar(v) => v,
			ParameterValue::Bool(_) => unreachable!("validated scalar binding"),
		};
		for channel in &clip.timeline.channels {
			let mut value = match &channel.source {
				Source::Sampler(i) => samples[*i],
				Source::Parameter(name) => scalar(name),
			};
			if let Some(name) = &channel.scale_by {
				value *= scalar(name);
			}
			if !value.is_finite() {
				return Err(TimelineError::Transform(format!("{:?}", channel.target)));
			}
			match &channel.target {
				Target::Morph { slot, name } => {
					morphs.insert((slot, name), value);
				}
				Target::Joint { joint, property } => set_property(&mut self.joints.get_mut(joint).expect("validated joint").local, *property, value),
				Target::Instance { instance, property } => {
					if let Some(child) = children.get_mut(instance) {
						set_property(&mut child.local, *property, value);
					}
				}
				Target::Parameter { instance, name } => {
					if let Some(child) = children.get_mut(instance) {
						child.parameters.insert(name.clone(), ParameterValue::Scalar(value));
					}
				}
			}
		}
		Ok(morphs)
	}

	fn parent_world(&self, joint: Option<&str>) -> DAffine2 {
		joint.map_or(self.world, |id| self.joints[id].world)
	}

	fn solve(&mut self, rig: &Rig, clip: &Clip, visible_tick: f64) -> Result<(), TimelineError> {
		for joint in rig.joint_order(self.definition_id)? {
			let parent = self.parent_world(joint.parent.as_deref());
			let pose = self.joints.get_mut(&joint.id).expect("validated joint");
			pose.world = parent * placement_matrix(pose.local, [0.; 2]);
			if !pose.world.is_finite() {
				return Err(TimelineError::Transform(joint.id.clone()));
			}
		}
		for slot in &rig.slots {
			let active = clip
				.timeline
				.exposures
				.iter()
				.find(|span| span.slot == slot.id && (f64::from(span.start)..f64::from(span.end)).contains(&visible_tick));
			let attachment = active.map_or(&slot.default_attachment, |span| &span.attachment);
			self.slots.push(SlotPose {
				id: slot.id.clone(),
				attachment: attachment.clone(),
				layer_id: attachment.as_ref().and_then(|id| slot.attachments[id]),
				world: self.parent_world(slot.joint.as_deref()),
				points: Vec::new(),
				contours: Vec::new(),
			});
		}
		Ok(())
	}
}

struct Evaluation<'a> {
	animation: &'a Animation,
	network: &'a NodeNetworkInterface,
	request: &'a SampleTimeline,
}

impl Evaluation<'_> {
	fn visible(&self, id: InstanceId) -> bool {
		let instance = &self.animation.instances[&id];
		let Some(layer) = instance.layer_id else { return true };
		// Definition source groups are deliberately hidden. Only test visibility inside the
		// definition, then inherit visibility from the evaluated parent placement.
		let source = instance.parent_definition_id.and_then(|id| self.animation.definitions[&id].layer_id);
		LayerNodeIdentifier::new_unchecked(NodeId(layer))
			.ancestors(self.network.document_metadata())
			.take_while(|ancestor| *ancestor != LayerNodeIdentifier::ROOT_PARENT && Some(ancestor.to_node().0) != source)
			.all(|ancestor| self.network.is_visible(&ancestor.to_node(), &[]))
	}

	fn pose(&self, instance_id: InstanceId, clip_id: ClipId, path: Vec<InstanceId>, tick: f64) -> Pose {
		let instance = &self.animation.instances[&instance_id];
		let rig = &self.animation.definitions[&instance.definition_id].rig;
		let mut pose = Pose::rest(rig, instance.definition_id, instance_id, clip_id, path, tick);
		pose.parameters.extend(instance.overrides.parameters.clone());
		pose.local = instance.transform;
		pose.opacity = instance.opacity.unwrap_or(1.);
		pose
	}

	fn child_pose(&self, parent: &Pose, child: &Child) -> Pose {
		let mut path = parent.path.clone();
		path.push(child.instance);
		let overrides = &self.animation.instances[&self.request.instance_id].overrides;
		let offset = overrides.offsets.iter().find(|binding| binding.path == path).map_or(child.offset, |binding| binding.offset);
		let clock = child.time_channel.as_ref().and_then(|id| self.request.clocks.get(id));
		let mapped = match child.mode {
			Mode::Fixed => f64::from(offset),
			_ => clock.copied().unwrap_or_else(|| (parent.tick - f64::from(child.start)) * child.rate + f64::from(offset)),
		};
		let tick = local_time(mapped, &self.animation.clips[&child.clip], child.mode == Mode::Loop);
		self.pose(child.instance, child.clip, path, tick)
	}

	fn sample(&self, position: PlaybackPosition) -> Result<Vec<Pose>, Error> {
		let animation = self.animation;
		let id = self.request.instance_id;
		let instance = animation
			.instances
			.get(&id)
			.filter(|i| i.parent_definition_id.is_none())
			.ok_or_else(|| TimelineError::reference("root instance", id.0))?;
		let clip_id = instance.clip_id.ok_or_else(|| TimelineError::reference("root clip for instance", id.0))?;
		let clip = &animation.clips[&clip_id];
		validate_clocks(animation, clip_id, &self.request.clocks)?;
		let duration = u64::from(clip.duration.get());
		// Reduce the u64 playhead before conversion, even after more than 2^53 elapsed ticks.
		let whole = if self.request.looping { position.tick % duration } else { position.tick.min(duration) };
		let continuous = (whole as f64 + position.sub_tick).min(((whole + 1) as f64).next_down());
		let tick = local_time(continuous, clip, self.request.looping);
		let mut root = self.pose(id, clip_id, Vec::new(), tick);
		root.parameters.extend(self.request.parameters.clone());
		if !self.visible(id) {
			return Ok(Vec::new());
		}
		let mut queue = VecDeque::from([root]);
		let mut result = Vec::new();
		while let Some(mut pose) = queue.pop_front() {
			let definition = &animation.definitions[&pose.definition_id];
			let clip = &animation.clips[&pose.clip_id];
			definition.rig.validate_parameters(&pose.parameters)?;
			pose.world *= placement_matrix(pose.local, definition.origin);
			if !pose.world.is_finite() {
				return Err(TimelineError::Transform(definition.name.clone()).into());
			}
			// Once holds the last drawing, but samples the continuous endpoint.
			let visible = pose.tick.min(f64::from(clip.duration.get()).next_down());
			pose.frame = animation.timebase.tick_to_frame(visible as u32);
			let mut children = BTreeMap::new();
			for child in &clip.timeline.children {
				if visible >= f64::from(child.start) && child.end.is_none_or(|end| visible < f64::from(end)) && self.visible(child.instance) {
					children.insert(child.instance, self.child_pose(&pose, child));
				}
			}
			let morphs = pose.apply_channels(clip, &self.request.clocks, &mut children)?;
			pose.solve(&definition.rig, clip, visible)?;
			pose.deform(definition, self.network, &morphs)?;
			for mapping in &clip.timeline.children {
				if let Some(mut child) = children.remove(&mapping.instance) {
					child.world = pose.parent_world(mapping.joint.as_deref());
					child.opacity *= pose.opacity;
					queue.push_back(child);
				}
			}
			result.push(pose);
			if result.len() + queue.len() > 1_000_000 {
				return Err(Error::Limit);
			}
		}
		Ok(result)
	}
}

impl Editor {
	/// Visible placements in breadth-first order. No playhead or previous sample is mutated.
	pub fn sample_timeline(&self, request: &SampleTimeline) -> Result<Vec<Pose>, Error> {
		let (id, document) = self.selection_document()?;
		let animation = &document.animation;
		document.validate_attachment_layers(animation)?;
		let position = match request.tick {
			Some(tick) => {
				let position = PlaybackPosition::exact(tick);
				position.to_g2da_tick()?;
				position
			}
			None => self.dispatcher.message_handlers.animation_message_handler.playback_position(Some(id), animation.timebase),
		};
		Evaluation {
			animation,
			network: &document.network_interface,
			request,
		}
		.sample(position)
	}
}
