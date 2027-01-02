//! Bounded panel state for the desktop Timeline and Symbol Library panels.
//! Pushed only on view subscription, document/clip switches, playback toggle, or animation edits —
//! never on playhead scrub or per-frame playback ticks.

use super::contract::EditTransactionHeader;
use super::contract::authoring::{AttachmentRef, SocketBinding, WeightPool};
use super::view::SymbolEditPath;
use crate::messages::prelude::DocumentId;
pub use animation_rig::{Bone, solve_two_bone};
use document_format::animation::{Animation, Clip, Source};
pub use document_format::animation::{ClipId, DefinitionId, InstanceId, Interpolation, LocalTransform, Mode, OffsetOverride, ParameterValue, Property, Target, Timebase};
pub use document_format::animation::{Influence, Joint, Parameter, TwoBoneIk};
use kurbo::{CubicBez, ParamCurve, common::solve_itp};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

const MAX_CHILD_DEPTH: usize = 8;

fn default_looping() -> bool {
	true
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum SkinRequest {
	Weights(AttachmentRef),
	Pose,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct SkinCanvas {
	pub contours: Vec<Vec<[f64; 2]>>,
	pub vertices: Vec<[f64; 2]>,
	pub faces: Vec<[u32; 3]>,
	pub mesh_weights: Vec<Vec<Influence>>,
	pub points: Vec<[f64; 2]>,
	pub point_weights: Vec<Vec<Influence>>,
}

#[cfg_attr(feature = "wasm", derive(tsify::Tsify), tsify(large_number_types_as_bigints))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnimationPanelState {
	pub document_id: DocumentId,
	#[serde(default)]
	pub document_revision: String,
	pub playing: bool,
	#[serde(default = "default_looping")]
	pub looping: bool,
	/// Request key and definition-to-viewport matrix, returned only to a rest tool.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	#[cfg_attr(feature = "wasm", tsify(type = "unknown"))]
	pub rig_canvas: Option<(u64, [f64; 6])>,
	/// Full rows are returned only to the active brush, never in routine timeline snapshots.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	#[cfg_attr(feature = "wasm", tsify(type = "unknown"))]
	pub skin_canvas: Option<std::sync::Arc<SkinCanvas>>,
	#[cfg_attr(feature = "wasm", tsify(type = "{ ticksPerSecond: number, fps: { p: number, q: number } }"))]
	pub timebase: Timebase,
	pub active_clip: Option<ClipPanelDetail>,
	/// A definition can be edited before its first clip exists. With a clip, reuse its rig.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	#[cfg_attr(feature = "wasm", tsify(type = "unknown"))]
	pub unclipped_rig: Option<std::sync::Arc<RigPanelDetail>>,
	pub clips: Vec<ClipListEntry>,
	pub definitions: Vec<SymbolDefinitionEntry>,
	pub instances: Vec<SymbolInstanceEntry>,
	pub editing: Option<SymbolEditPath>,
}

#[cfg_attr(feature = "wasm", derive(tsify::Tsify), tsify(large_number_types_as_bigints))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipListEntry {
	pub clip_id: ClipId,
	pub definition_id: DefinitionId,
	pub definition_name: String,
	pub name: String,
	pub duration: u32,
	#[serde(default)]
	pub marker_count: usize,
	#[serde(default)]
	pub exposure_count: usize,
}

#[cfg_attr(feature = "wasm", derive(tsify::Tsify), tsify(large_number_types_as_bigints))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipPanelDetail {
	pub clip_id: ClipId,
	pub definition_id: DefinitionId,
	pub name: String,
	pub duration: u32,
	#[serde(default)]
	#[cfg_attr(feature = "wasm", tsify(type = "unknown"))]
	pub rig: std::sync::Arc<RigPanelDetail>,
	pub slots: Vec<SlotTrackDetail>,
	pub children: Vec<ChildTrackDetail>,
	pub markers: Vec<MarkerEntry>,
	#[serde(default)]
	pub curves: Vec<CurveTrackDetail>,
}

