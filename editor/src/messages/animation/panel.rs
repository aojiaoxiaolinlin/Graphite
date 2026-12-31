//! Bounded panel state for the desktop Timeline and Symbol Library panels.
//! Pushed only on view subscription, document/clip switches, playback toggle, or animation edits —
//! never on playhead scrub or per-frame playback ticks.

use super::view::SymbolEditPath;
use crate::messages::prelude::DocumentId;
use document_format::animation::{Animation, Clip};
pub use document_format::animation::{ClipId, DefinitionId, InstanceId, LocalTransform, Mode, OffsetOverride, ParameterValue, Timebase};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

const MAX_CHILD_DEPTH: usize = 8;

#[cfg_attr(feature = "wasm", derive(tsify::Tsify), tsify(large_number_types_as_bigints))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnimationPanelState {
	pub document_id: DocumentId,
	pub playing: bool,
	#[cfg_attr(feature = "wasm", tsify(type = "{ ticksPerSecond: number, fps: { p: number, q: number } }"))]
	pub timebase: Timebase,
	pub active_clip: Option<ClipPanelDetail>,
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
}

#[cfg_attr(feature = "wasm", derive(tsify::Tsify), tsify(large_number_types_as_bigints))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipPanelDetail {
	pub clip_id: ClipId,
	pub definition_id: DefinitionId,
	pub name: String,
	pub duration: u32,
	pub slots: Vec<SlotTrackDetail>,
	pub children: Vec<ChildTrackDetail>,
	pub markers: Vec<MarkerEntry>,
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
	pub fn new(document_id: DocumentId, animation: &Animation, playing: bool, active_clip_id: Option<ClipId>, editing: Option<SymbolEditPath>) -> Self {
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
			playing,
			timebase: animation.timebase,
			active_clip,
			clips,
			definitions,
			instances,
			editing,
		}
	}
}

fn build_clip_detail(animation: &Animation, clip_id: ClipId, clip: &Clip, root_offsets: &[OffsetOverride], base_path: &[InstanceId]) -> ClipPanelDetail {
	let slots = build_slot_details(animation, clip);
	let mut visited = BTreeSet::from([clip_id]);
	let children = build_child_details(animation, clip, root_offsets, base_path, 0, &mut visited);
	let mut markers: Vec<MarkerEntry> = clip
		.timeline
		.markers
		.iter()
		.map(|marker| MarkerEntry {
			time: marker.time,
			name: marker.name.clone(),
		})
		.collect();
	markers.sort_by_key(|marker| marker.time);

	ClipPanelDetail {
		clip_id,
		definition_id: clip.definition_id,
		name: clip.name.clone(),
		duration: clip.duration.get(),
		slots,
		children,
		markers,
	}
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
			let mut markers: Vec<MarkerEntry> = child_clip
				.timeline
				.markers
				.iter()
				.map(|marker| MarkerEntry {
					time: marker.time,
					name: marker.name.clone(),
				})
				.collect();
			markers.sort_by_key(|marker| marker.time);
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
				markers,
				children,
			})
		})
		.collect()
}
