//! Transient timeline state. The frontend receives one bounded window on activation or edits,
//! then only the document ID and tick while scrubbing or playing.

use crate::messages::prelude::DocumentId;
use document_format::animation::{Animation, ClipId, DefinitionId, InstanceId, Source, Target, Timebase};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[cfg_attr(feature = "wasm", derive(tsify::Tsify))]
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OnionSkin {
	pub enabled: bool,
	pub before: u8,
	pub after: u8,
	pub opacity: f32,
}

impl OnionSkin {
	/// Neighboring `(frame_offset, tick)` pairs derived from the document timebase.
	pub(crate) fn sample_ticks(self, tick: u64, timebase: Timebase) -> impl Iterator<Item = (i16, u64)> {
		let step = i64::from(timebase.ticks_per_frame());
		(-i16::from(self.before)..=i16::from(self.after)).filter_map(move |offset| {
			if !self.enabled || offset == 0 {
				return None;
			}
			Some((offset, tick.checked_add_signed(i64::from(offset) * step)?))
		})
	}
}

impl Default for OnionSkin {
	fn default() -> Self {
		Self {
			enabled: false,
			before: 2,
			after: 2,
			opacity: 0.35,
		}
	}
}

#[cfg_attr(feature = "wasm", derive(tsify::Tsify))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SymbolEditPath {
	#[cfg_attr(feature = "wasm", tsify(type = "bigint"))]
	pub definition_id: DefinitionId,
	/// Scene placement through the edited instance, or empty when editing a definition directly.
	#[cfg_attr(feature = "wasm", tsify(type = "bigint[]"))]
	pub instance_path: Vec<InstanceId>,
}

/// A root owns its own opacity and parameters. Nested timing overrides live on
/// that root, indexed by the path below it, never on a shared child placement.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum InstanceEdit {
	Opacity(f64),
	Offset(i32),
	Restore,
}

impl SymbolEditPath {
	pub(crate) fn valid(&self, animation: &Animation) -> bool {
		let mut parent = None;
		for id in &self.instance_path {
			let Some(instance) = animation.instances.get(id) else { return false };
			if instance.parent_definition_id != parent {
				return false;
			}
			parent = Some(instance.definition_id);
		}
		animation.definitions.contains_key(&self.definition_id) && parent.is_none_or(|id| id == self.definition_id)
	}
}

#[cfg_attr(feature = "wasm", derive(tsify::Tsify))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnimationViewOptions {
	#[cfg_attr(feature = "wasm", tsify(type = "bigint | null"))]
	pub clip_id: Option<ClipId>,
	pub first_track: usize,
	pub track_count: u8,
	pub onion_skin: OnionSkin,
	pub editing: Option<SymbolEditPath>,
}

impl Default for AnimationViewOptions {
	fn default() -> Self {
		Self {
			clip_id: None,
			first_track: 0,
			track_count: 32,
			onion_skin: OnionSkin::default(),
			editing: None,
		}
	}
}

#[cfg_attr(feature = "wasm", derive(tsify::Tsify))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum TrackSummary {
	Channel {
		#[cfg_attr(feature = "wasm", tsify(type = "{ kind: string }"))]
		target: Target,
		keys: usize,
	},
	Slot {
		slot: String,
		exposures: usize,
	},
	Child {
		#[cfg_attr(feature = "wasm", tsify(type = "bigint"))]
		instance: InstanceId,
		#[cfg_attr(feature = "wasm", tsify(type = "bigint"))]
		clip: ClipId,
		start: u32,
		end: u32,
	},
	Markers {
		count: usize,
	},
}

#[cfg_attr(feature = "wasm", derive(tsify::Tsify), tsify(large_number_types_as_bigints))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnimationView {
	pub document_id: DocumentId,
	#[cfg_attr(feature = "wasm", tsify(type = "{ ticksPerSecond: number, fps: { p: number, q: number } }"))]
	pub timebase: Timebase,
	pub tick: u64,
	pub options: AnimationViewOptions,
	pub total_tracks: usize,
	pub tracks: Vec<TrackSummary>,
}

impl AnimationView {
	pub(super) fn resolve_clip(animation: &Animation, options: &AnimationViewOptions) -> Option<ClipId> {
		let owner = options.editing.as_ref().map(|path| path.definition_id);
		let matches_owner = |clip: &document_format::animation::Clip| owner.is_none_or(|id| id == clip.definition_id);
		options
			.clip_id
			.filter(|id| animation.clips.get(id).is_some_and(matches_owner))
			.or_else(|| animation.clips.iter().find_map(|(&id, clip)| matches_owner(clip).then_some(id)))
	}

	pub(super) fn new(document_id: DocumentId, animation: &Animation, tick: u64, mut options: AnimationViewOptions) -> Self {
		// A history change can remove a placement or clip while this tab is inactive.
		options.editing = options.editing.filter(|path| path.valid(animation));
		options.clip_id = Self::resolve_clip(animation, &options);
		let mut view = Self {
			document_id,
			timebase: animation.timebase,
			tick,
			options,
			total_tracks: 0,
			tracks: Vec::new(),
		};
		let Some(id) = view.options.clip_id else { return view };
		let clip = &animation.clips[&id];
		let timeline = &clip.timeline;
		let slots = &animation.definitions[&clip.definition_id].rig.slots;
		view.total_tracks = timeline.channels.len() + slots.len() + timeline.children.len() + usize::from(!timeline.markers.is_empty());
		let start = view.options.first_track.min(view.total_tracks);
		let end = (start + usize::from(view.options.track_count)).min(view.total_tracks);
		let mut visible_slots = BTreeMap::new();
		for index in start..end {
			let row = if let Some(channel) = timeline.channels.get(index) {
				let keys = match channel.source {
					Source::Sampler(i) => timeline.samplers[i].keys.len(),
					Source::Parameter(_) => 0,
				};
				TrackSummary::Channel { target: channel.target.clone(), keys }
			} else if let Some(slot) = slots.get(index - timeline.channels.len()) {
				visible_slots.insert(&slot.id, view.tracks.len());
				TrackSummary::Slot { slot: slot.id.clone(), exposures: 0 }
			} else if let Some(child) = timeline.children.get(index - timeline.channels.len() - slots.len()) {
				TrackSummary::Child {
					instance: child.instance,
					clip: child.clip,
					start: child.start,
					end: child.end.unwrap_or(clip.duration.get()),
				}
			} else {
				TrackSummary::Markers { count: timeline.markers.len() }
			};
			view.tracks.push(row);
		}
		if !visible_slots.is_empty() {
			for exposure in &timeline.exposures {
				if let Some(&index) = visible_slots.get(&exposure.slot)
					&& let TrackSummary::Slot { exposures, .. } = &mut view.tracks[index]
				{
					*exposures += 1;
				}
			}
		}
		view
	}

	/// Derive neighboring sample times locally, keeping relative frame offsets for overlay tinting.
	pub fn onion_samples(&self) -> impl Iterator<Item = (i16, u64)> {
		self.options.onion_skin.sample_ticks(self.tick, self.timebase)
	}
}