/// Only the active definition contributes rig data. Source artwork, morph pools and
/// animation samplers stay in the document or in the existing curve tracks. A shared
/// snapshot avoids duplicating mesh samples in the timeline's per-frame panel clone.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RigPanelDetail {
	pub joints: Vec<Joint>,
	pub sockets: BTreeSet<String>,
	#[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
	pub socket_bindings: BTreeMap<String, SocketBinding>,
	pub ik: Vec<TwoBoneIk>,
	pub parameters: BTreeMap<String, Parameter>,
	pub skins: BTreeMap<String, BTreeMap<String, String>>,
	pub parameter_channels: Vec<(String, Target, Option<String>)>,
	pub meshes: Vec<MeshSummary>,
	/// Includes unskinned and logical drawings so an inspector can offer the first binding.
	#[serde(default)]
	pub slots: Vec<SlotBinding>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SlotBinding {
	pub slot: String,
	pub joint: Option<String>,
	pub default_attachment: Option<String>,
	/// None denotes a logical drawing. Never copy the source artwork into the panel.
	pub attachments: BTreeMap<String, Option<u64>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MeshSummary {
	pub slot: String,
	pub attachment: String,
	pub points: u32,
	pub vertices: usize,
	/// With explicit control-point rows the editor has no bind geometry in this snapshot.
	pub weight_strip: bool,
	pub triangles: usize,
	/// The first rows in storage order. None for synthetic bend samples without row indices.
	#[serde(default)]
	pub sample_pool: Option<WeightPool>,
	pub sample: Vec<([f64; 2], Vec<Influence>)>,
	pub faces: Vec<[u32; 3]>,
	/// Original joint order for WeightRow influences, independent of the hierarchy sort.
	pub joints: Vec<(String, [f64; 6])>,
}

fn rig_detail(animation: &Animation, definition_id: DefinitionId, clip: Option<&Clip>) -> RigPanelDetail {
	let Some(definition) = animation.definitions.get(&definition_id) else {
		return RigPanelDetail::default();
	};
	let rig = &definition.rig;
	let joints: Vec<_> = rig.joint_order(definition_id).unwrap_or_default().into_iter().cloned().collect();
	// Match the viewport's named, unattached leaf convention.
	let occupied: BTreeSet<_> = rig
		.joints
		.iter()
		.filter_map(|j| j.parent.as_ref())
		.chain(rig.slots.iter().filter_map(|s| s.joint.as_ref()))
		.chain(
			animation
				.clips
				.values()
				.filter(|c| c.definition_id == definition_id)
				.flat_map(|c| &c.timeline.children)
				.filter_map(|c| c.joint.as_ref()),
		)
		.collect();
	let mut sockets: BTreeSet<_> = joints
		.iter()
		.filter(|joint| joint.parent.is_some() && !occupied.contains(&joint.id) && (joint.id == "tip" || joint.id.starts_with("socket") || joint.id.ends_with("_socket")))
		.map(|j| j.id.clone())
		.collect();
	sockets.extend(rig.sockets.keys().cloned());
	let socket_bindings = joints
		.iter()
		.filter(|j| sockets.contains(&j.id))
		.filter_map(|j| {
			let binding = match rig.sockets.get(&j.id) {
				Some(Some(s)) => SocketBinding::Surface {
					binding: AttachmentRef {
						slot: s.slot.clone(),
						attachment: s.attachment.clone(),
					},
					path: s.path,
					contour: s.contour,
					segment: s.segment,
					t: s.t,
				},
				_ => SocketBinding::Transform {
					joint: j.parent.clone()?,
					local: j.rest,
				},
			};
			Some((j.id.clone(), binding))
		})
		.collect();
	let parameter_channels = clip
		.into_iter()
		.flat_map(|clip| &clip.timeline.channels)
		.filter_map(|channel| {
			let Source::Parameter(source) = &channel.source else { return None };
			Some((source.clone(), channel.target.clone(), channel.scale_by.clone()))
		})
		.collect();

	let mut meshes = Vec::new();
	for slot in &rig.slots {
		for (attachment, deformation) in &slot.deformations {
			let Some(skin) = &deformation.skin else { continue };
			let mut summary = MeshSummary {
				slot: slot.id.clone(),
				attachment: attachment.clone(),
				points: deformation.point_count,
				vertices: 0,
				weight_strip: skin.mesh.is_none() && skin.bend.is_none(),
				triangles: 0,
				sample_pool: None,
				sample: Vec::new(),
				faces: Vec::new(),
				joints: rig.joints.iter().zip(&skin.inverse_bind).map(|(j, m)| (j.id.clone(), *m)).collect(),
			};
			// Keep the thumbnail bounded even for production meshes.
			if let Some(mesh) = &skin.mesh {
				summary.sample_pool = Some(WeightPool::MeshVertex);
				summary.vertices = mesh.vertices.len();
				summary.triangles = mesh.triangles.iter().map(Vec::len).sum();
				for (i, &point) in mesh.vertices.iter().take(128).enumerate() {
					let weights = mesh.weights.get(i).cloned().unwrap_or_else(|| skin.bend.into_iter().flat_map(|b| b.influences(point)).collect());
					summary.sample.push((point, weights));
				}
				summary.faces = mesh
					.triangles
					.iter()
					.flatten()
					.take(192)
					.filter(|face| face.iter().all(|&i| (i as usize) < summary.sample.len()))
					.copied()
					.collect();
			} else if let Some(bend) = skin.bend {
				for i in 0..=16 {
					let point = std::array::from_fn(|axis| bend.from[axis] + (bend.to[axis] - bend.from[axis]) * f64::from(i) / 16.);
					summary.sample.push((point, bend.influences(point).collect()));
				}
			} else {
				// Point rows have no geometry in the panel snapshot. Plot as a weight strip.
				summary.sample_pool = Some(WeightPool::ControlPoint);
				summary.sample = skin.weights.iter().take(128).enumerate().map(|(i, row)| ([i as f64, 0.], row.clone())).collect();
			}
			meshes.push(summary);
		}
	}
	RigPanelDetail {
		joints,
		sockets,
		socket_bindings,
		ik: rig.two_bone_ik.clone(),
		parameters: rig.parameters.clone(),
		skins: rig.skins.clone(),
		parameter_channels,
		meshes,
		slots: rig
			.slots
			.iter()
			.map(|slot| SlotBinding {
				slot: slot.id.clone(),
				joint: slot.joint.clone(),
				default_attachment: slot.default_attachment.clone(),
				attachments: slot.attachments.clone(),
			})
			.collect(),
	}
}

#[cfg_attr(feature = "wasm", derive(tsify::Tsify), tsify(large_number_types_as_bigints))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CurveTrackDetail {
	pub label: String,
	#[cfg_attr(feature = "wasm", tsify(type = "unknown"))]
	pub target: Target,
	#[cfg_attr(feature = "wasm", tsify(type = "string"))]
	pub interpolation: Interpolation,
	pub keys: Vec<u32>,
	pub values: Vec<f64>,
	#[serde(default)]
	pub handles: Vec<[[f64; 2]; 2]>,
	#[serde(default)]
	pub time_channel: Option<String>,
	#[serde(default)]
	pub scale_by: Option<String>,
}

