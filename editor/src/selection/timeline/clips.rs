//! Structural timeline edits run on the transaction's private copy. Final animation
//! validation protects child mappings, skin, socket, motion and curve references.
use super::{Error, SelectionError, apply_remove_exposure, apply_set_exposure};
use crate::messages::animation::contract::authoring::TimelineEdit;
use document_format::animation::{Animation, Clip, Slot, TimelineError};

pub(super) fn apply(operation: &TimelineEdit, animation: &mut Animation) -> Result<(), Error> {
	match operation {
		TimelineEdit::CreateClip {
			definition_id,
			clip_id,
			name,
			duration,
		} => {
			super::name_ok(name)?;
			if animation.clips.contains_key(clip_id) {
				return Err(SelectionError::InvalidParameter("Clip ID already in use".into()).into());
			}
			// The first clip makes the new scene placements playable. Adding another
			// clip never changes a placement's chosen clock.
			if !animation.clips.values().any(|clip| clip.definition_id == *definition_id) {
				for placement in animation.instances.values_mut().filter(|i| i.definition_id == *definition_id && i.parent_definition_id.is_none()) {
					placement.clip_id = Some(*clip_id);
				}
			}
			animation.clips.insert(
				*clip_id,
				Clip {
					definition_id: *definition_id,
					name: name.clone(),
					duration: *duration,
					timeline: Default::default(),
				},
			);
		}
		TimelineEdit::DeleteClip { clip_id } => {
			animation.clips.remove(clip_id).ok_or_else(|| TimelineError::reference("clip", clip_id.0))?;
			for placement in animation.instances.values_mut().filter(|i| i.clip_id == Some(*clip_id)) {
				placement.clip_id = None;
			}
		}
		TimelineEdit::CreateSlot { definition_id, slot, joint } => {
			super::name_ok(slot)?;
			let definition = animation.definitions.get_mut(definition_id).ok_or_else(|| TimelineError::reference("definition", definition_id.0))?;
			definition.rig.slots.push(Slot {
				id: slot.clone(),
				joint: joint.clone(),
				default_attachment: None,
				attachments: Default::default(),
				deformations: Default::default(),
			});
		}
		TimelineEdit::DeleteSlot { definition_id, slot } => {
			let definition = animation.definitions.get_mut(definition_id).ok_or_else(|| TimelineError::reference("definition", definition_id.0))?;
			let slots = &mut definition.rig.slots;
			let index = slots.iter().position(|s| s.id == *slot).ok_or_else(|| TimelineError::reference("slot", slot))?;
			slots.remove(index);
		}
		TimelineEdit::SetExposure { clip_id, exposure } => apply_set_exposure(animation, *clip_id, &exposure.slot, exposure.start, exposure.end, exposure.attachment.clone())?,
		TimelineEdit::RemoveExposure { clip_id, slot, start, end } => apply_remove_exposure(animation, *clip_id, slot, *start, *end)?,
		TimelineEdit::CreateMarker { clip_id, marker } => {
			super::name_ok(&marker.name)?;
			let clip = animation.clips.get_mut(clip_id).ok_or_else(|| TimelineError::reference("clip", clip_id.0))?;
			clip.timeline.markers.push(marker.clone());
		}
		TimelineEdit::DeleteMarker { clip_id, source_index } => {
			let clip = animation.clips.get_mut(clip_id).ok_or_else(|| TimelineError::reference("clip", clip_id.0))?;
			if *source_index >= clip.timeline.markers.len() {
				return Err(TimelineError::reference("marker", source_index).into());
			}
			clip.timeline.markers.remove(*source_index);
		}
	}
	Ok(())
}
