//! Authoring operations share the document revision, request cache and GDD undo history
//! with layer edits. Evaluation is read-only, including time channels and marker queries.

mod authoring;
mod clips;
mod inbetween;
mod rig;
mod sample;
mod skin;
#[cfg(test)]
mod symbol_tests;
pub use inbetween::Inbetween;
pub(crate) use sample::evaluate_timeline;
pub use sample::{JointPose, LayerInput, Pose, RigInputs, SampleTimeline, SlotPose};
pub use skin::ContourPose;
pub(crate) use skin::{pose_canvas, weight_canvas};

use super::{IdempotencyCache, SelectionError, WriteOutcome};
use crate::application::Editor;
use crate::messages::animation::contract::{CubicBezierHandles, CurveEditOperation, RigGizmoDelta};
use crate::messages::prelude::{DocumentMessage, FrontendMessage};
use document_format::animation::{
	Animation, AnimationError, Channel, Clip, ClipId, DefinitionId, Exposure, InstanceId, Interpolation, OffsetOverride, Parameter, ParameterValue, Property, Rig, Sampler, Source, Target, Tick,
	TimeError, TimelineError,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, thiserror::Error)]
pub enum Error {
	#[error(transparent)]
	Selection(#[from] SelectionError),
	#[error(transparent)]
	Animation(#[from] AnimationError),
	#[error(transparent)]
	Time(#[from] TimeError),
	#[error("Timeline edit could not be committed to document storage")]
	Storage,
	#[error("Timeline result is too large")]
	Limit,
	#[error("Expected startTick < tick < endTick within clip duration {0}")]
	InvalidInterval(u32),
}

pub(super) fn name_ok(name: &str) -> Result<(), Error> {
	if name.is_empty() || name.trim() != name || name.chars().any(char::is_control) {
		return Err(SelectionError::InvalidParameter("Use a nonempty name without control characters or surrounding whitespace".into()).into());
	}
	Ok(())
}

impl From<TimelineError> for Error {
	fn from(value: TimelineError) -> Self {
		Self::Animation(value.into())
	}
}

impl Error {
	pub fn code(&self) -> &'static str {
		match self {
			Self::Time(_) | Self::InvalidInterval(_) => "InvalidTick",
			Self::Animation(AnimationError::Timeline(TimelineError::Exposure { .. })) => "InvalidExposure",
			Self::Animation(AnimationError::Timeline(TimelineError::JointCycle(_)) | AnimationError::ReferenceCycle(_)) => "ReferenceCycle",
			Self::Animation(AnimationError::Timeline(TimelineError::Reference { .. }) | AnimationError::WrongOwner(..) | AnimationError::ClipOwner(..) | AnimationError::MissingClip(..)) => {
				"InvalidReference"
			}
			Self::Animation(_) => "InvalidAnimation",
			Self::Selection(SelectionError::Busy) => "Busy",
			Self::Selection(SelectionError::StaleDocument) => "StaleDocument",
			Self::Selection(_) => "InvalidEdit",
			Self::Storage => "StorageError",
			Self::Limit => "ResultTooLarge",
		}
	}
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EditTimeline {
	pub document_id: String,
	pub revision: String,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub request_id: Option<String>,
	pub operations: Vec<Operation>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "camelCase", rename_all_fields = "camelCase", deny_unknown_fields)]
pub enum Operation {
	SetRig {
		definition_id: DefinitionId,
		rig: Rig,
	},
	/// Upsert a complete clip under a document-local ID. References are checked after the batch.
	PutClip {
		clip_id: ClipId,
		clip: Clip,
	},
	BindInstance {
		instance_id: InstanceId,
		#[serde(deserialize_with = "Option::deserialize")]
		clip_id: Option<ClipId>,
	},
	/// Omitted collections keep their current values. An empty collection clears its overrides.
	SetOverrides {
		instance_id: InstanceId,
		parameters: Option<BTreeMap<String, ParameterValue>>,
		offsets: Option<Vec<OffsetOverride>>,
	},
	/// Select the local exposure at tick and replace only its intersection with that frame.
	RedrawFrame {
		clip_id: ClipId,
		slot: String,
		tick: u64,
		attachment: String,
	},
}

impl Operation {
	fn apply(&self, animation: &mut Animation) -> Result<(), Error> {
		match self {
			Self::SetRig { definition_id, rig } => {
				let definition = animation.definitions.get_mut(definition_id).ok_or_else(|| TimelineError::reference("definition", definition_id.0))?;
				definition.rig = rig.clone();
			}
			Self::PutClip { clip_id, clip } => {
				animation.clips.insert(*clip_id, clip.clone());
			}
			Self::BindInstance { instance_id, clip_id } => {
				let instance = animation.instances.get_mut(instance_id).ok_or_else(|| TimelineError::reference("instance", instance_id.0))?;
				instance.clip_id = *clip_id;
			}
			Self::SetOverrides { instance_id, parameters, offsets } => {
				let instance = animation.instances.get_mut(instance_id).ok_or_else(|| TimelineError::reference("instance", instance_id.0))?;
				if let Some(parameters) = parameters {
					instance.overrides.parameters.clone_from(parameters);
				}
				if let Some(offsets) = offsets {
					instance.overrides.offsets.clone_from(offsets);
				}
			}
			Self::RedrawFrame { clip_id, slot, tick, attachment } => {
				apply_redraw_frame(animation, *clip_id, slot, *tick, attachment, false)?;
			}
		}
		Ok(())
	}
}

/// Replace the single authoring frame containing `tick` on `slot` with `attachment`.
/// When `insert_if_missing` is false (wire `edit_timeline` contract), requires an existing exposure span at `tick`.
/// When `insert_if_missing` is true (desktop panel UI), creates a 1-frame exposure if `tick` currently falls back to default.
pub(crate) fn apply_redraw_frame(animation: &mut Animation, clip_id: ClipId, slot: &str, tick: u64, attachment: &str, insert_if_missing: bool) -> Result<(), Error> {
	let tick = u32::try_from(tick).map_err(|_| TimeError::OutOfRange(tick))?;
	let clip = animation.clips.get_mut(&clip_id).ok_or_else(|| TimelineError::reference("clip", clip_id.0))?;
	let step = animation.timebase.ticks_per_frame();
	let start = tick - tick % step;
	let end = start.saturating_add(step).min(clip.duration.get());
	if start >= end {
		return Err(TimelineError::Exposure {
			clip: clip_id,
			slot: slot.to_owned(),
			start,
			end,
		}
		.into());
	}
	let spans = &mut clip.timeline.exposures;
	if let Some(index) = spans.iter().position(|span| span.slot == slot && (span.start..span.end).contains(&tick)) {
		let original = spans.remove(index);
		let start = start.max(original.start);
		let end = end.min(original.end);
		let before = (original.start < start).then(|| Exposure { end: start, ..original.clone() });
		let replacement = Exposure {
			slot: slot.to_owned(),
			start,
			end,
			attachment: Some(attachment.to_owned()),
		};
		let after = (end < original.end).then_some(Exposure { start: end, ..original });
		spans.splice(index..index, before.into_iter().chain([replacement]).chain(after));
		Ok(())
	} else if insert_if_missing {
		apply_set_exposure(animation, clip_id, slot, start, end, Some(attachment.to_owned()))
	} else {
		Err(TimelineError::Exposure {
			clip: clip_id,
			slot: slot.to_owned(),
			start,
			end,
		}
		.into())
	}
}

/// Set an explicit exposure `[start, end)` on `slot`, trimming or splitting any overlapping exposures on the same slot.
pub(crate) fn apply_set_exposure(animation: &mut Animation, clip_id: ClipId, slot: &str, start: u32, end: u32, attachment: Option<String>) -> Result<(), Error> {
	let clip = animation.clips.get_mut(&clip_id).ok_or_else(|| TimelineError::reference("clip", clip_id.0))?;
	if start >= end || end > clip.duration.get() {
		return Err(TimelineError::Exposure {
			clip: clip_id,
			slot: slot.to_owned(),
			start,
			end,
		}
		.into());
	}
	let mut next_spans = Vec::with_capacity(clip.timeline.exposures.len() + 2);
	for existing in clip.timeline.exposures.drain(..) {
		if existing.slot != slot || existing.end <= start || existing.start >= end {
			next_spans.push(existing);
			continue;
		}
		if existing.start < start {
			next_spans.push(Exposure { end: start, ..existing.clone() });
		}
		if existing.end > end {
			next_spans.push(Exposure { start: end, ..existing });
		}
	}
	next_spans.push(Exposure {
		slot: slot.to_owned(),
		start,
		end,
		attachment,
	});
	next_spans.sort_by(|a, b| a.slot.cmp(&b.slot).then_with(|| a.start.cmp(&b.start)));
	clip.timeline.exposures = next_spans;
	Ok(())
}

/// Remove the explicit exposure matching `(slot, start, end)` so the interval falls back to the slot's default attachment.
pub(crate) fn apply_remove_exposure(animation: &mut Animation, clip_id: ClipId, slot: &str, start: u32, end: u32) -> Result<(), Error> {
	let clip = animation.clips.get_mut(&clip_id).ok_or_else(|| TimelineError::reference("clip", clip_id.0))?;
	let before = clip.timeline.exposures.len();
	clip.timeline.exposures.retain(|span| !(span.slot == slot && span.start == start && span.end == end));
	if clip.timeline.exposures.len() == before {
		return Err(TimelineError::Exposure {
			clip: clip_id,
			slot: slot.to_owned(),
			start,
			end,
		}
		.into());
	}
	Ok(())
}

/// Apply one or more incremental curve editor operations to the sampler bound to `(clip_id, target)`.
///
/// If multiple channels share the same sampler index, the sampler is cloned first so edits stay
/// isolated to `target`.
pub(crate) fn apply_curve_operations(animation: &mut Animation, clip_id: ClipId, target: &Target, operations: &[CurveEditOperation]) -> Result<(), Error> {
	let clip = animation.clips.get_mut(&clip_id).ok_or_else(|| TimelineError::reference("clip", clip_id.0))?;
	let duration = clip.duration.get();
	let channel_index = clip
		.timeline
		.channels
		.iter()
		.position(|channel| &channel.target == target && matches!(channel.source, Source::Sampler(_)))
		.ok_or_else(|| TimelineError::reference("curve channel", format!("{target:?}")))?;
	let Source::Sampler(mut sampler_index) = clip.timeline.channels[channel_index].source else {
		unreachable!();
	};
	if sampler_index >= clip.timeline.samplers.len() {
		return Err(TimelineError::reference("sampler", sampler_index).into());
	}

	// Clone shared samplers so editing one curve never mutates another channel.
	let shared_count = clip
		.timeline
		.channels
		.iter()
		.filter(|channel| channel.source == Source::Sampler(sampler_index))
		.count();
	if shared_count > 1 {
		let cloned = clip.timeline.samplers[sampler_index].clone();
		sampler_index = clip.timeline.samplers.len();
		clip.timeline.samplers.push(cloned);
		clip.timeline.channels[channel_index].source = Source::Sampler(sampler_index);
	}

	let sampler = &mut clip.timeline.samplers[sampler_index];
	for op in operations {
		op.validate().map_err(|_| TimelineError::Sampler(clip_id, sampler_index))?;
		match op {
			CurveEditOperation::SetInterpolation { interpolation } => {
				sampler.interpolation = *interpolation;
				match interpolation {
					Interpolation::CubicBezier => {
						let needed = sampler.keys.len().saturating_sub(1);
						if sampler.handles.len() != needed {
							sampler.handles.resize(needed, CubicBezierHandles::LINEAR.to_sampler_pair());
						}
					}
					Interpolation::Hold | Interpolation::Linear => {
						sampler.handles.clear();
					}
				}
			}
			CurveEditOperation::SetSegmentHandles { segment_index, handles } => {
				if sampler.interpolation != Interpolation::CubicBezier {
					sampler.interpolation = Interpolation::CubicBezier;
					let needed = sampler.keys.len().saturating_sub(1);
					sampler.handles.resize(needed, CubicBezierHandles::LINEAR.to_sampler_pair());
				}
				let slot = sampler.handles.get_mut(*segment_index).ok_or(TimelineError::Sampler(clip_id, sampler_index))?;
				*slot = handles.to_sampler_pair();
			}
			CurveEditOperation::MoveKeyframe { key_index, tick, value } => {
				if *key_index >= sampler.keys.len() || *tick > duration || !value.is_finite() {
					return Err(TimelineError::Sampler(clip_id, sampler_index).into());
				}
				if *key_index > 0 && *tick <= sampler.keys[*key_index - 1] {
					return Err(TimelineError::Sampler(clip_id, sampler_index).into());
				}
				if *key_index + 1 < sampler.keys.len() && *tick >= sampler.keys[*key_index + 1] {
					return Err(TimelineError::Sampler(clip_id, sampler_index).into());
				}
				sampler.keys[*key_index] = *tick;
				sampler.values[*key_index] = *value;
			}
			CurveEditOperation::InsertKeyframe { tick, value } => {
				if *tick > duration || !value.is_finite() {
					return Err(TimelineError::Sampler(clip_id, sampler_index).into());
				}
				match sampler.keys.binary_search(tick) {
					Ok(existing) => {
						sampler.values[existing] = *value;
					}
					Err(insert_pos) => {
						sampler.keys.insert(insert_pos, *tick);
						sampler.values.insert(insert_pos, *value);
						if sampler.interpolation == Interpolation::CubicBezier && sampler.keys.len() >= 2 {
							let handle_pos = insert_pos.min(sampler.handles.len());
							sampler.handles.insert(handle_pos, CubicBezierHandles::LINEAR.to_sampler_pair());
						}
					}
				}
			}
			CurveEditOperation::DeleteKeyframe { key_index } => {
				if sampler.keys.len() <= 1 || *key_index >= sampler.keys.len() {
					return Err(TimelineError::Sampler(clip_id, sampler_index).into());
				}
				sampler.keys.remove(*key_index);
				sampler.values.remove(*key_index);
				if sampler.interpolation == Interpolation::CubicBezier && !sampler.handles.is_empty() {
					let handle_pos = (*key_index).min(sampler.handles.len() - 1);
					sampler.handles.remove(handle_pos);
				}
			}
		}
	}
	Ok(())
}

/// Upsert a single `(tick, value)` keyframe into the sampler bound to `(clip_id, target)`.
///
/// Creates a new linear sampler and channel when `target` is not yet animated in `clip_id`, and
/// clones shared samplers so other channels remain untouched.
fn upsert_channel_keyframe(
	animation: &mut Animation,
	clip_id: ClipId,
	target: Target,
	rest_value: f64,
	tick: Tick,
	value: f64,
	param_values: &BTreeMap<String, ParameterValue>,
) -> Result<(), Error> {
	if !value.is_finite() {
		return Err(TimelineError::Transform(format!("{target:?}")).into());
	}
	let clip = animation.clips.get_mut(&clip_id).ok_or_else(|| TimelineError::reference("clip", clip_id.0))?;
	let duration = clip.duration.get();
	if tick > duration {
		return Err(TimeError::OutOfRange(u64::from(tick)).into());
	}

	if let Some(channel_index) = clip.timeline.channels.iter().position(|channel| channel.target == target) {
		let stored_value = if let Some(scale_param) = clip.timeline.channels[channel_index].scale_by.as_deref() {
			match param_values.get(scale_param) {
				Some(ParameterValue::Scalar(scale)) if scale.is_finite() && scale.abs() > 1e-12 => value / scale,
				_ => {
					clip.timeline.channels[channel_index].scale_by = None;
					value
				}
			}
		} else {
			value
		};

		match clip.timeline.channels[channel_index].source {
			Source::Sampler(mut sampler_index) => {
				if sampler_index >= clip.timeline.samplers.len() {
					return Err(TimelineError::reference("sampler", sampler_index).into());
				}
				let shared_count = clip
					.timeline
					.channels
					.iter()
					.filter(|channel| channel.source == Source::Sampler(sampler_index))
					.count();
				if shared_count > 1 {
					let cloned = clip.timeline.samplers[sampler_index].clone();
					sampler_index = clip.timeline.samplers.len();
					clip.timeline.samplers.push(cloned);
					clip.timeline.channels[channel_index].source = Source::Sampler(sampler_index);
				}
				let sampler = &mut clip.timeline.samplers[sampler_index];
				match sampler.keys.binary_search(&tick) {
					Ok(existing) => {
						sampler.values[existing] = stored_value;
					}
					Err(insert_pos) => {
						sampler.keys.insert(insert_pos, tick);
						sampler.values.insert(insert_pos, stored_value);
						if sampler.interpolation == Interpolation::CubicBezier && sampler.keys.len() >= 2 {
							let handle_pos = insert_pos.min(sampler.handles.len());
							sampler.handles.insert(handle_pos, CubicBezierHandles::LINEAR.to_sampler_pair());
						}
					}
				}
			}
			Source::Parameter(_) => {
				let (keys, values) = if tick > 0 { (vec![0, tick], vec![rest_value, value]) } else { (vec![tick], vec![value]) };
				let sampler_index = clip.timeline.samplers.len();
				clip.timeline.samplers.push(Sampler {
					keys,
					values,
					interpolation: Interpolation::Linear,
					handles: Vec::new(),
					time_channel: None,
				});
				clip.timeline.channels[channel_index].source = Source::Sampler(sampler_index);
				clip.timeline.channels[channel_index].scale_by = None;
			}
		}
	} else {
		let (keys, values) = if tick > 0 { (vec![0, tick], vec![rest_value, value]) } else { (vec![tick], vec![value]) };
		let sampler_index = clip.timeline.samplers.len();
		clip.timeline.samplers.push(Sampler {
			keys,
			values,
			interpolation: Interpolation::Linear,
			handles: Vec::new(),
			time_channel: None,
		});
		clip.timeline.channels.push(Channel {
			source: Source::Sampler(sampler_index),
			target,
			scale_by: None,
		});
	}
	Ok(())
}

fn clamp_scalar_param(param: Option<&Parameter>, value: f64) -> f64 {
	match param {
		Some(Parameter::Scalar { range: Some([min, max]), .. }) if min.is_finite() && max.is_finite() => value.clamp(*min, *max),
		_ => value,
	}
}

/// Apply a viewport rig gizmo pose delta (direct joint rotation or 2-bone IK target) to `animation`.
///
/// When `record_keyframe` is true, records/updates keyframes at `tick` in `clip_id` so the posed
/// joints persist on the timeline as a single undoable edit.
pub(crate) fn apply_rig_gizmo_delta(
	animation: &mut Animation,
	network: &crate::messages::portfolio::document::utility_types::network_interface::NodeNetworkInterface,
	instance_path: &[InstanceId],
	clip_id: ClipId,
	tick: Tick,
	delta: &RigGizmoDelta,
	record_keyframe: bool,
) -> Result<(), Error> {
	delta.validate().map_err(|msg| TimelineError::Transform(msg))?;
	let Some(&target_instance_id) = instance_path.last() else {
		return Err(TimelineError::reference("instance", 0).into());
	};
	let definition_id = animation
		.instances
		.get(&target_instance_id)
		.ok_or_else(|| TimelineError::reference("instance", target_instance_id.0))?
		.definition_id;
	let clip = animation.clips.get(&clip_id).ok_or_else(|| TimelineError::reference("clip", clip_id.0))?;
	if clip.definition_id != definition_id {
		return Err(TimelineError::reference("clip", clip_id.0).into());
	}
	if tick > clip.duration.get() {
		return Err(TimeError::OutOfRange(u64::from(tick)).into());
	}

	let mut param_values: BTreeMap<String, ParameterValue> = animation
		.definitions
		.get(&definition_id)
		.ok_or_else(|| TimelineError::reference("definition", definition_id.0))?
		.rig
		.parameters
		.iter()
		.map(|(name, param)| (name.clone(), param.default_value()))
		.collect();
	param_values.extend(animation.instances[&target_instance_id].overrides.parameters.clone());

	match delta {
		RigGizmoDelta::JointRotation { joint_id, rotation_radians } => {
			let rest_rotation = animation.definitions[&definition_id]
				.rig
				.joints
				.iter()
				.find(|joint| joint.id == *joint_id)
				.ok_or_else(|| TimelineError::reference("joint", joint_id))?
				.rest
				.rotation;
			if record_keyframe {
				upsert_channel_keyframe(
					animation,
					clip_id,
					Target::Joint {
						joint: joint_id.clone(),
						property: Property::Rotation,
					},
					rest_rotation,
					tick,
					*rotation_radians,
					&param_values,
				)?;
			} else if let Some(joint) = animation
				.definitions
				.get_mut(&definition_id)
				.and_then(|def| def.rig.joints.iter_mut().find(|j| j.id == *joint_id))
			{
				joint.rest.rotation = *rotation_radians;
			}
		}
		RigGizmoDelta::TwoBoneIkTarget {
			tip_joint_id,
			target_local,
			weight,
		} => {
			let (root_id, mid_id, target_x_param, target_y_param, effective_weight, clamped_x, clamped_y, root_rest, mid_rest) = {
				let definition = animation
					.definitions
					.get_mut(&definition_id)
					.ok_or_else(|| TimelineError::reference("definition", definition_id.0))?;
				let ik = definition
					.rig
					.two_bone_ik
					.iter_mut()
					.find(|ik| ik.tip == *tip_joint_id)
					.ok_or_else(|| TimelineError::reference("IK tip", tip_joint_id))?;
				if let Some(w) = weight {
					ik.weight = *w;
				}
				let root_id = ik.root.clone();
				let mid_id = ik.mid.clone();
				let target_x_param = ik.target.x.clone();
				let target_y_param = ik.target.y.clone();
				let effective_weight = ik.weight;
				let clamped_x = clamp_scalar_param(definition.rig.parameters.get(&target_x_param), target_local[0]);
				let clamped_y = clamp_scalar_param(definition.rig.parameters.get(&target_y_param), target_local[1]);
				let root_rest = definition.rig.joints.iter().find(|j| j.id == root_id).map_or(0., |j| j.rest.rotation);
				let mid_rest = definition.rig.joints.iter().find(|j| j.id == mid_id).map_or(0., |j| j.rest.rotation);
				(root_id, mid_id, target_x_param, target_y_param, effective_weight, clamped_x, clamped_y, root_rest, mid_rest)
			};

			if let Some(instance) = animation.instances.get_mut(&target_instance_id) {
				instance.overrides.parameters.insert(target_x_param.clone(), ParameterValue::Scalar(clamped_x));
				instance.overrides.parameters.insert(target_y_param.clone(), ParameterValue::Scalar(clamped_y));
			}
			param_values.insert(target_x_param.clone(), ParameterValue::Scalar(clamped_x));
			param_values.insert(target_y_param.clone(), ParameterValue::Scalar(clamped_y));

			if record_keyframe && effective_weight >= 1.0 - 1e-9 {
				let root_instance = instance_path[0];
				let request = SampleTimeline {
					instance_id: root_instance,
					tick: Some(u64::from(tick)),
					looping: false,
					parameters: BTreeMap::new(),
					clocks: BTreeMap::new(),
					rigs: BTreeMap::new(),
				};
				if let Ok(poses) = evaluate_timeline(animation, network, &request, crate::messages::animation::PlaybackPosition::exact(u64::from(tick))) {
					let relative_path = &instance_path[1..];
					if let Some(pose) = poses.iter().find(|pose| pose.instance_id == target_instance_id && pose.path.as_slice() == relative_path)
						&& let (Some(root_pose), Some(mid_pose)) = (pose.joints.get(&root_id), pose.joints.get(&mid_id))
					{
						let root_rot = root_pose.local.rotation;
						let mid_rot = mid_pose.local.rotation;
						upsert_channel_keyframe(
							animation,
							clip_id,
							Target::Joint {
								joint: root_id,
								property: Property::Rotation,
							},
							root_rest,
							tick,
							root_rot,
							&param_values,
						)?;
						upsert_channel_keyframe(
							animation,
							clip_id,
							Target::Joint {
								joint: mid_id,
								property: Property::Rotation,
							},
							mid_rest,
							tick,
							mid_rot,
							&param_values,
						)?;
					}
				}
			}
		}
	}
	Ok(())
}

/// Validate a proposed animation mutation against document layers and deformation sources, returning the GDD attribute delta.
pub(crate) fn prepare_animation_delta(
	document: &crate::messages::portfolio::document::DocumentMessageHandler,
	next: &Animation,
) -> Result<Option<document_graph_storage::AttributeDelta>, Error> {
	prepare_animation_delta_from(document, &document.animation, next)
}

/// Validate a proposed animation mutation against an explicit baseline (used when committing after a transient preview).
pub(crate) fn prepare_animation_delta_from(
	document: &crate::messages::portfolio::document::DocumentMessageHandler,
	baseline: &Animation,
	next: &Animation,
) -> Result<Option<document_graph_storage::AttributeDelta>, Error> {
	if *next == *baseline {
		return Ok(None);
	}
	let delta = next.attribute_delta()?;
	document.validate_attachment_layers(next)?;
	skin::validate_sources(next, &document.network_interface)?;
	Ok(Some(delta))
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TimelineSnapshot<'a> {
	pub document_id: String,
	pub revision: String,
	pub animation: &'a Animation,
}

#[derive(Debug, Serialize, PartialEq)]
pub struct MarkerHit<'a> {
	pub tick: u64,
	pub name: &'a str,
}

impl Editor {
	pub fn read_timeline(&self) -> Result<TimelineSnapshot<'_>, Error> {
		let (id, document) = self.selection_document()?;
		Ok(TimelineSnapshot {
			document_id: id.0.to_string(),
			revision: document.current_hash().to_string(),
			animation: &document.animation,
		})
	}