#[cfg_attr(feature = "wasm", derive(tsify::Tsify))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SlotTrackDetail {
	pub slot: String,
	pub joint: Option<String>,
	pub default_attachment: Option<String>,
	pub attachments: Vec<String>,
	pub exposures: Vec<ExposureSpan>,
}

#[cfg_attr(feature = "wasm", derive(tsify::Tsify))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExposureSpan {
	pub start: u32,
	pub end: u32,
	pub attachment: Option<String>,
}

#[cfg_attr(feature = "wasm", derive(tsify::Tsify), tsify(large_number_types_as_bigints))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChildTrackDetail {
	pub instance_id: InstanceId,
	pub path: Vec<InstanceId>,
	pub definition_id: DefinitionId,
	pub definition_name: String,
	pub clip_id: ClipId,
	pub clip_name: String,
	pub clip_duration: u32,
	pub joint: Option<String>,
	pub start: u32,
	pub end: Option<u32>,
	pub offset: i32,
	pub override_offset: Option<i32>,
	pub rate: f64,
	pub mode: Mode,
	pub slots: Vec<SlotTrackDetail>,
	pub markers: Vec<MarkerEntry>,
	#[serde(default)]
	pub curves: Vec<CurveTrackDetail>,
	pub children: Vec<ChildTrackDetail>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ChildLocalTime {
	pub tick: f64,
	pub frame: u64,
	pub effective_offset: i32,
	pub overridden: bool,
}

#[cfg_attr(feature = "wasm", derive(tsify::Tsify))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MarkerEntry {
	/// Index in the locked source clip, independent of the panel's time sort. Legacy rows
	/// without an index must be refreshed before deletion.
	#[serde(default)]
	pub source_index: Option<usize>,
	pub time: u32,
	pub name: String,
}

#[cfg_attr(feature = "wasm", derive(tsify::Tsify), tsify(large_number_types_as_bigints))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SymbolDefinitionEntry {
	pub definition_id: DefinitionId,
	pub name: String,
	pub origin: [f64; 2],
	pub layer_id: Option<u64>,
	pub instance_count: usize,
	pub clip_count: usize,
	pub slot_count: usize,
	pub joint_count: usize,
}

#[cfg_attr(feature = "wasm", derive(tsify::Tsify), tsify(large_number_types_as_bigints))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SymbolInstanceEntry {
	pub instance_id: InstanceId,
	/// Optional scene-layer alias, populated by the editor when a placement has its own name.
	#[serde(default, skip_serializing_if = "String::is_empty")]
	pub alias: String,
	pub definition_id: DefinitionId,
	pub definition_name: String,
	pub parent_definition_id: Option<DefinitionId>,
	pub clip_id: Option<ClipId>,
	pub clip_name: Option<String>,
	pub layer_id: Option<u64>,
	pub transform: LocalTransform,
	pub opacity: Option<f64>,
	pub parameter_overrides: BTreeMap<String, ParameterValue>,
	pub offset_overrides: Vec<OffsetOverride>,
}