	pub fn edit_timeline(&mut self, request: &EditTimeline) -> Result<(Vec<FrontendMessage>, WriteOutcome), Error> {
		let key = IdempotencyCache::validate_request_id(request.request_id.as_deref())?;
		if let Some(key) = key
			&& let Some(record) = self.check_idempotent(&request.document_id, key)?
		{
			return Ok((Vec::new(), self.write_outcome(record, true)?));
		}
		let (id, document) = self.editable_document(&request.document_id, &request.revision)?;
		if request.operations.is_empty() {
			return Err(SelectionError::EmptyEdit.into());
		}
		let mut next = document.animation.clone();
		for op in &request.operations {
			op.apply(&mut next)?;
		}
		let mut messages = Vec::new();
		if next != document.animation {
			let delta = next.attribute_delta()?;
			document.validate_attachment_layers(&next)?;
			skin::validate_sources(&next, &document.network_interface)?;
			if document.storage().is_none() {
				return Err(Error::Storage);
			}
			messages = self.handle_message(DocumentMessage::CommitDocumentAttributes {
				deltas: vec![delta],
				action: "Edit Timeline".into(),
			});
			if self.selection_document()?.1.animation != next {
				return Err(Error::Storage);
			}
		}
		if let Some(key) = key {
			self.idempotency.insert(id, key.to_owned(), Default::default());
		}
		Ok((messages, self.write_outcome(Default::default(), false)?))
	}