impl ClipPanelDetail {
	/// Look up a slot by `(clip_id, slot_name)` in this clip or any nested child clip, returning `(clip_duration, slot)`.
	pub fn find_slot(&self, clip_id: ClipId, slot: &str) -> Option<(u32, &SlotTrackDetail)> {
		if self.clip_id == clip_id {
			return self.slots.iter().find(|entry| entry.slot == slot).map(|entry| (self.duration, entry));
		}
		fn find_in_children<'a>(children: &'a [ChildTrackDetail], clip_id: ClipId, slot: &str) -> Option<(u32, &'a SlotTrackDetail)> {
			for child in children {
				if child.clip_id == clip_id
					&& let Some(entry) = child.slots.iter().find(|entry| entry.slot == slot)
				{
					return Some((child.clip_duration, entry));
				}
				if let Some(found) = find_in_children(&child.children, clip_id, slot) {
					return Some(found);
				}
			}
			None
		}
		find_in_children(&self.children, clip_id, slot)
	}

	/// Look up a slot together with its clip-local tick evaluated from `root_tick` (or `None` if the child is inactive at `root_tick`).
	pub fn find_slot_at(&self, clip_id: ClipId, slot: &str, root_tick: f64, timebase: Timebase) -> Option<(u32, Option<u64>, &SlotTrackDetail)> {
		if self.clip_id == clip_id {
			return self
				.slots
				.iter()
				.find(|entry| entry.slot == slot)
				.map(|entry| (self.duration, Some(root_tick.max(0.).round() as u64), entry));
		}
		fn find_in_children<'a>(
			children: &'a [ChildTrackDetail],
			clip_id: ClipId,
			slot: &str,
			parent_tick: Option<f64>,
			timebase: Timebase,
		) -> Option<(u32, Option<u64>, &'a SlotTrackDetail)> {
			for child in children {
				let local_tick = parent_tick.and_then(|pt| child.evaluate_local_time(pt, timebase)).map(|lt| lt.tick);
				if child.clip_id == clip_id
					&& let Some(entry) = child.slots.iter().find(|entry| entry.slot == slot)
				{
					return Some((child.clip_duration, local_tick.map(|t| t.max(0.).round() as u64), entry));
				}
				if let Some(found) = find_in_children(&child.children, clip_id, slot, local_tick, timebase) {
					return Some(found);
				}
			}
			None
		}
		find_in_children(&self.children, clip_id, slot, Some(root_tick), timebase)
	}

	/// Look up a continuous curve track by `(clip_id, target)` in this clip or any nested child clip.
	pub fn find_curve(&self, clip_id: ClipId, target: &Target) -> Option<(u32, &CurveTrackDetail)> {
		if self.clip_id == clip_id {
			return self.curves.iter().find(|entry| &entry.target == target).map(|entry| (self.duration, entry));
		}
		fn find_in_children<'a>(children: &'a [ChildTrackDetail], clip_id: ClipId, target: &Target) -> Option<(u32, &'a CurveTrackDetail)> {
			for child in children {
				if child.clip_id == clip_id
					&& let Some(entry) = child.curves.iter().find(|entry| &entry.target == target)
				{
					return Some((child.clip_duration, entry));
				}
				if let Some(found) = find_in_children(&child.children, clip_id, target) {
					return Some(found);
				}
			}
			None
		}
		find_in_children(&self.children, clip_id, target)
	}
}

impl CurveTrackDetail {
	/// Evaluate this curve at a continuous tick coordinate, matching `editor/src/selection/timeline/sample.rs`
	/// and the G2DA v1 player's cubic-Bezier / linear / hold sampling.
	pub fn evaluate(&self, input: f64) -> f64 {
		if self.keys.is_empty() || self.values.is_empty() {
			return 0.;
		}
		let right = self.keys.partition_point(|&key| f64::from(key) <= input);
		if right == 0 {
			return self.values[0];
		}
		let left = right - 1;
		let start = f64::from(self.keys[left]);
		let value = self.values[left];
		if right >= self.keys.len() || input == start || self.interpolation == Interpolation::Hold {
			return value;
		}
		let end = f64::from(self.keys[right]);
		let next = self.values[right];
		let fraction = (input - start) / (end - start);
		if self.interpolation == Interpolation::Linear || left >= self.handles.len() {
			let sum = (end - input) * value + (input - start) * next;
			if sum.is_finite() {
				return sum / (end - start);
			}
			return (1. - fraction) * value + fraction * next;
		}
		let [[x1, y1], [x2, y2]] = self.handles[left];
		let curve = CubicBez::new((0., 0.), (x1, y1), (x2, y2), (1., 1.));
		let t = solve_itp(|t| curve.eval(t).x - fraction, 0., 1., 1e-12, 1, 0.2, -fraction, 1. - fraction);
		let weight = curve.eval(t).y;
		(1. - weight) * value + weight * next
	}
}

impl SlotTrackDetail {
	/// Active attachment at `local_tick` in clip-local ticks, using half-open `[start, end)` semantics.
	pub fn active_attachment(&self, local_tick: f64) -> Option<&str> {
		if let Some(span) = self
			.exposures
			.iter()
			.find(|span| local_tick >= f64::from(span.start) && local_tick < f64::from(span.end))
		{
			span.attachment.as_deref()
		} else {
			self.default_attachment.as_deref()
		}
	}
}

impl ChildTrackDetail {
	/// Evaluate local tick and frame for this nested child track from its parent's local tick.
	/// Matches `editor/src/selection/timeline/sample.rs` exactly, returning `None` outside `[start, end)`.
	pub fn evaluate_local_time(&self, parent_tick: f64, timebase: Timebase) -> Option<ChildLocalTime> {
		if parent_tick < f64::from(self.start) || self.end.is_some_and(|end| parent_tick >= f64::from(end)) {
			return None;
		}
		let effective_offset = self.override_offset.unwrap_or(self.offset);
		let mapped = match self.mode {
			Mode::Fixed => f64::from(effective_offset),
			Mode::Once | Mode::Loop => (parent_tick - f64::from(self.start)) * self.rate + f64::from(effective_offset),
		};
		let end = f64::from(self.clip_duration.max(1));
		let tick = if self.mode == Mode::Loop {
			mapped.rem_euclid(end).min(end.next_down())
		} else {
			mapped.clamp(0., end)
		};
		let visible = tick.min(end.next_down());
		let frame = timebase.tick_to_frame(visible as u32);
		Some(ChildLocalTime {
			tick,
			frame,
			effective_offset,
			overridden: self.override_offset.is_some(),
		})
	}
}

impl SymbolInstanceEntry {
	pub fn has_overrides(&self) -> bool {
		!self.parameter_overrides.is_empty() || !self.offset_overrides.is_empty() || self.opacity.is_some()
	}
}

impl AnimationPanelState {
	/// Capture once at gesture start. Legacy panels with no revision cannot initiate edits.
	pub fn authoring_header(&self) -> Option<EditTransactionHeader> {
		(!self.document_revision.trim().is_empty()).then(|| EditTransactionHeader {
			document_id: self.document_id.0.to_string(),
			revision: self.document_revision.clone(),
			request_id: None,
		})
	}

	pub fn authoring_rig(&self) -> Option<(DefinitionId, &RigPanelDetail)> {
		if let Some(clip) = &self.active_clip {
			return Some((clip.definition_id, &clip.rig));
		}
		let owner = self.editing.as_ref().map(|e| e.definition_id).or_else(|| match self.definitions.as_slice() {
			[only] => Some(only.definition_id),
			_ => None,
		})?;
		Some((owner, self.unclipped_rig.as_deref()?))
	}