	/// Enumerate (from, to] in elapsed ticks. At a seam, the ending marker precedes the next start.
	pub fn timeline_markers(&self, clip_id: ClipId, from: u64, to: u64, looping: bool) -> Result<impl Iterator<Item = MarkerHit<'_>>, Error> {
		let (_, document) = self.selection_document()?;
		let clip = document.animation.clips.get(&clip_id).ok_or_else(|| TimelineError::reference("clip", clip_id.0))?;
		let mut markers: Vec<_> = clip.timeline.markers.iter().collect();
		markers.sort_by_key(|marker| marker.time);
		let markers = std::sync::Arc::new(markers);
		let duration = u64::from(clip.duration.get());
		let laps = if looping { from / duration..=to / duration } else { 0..=0 };
		let laps = (from < to && !markers.is_empty()).then_some(laps);
		Ok(laps.into_iter().flatten().flat_map(move |lap| {
			let base = lap * duration;
			// Compare before adding the base on the final u64 lap.
			let start = markers.partition_point(|m| from >= base && u64::from(m.time) <= from - base);
			let end = markers.partition_point(|m| u64::from(m.time) <= to - base);
			let markers = markers.clone();
			(start..end).map(move |i| MarkerHit {
				name: &markers[i].name,
				tick: base + u64::from(markers[i].time),
			})
		}))
	}
}