	pub fn new(document_id: DocumentId, document_revision: String, animation: &Animation, playing: bool, active_clip_id: Option<ClipId>, editing: Option<SymbolEditPath>) -> Self {
		let clips = animation
			.clips
			.iter()
			.map(|(&clip_id, clip)| ClipListEntry {
				clip_id,
				definition_id: clip.definition_id,
				definition_name: animation
					.definitions
					.get(&clip.definition_id)
					.map(|def| def.name.clone())
					.unwrap_or_else(|| format!("Definition {}", clip.definition_id.0)),
				name: clip.name.clone(),
				duration: clip.duration.get(),
				marker_count: clip.timeline.markers.len(),
				exposure_count: clip.timeline.exposures.len(),
			})
			.collect();

		let definitions = animation
			.definitions
			.iter()
			.map(|(&definition_id, def)| {
				let instance_count = animation.instances.values().filter(|inst| inst.definition_id == definition_id).count();
				let clip_count = animation.clips.values().filter(|clip| clip.definition_id == definition_id).count();
				SymbolDefinitionEntry {
					definition_id,
					name: def.name.clone(),
					origin: def.origin,
					layer_id: def.layer_id,
					instance_count,
					clip_count,
					slot_count: def.rig.slots.len(),
					joint_count: def.rig.joints.len(),
				}
			})
			.collect();

		let instances = animation
			.instances
			.iter()
			.map(|(&instance_id, inst)| SymbolInstanceEntry {
				instance_id,
				alias: String::new(),
				definition_id: inst.definition_id,
				definition_name: animation
					.definitions
					.get(&inst.definition_id)
					.map(|def| def.name.clone())
					.unwrap_or_else(|| format!("Definition {}", inst.definition_id.0)),
				parent_definition_id: inst.parent_definition_id,
				clip_id: inst.clip_id,
				clip_name: inst.clip_id.and_then(|cid| animation.clips.get(&cid).map(|clip| clip.name.clone())),
				layer_id: inst.layer_id,
				transform: inst.transform,
				opacity: inst.opacity,
				parameter_overrides: inst.overrides.parameters.clone(),
				offset_overrides: inst.overrides.offsets.clone(),
			})
			.collect();

		// Determine root instance overrides if editing a specific instance path or if the active clip belongs to a root instance.
		let root_offsets: &[OffsetOverride] = editing
			.as_ref()
			.and_then(|path| path.instance_path.first())
			.and_then(|root_id| animation.instances.get(root_id))
			.or_else(|| {
				active_clip_id.and_then(|cid| {
					animation
						.instances
						.values()
						.find(|inst| inst.parent_definition_id.is_none() && inst.clip_id == Some(cid))
				})
			})
			.map_or(&[], |inst| inst.overrides.offsets.as_slice());

		let base_path: Vec<InstanceId> = editing.as_ref().map(|path| path.instance_path.iter().skip(1).copied().collect()).unwrap_or_default();

		let active_clip = active_clip_id
			.and_then(|cid| animation.clips.get(&cid).map(|clip| (cid, clip)))
			.map(|(cid, clip)| build_clip_detail(animation, cid, clip, root_offsets, &base_path));

		Self {
			document_id,
			document_revision,
			playing,
			looping: default_looping(),
			rig_canvas: None,
			skin_canvas: None,
			timebase: animation.timebase,
			unclipped_rig: editing
				.as_ref()
				.map(|path| path.definition_id)
				.or_else(|| (animation.definitions.len() == 1).then(|| *animation.definitions.keys().next().unwrap()))
				.filter(|_| active_clip.is_none())
				.map(|owner| std::sync::Arc::new(rig_detail(animation, owner, None))),
			active_clip,
			clips,
			definitions,
			instances,
			editing,
		}
	}
}

fn marker_entries(clip: &Clip) -> Vec<MarkerEntry> {
	let mut markers: Vec<_> = clip
		.timeline
		.markers
		.iter()
		.enumerate()
		.map(|(index, marker)| MarkerEntry {
			source_index: Some(index),
			time: marker.time,
			name: marker.name.clone(),
		})
		.collect();
	markers.sort_by_key(|marker| marker.time);
	markers
}

fn build_clip_detail(animation: &Animation, clip_id: ClipId, clip: &Clip, root_offsets: &[OffsetOverride], base_path: &[InstanceId]) -> ClipPanelDetail {
	let slots = build_slot_details(animation, clip);
	let mut visited = BTreeSet::from([clip_id]);
	let children = build_child_details(animation, clip, root_offsets, base_path, 0, &mut visited);
	let curves = build_curve_details(animation, clip);

	ClipPanelDetail {
		clip_id,
		definition_id: clip.definition_id,
		name: clip.name.clone(),
		duration: clip.duration.get(),
		rig: std::sync::Arc::new(rig_detail(animation, clip.definition_id, Some(clip))),
		slots,
		children,
		markers: marker_entries(clip),
		curves,
	}
}

pub fn property_short_name(property: Property) -> &'static str {
	match property {
		Property::X => "x",
		Property::Y => "y",
		Property::Rotation => "rotation",
		Property::ScaleX => "scaleX",
		Property::ScaleY => "scaleY",
	}
}

fn format_target_label(animation: &Animation, target: &Target) -> String {
	match target {
		Target::Joint { joint, property } => format!("{joint}.{}", property_short_name(*property)),
		Target::Instance { instance, property } => {
			let name = animation
				.instances
				.get(instance)
				.and_then(|inst| animation.definitions.get(&inst.definition_id))
				.map(|def| def.name.as_str())
				.unwrap_or("inst");
			format!("{name}#{}.{}", instance.0, property_short_name(*property))
		}
		Target::Parameter { instance, name } => {
			let def_name = animation
				.instances
				.get(instance)
				.and_then(|inst| animation.definitions.get(&inst.definition_id))
				.map(|def| def.name.as_str())
				.unwrap_or("inst");
			format!("{def_name}#{}.{name}", instance.0)
		}
		Target::Morph { slot, name } => format!("{slot}.{name}"),
	}
}

fn build_curve_details(animation: &Animation, clip: &Clip) -> Vec<CurveTrackDetail> {
	clip.timeline
		.channels
		.iter()
		.filter_map(|channel| {
			let Source::Sampler(sampler_index) = channel.source else {
				return None;
			};
			let sampler = clip.timeline.samplers.get(sampler_index)?;
			Some(CurveTrackDetail {
				label: format_target_label(animation, &channel.target),
				target: channel.target.clone(),
				interpolation: sampler.interpolation,
				keys: sampler.keys.clone(),
				values: sampler.values.clone(),
				handles: sampler.handles.clone(),
				time_channel: sampler.time_channel.clone(),
				scale_by: channel.scale_by.clone(),
			})
		})
		.collect()
}

fn build_slot_details(animation: &Animation, clip: &Clip) -> Vec<SlotTrackDetail> {
	let Some(definition) = animation.definitions.get(&clip.definition_id) else {
		return Vec::new();
	};
	definition
		.rig
		.slots
		.iter()
		.map(|slot| {
			let mut exposures: Vec<ExposureSpan> = clip
				.timeline
				.exposures
				.iter()
				.filter(|span| span.slot == slot.id)
				.map(|span| ExposureSpan {
					start: span.start,
					end: span.end,
					attachment: span.attachment.clone(),
				})
				.collect();
			exposures.sort_by_key(|span| span.start);
			SlotTrackDetail {
				slot: slot.id.clone(),
				joint: slot.joint.clone(),
				default_attachment: slot.default_attachment.clone(),
				attachments: slot.attachments.keys().cloned().collect(),
				exposures,
			}
		})
		.collect()
}

fn build_child_details(
	animation: &Animation,
	clip: &Clip,
	root_offsets: &[OffsetOverride],
	parent_path: &[InstanceId],
	depth: usize,
	visited: &mut BTreeSet<ClipId>,
) -> Vec<ChildTrackDetail> {
	if depth >= MAX_CHILD_DEPTH {
		return Vec::new();
	}
	clip.timeline
		.children
		.iter()
		.filter_map(|child| {
			let child_clip = animation.clips.get(&child.clip)?;
			let instance = animation.instances.get(&child.instance)?;
			let definition_name = animation
				.definitions
				.get(&instance.definition_id)
				.map(|def| def.name.clone())
				.unwrap_or_else(|| format!("Definition {}", instance.definition_id.0));
			let mut path = parent_path.to_vec();
			path.push(child.instance);
			let override_offset = root_offsets.iter().find(|binding| binding.path == path).map(|binding| binding.offset);
			let slots = build_slot_details(animation, child_clip);
			let curves = build_curve_details(animation, child_clip);
			let children = if visited.insert(child.clip) {
				let nested = build_child_details(animation, child_clip, root_offsets, &path, depth + 1, visited);
				visited.remove(&child.clip);
				nested
			} else {
				Vec::new()
			};
			Some(ChildTrackDetail {
				instance_id: child.instance,
				path,
				definition_id: instance.definition_id,
				definition_name,
				clip_id: child.clip,
				clip_name: child_clip.name.clone(),
				clip_duration: child_clip.duration.get(),
				joint: child.joint.clone(),
				start: child.start,
				end: child.end,
				offset: child.offset,
				override_offset,
				rate: child.rate,
				mode: child.mode,
				slots,
				markers: marker_entries(child_clip),
				curves,
				children,
			})
		})
		.collect()
}
