//! A modal owns its starting lock, including the source index of a sorted marker.
//! Nothing is staged while typing, choosing an attachment or cancelling.
use super::*;
use crate::components::editor;
use graphite_editor::messages::animation::contract::authoring::{AuthoringCommit, AuthoringEdit, DefinitionId, EditTransactionHeader, Exposure, Marker, TimelineEdit};
use graphite_editor::messages::prelude::Message;
use std::num::NonZeroU32;

#[derive(Clone)]
struct Draft {
	transaction: EditTransactionHeader,
	operation: TimelineEdit,
}

fn draft_id() -> Id {
	Id::unique("timeline-authoring")
}

pub(super) fn open(ui: &Ui, panel: &AnimationPanelState, operation: TimelineEdit) {
	if let Some(transaction) = panel.authoring_header().filter(|_| !panel.playing) {
		ui.data_mut(|data| data.insert_temp(draft_id(), Some(Draft { transaction, operation })));
	}
}

pub(crate) fn new_clip(ui: &Ui, panel: &AnimationPanelState, definition_id: DefinitionId) {
	let used: HashSet<_> = panel.clips.iter().map(|c| c.clip_id).collect();
	let clip_id = (1..).map(ClipId).find(|id| !used.contains(id)).unwrap();
	open(
		ui,
		panel,
		TimelineEdit::CreateClip {
			definition_id,
			clip_id,
			name: String::new(),
			duration: NonZeroU32::new(panel.timebase.ticks_per_second()).unwrap(),
		},
	);
}

pub(super) fn submit(commands: &mut Vec<Message>, lock: Option<EditTransactionHeader>, operation: TimelineEdit) {
	if let Some(transaction) = lock {
		let commit = AuthoringCommit {
			transaction,
			edit: AuthoringEdit::Timeline { operation },
		};
		commands.push(AnimationMessage::CommitAuthoring { commit: Box::new(commit) }.into());
	}
}

pub(super) fn exposure(slot: &SlotTrackDetail, clip_id: ClipId, duration: u32, tick: u64, step: u32) -> TimelineEdit {
	let start = tick.min(u64::from(duration - 1)) as u32;
	let attachment = slot.default_attachment.clone().or_else(|| slot.attachments.first().cloned());
	TimelineEdit::SetExposure {
		clip_id,
		exposure: Exposure {
			slot: slot.slot.clone(),
			attachment,
			start,
			end: start.saturating_add(step).min(duration),
		},
	}
}

pub(super) fn menu(ui: &mut Ui, panel: &AnimationPanelState, tick: u64, state: &TimelineUiState) {
	let locale = i18n::context_locale(ui.ctx());
	let tr = |key| i18n::translate(locale, key);
	let clip = panel.active_clip.as_ref();
	let owner = panel.authoring_rig().map(|(id, _)| id).or_else(|| panel.definitions.first().map(|def| def.definition_id));
	let Some(definition_id) = owner else { return };
	ui.add_enabled_ui(panel.authoring_header().is_some() && !panel.playing, |ui| {
		ui.push_id((&panel.document_revision, definition_id), |ui| {
			ui.menu_button(tr("timeline.edit"), |ui| {
				controls::style_controls(ui);
				if ui.button(tr("timeline.new_clip")).clicked() {
					new_clip(ui, panel, definition_id);
					ui.close();
				}
				if ui.button(tr("timeline.new_slot")).clicked() {
					open(
						ui,
						panel,
						TimelineEdit::CreateSlot {
							definition_id,
							slot: String::new(),
							joint: None,
						},
					);
					ui.close();
				}
				if let Some(clip) = clip {
					let clip_id = clip.clip_id;
					let selected = match &state.selection {
						Some(TrackSelection::Slot { name, path, .. }) if path.is_empty() => clip.slots.iter().find(|s| s.slot == *name),
						_ => None,
					};
					if ui.add_enabled(!clip.slots.is_empty(), egui::Button::new(tr("timeline.add_exposure"))).clicked()
						&& let Some(slot) = selected.or_else(|| clip.slots.first())
					{
						open(ui, panel, exposure(slot, clip_id, clip.duration, tick, panel.timebase.ticks_per_frame()));
						ui.close();
					}
					if ui.button(tr("timeline.new_marker")).clicked() {
						open(
							ui,
							panel,
							TimelineEdit::CreateMarker {
								clip_id,
								marker: Marker {
									time: tick.min(u64::from(clip.duration)) as u32,
									name: String::new(),
								},
							},
						);
						ui.close();
					}
					ui.separator();
					if !clip.markers.is_empty() {
						ui.menu_button(tr("timeline.delete_marker"), |ui| {
							ScrollArea::vertical().max_height(220.).show(ui, |ui| {
								for marker in &clip.markers {
									let label = format!("{} · {} tick", marker.name, marker.time);
									if ui.add_enabled(marker.source_index.is_some(), egui::Button::new(label)).clicked()
										&& let Some(source_index) = marker.source_index
									{
										open(ui, panel, TimelineEdit::DeleteMarker { clip_id, source_index });
										ui.close();
									}
								}
							});
						});
					}
					if ui.button(tr("timeline.delete_clip")).clicked() {
						open(ui, panel, TimelineEdit::DeleteClip { clip_id });
						ui.close();
					}
				}
				if let Some((definition_id, rig)) = panel.authoring_rig().filter(|(_, r)| !r.slots.is_empty()) {
					ui.menu_button(tr("timeline.delete_slot"), |ui| {
						ScrollArea::vertical().max_height(220.).show(ui, |ui| {
							for slot in &rig.slots {
								if ui.button(&slot.slot).clicked() {
									open(
										ui,
										panel,
										TimelineEdit::DeleteSlot {
											definition_id,
											slot: slot.slot.clone(),
										},
									);
									ui.close();
								}
							}
						});
					});
				}
			});
		});
	});
}

fn name_field(ui: &mut Ui, name: &mut String) -> bool {
	let label = ui.label(i18n::tr_key(ui.ctx(), "timeline.name"));
	ui.text_edit_singleline(name).labelled_by(label.id);
	!name.trim().is_empty() && name.trim() == name && !name.chars().any(char::is_control)
}

fn fields(ui: &mut Ui, panel: &AnimationPanelState, operation: &mut TimelineEdit) -> bool {
	let locale = i18n::context_locale(ui.ctx());
	let tr = |key| i18n::translate(locale, key);
	match operation {
		TimelineEdit::CreateClip { definition_id, name, duration, .. } => {
			if panel.editing.is_none() && panel.definitions.len() > 1 {
				egui::ComboBox::from_id_salt("definition")
					.selected_text(panel.definitions.iter().find(|d| d.definition_id == *definition_id).map_or("", |d| &d.name))
					.show_ui(ui, |ui| {
						for def in &panel.definitions {
							ui.selectable_value(definition_id, def.definition_id, &def.name);
						}
					});
			}
			let valid = name_field(ui, name);
			let mut ticks = duration.get();
			let label = ui.label(tr("timeline.duration"));
			ui.add(egui::DragValue::new(&mut ticks).range(1..=u32::MAX)).labelled_by(label.id);
			*duration = NonZeroU32::new(ticks).unwrap_or(NonZeroU32::MIN);
			valid
		}
		TimelineEdit::CreateSlot { definition_id, slot, joint } => {
			let valid = name_field(ui, slot);
			if let Some((_, rig)) = panel.authoring_rig().filter(|(id, _)| id == definition_id) {
				egui::ComboBox::from_label(tr("timeline.joint")).selected_text(joint.as_deref().unwrap_or("—")).show_ui(ui, |ui| {
					ui.selectable_value(joint, None, "—");
					for bone in rig.joints.iter().filter(|j| !rig.sockets.contains(&j.id)) {
						ui.selectable_value(joint, Some(bone.id.clone()), &bone.id);
					}
				});
				valid && !rig.slots.iter().any(|s| s.slot == *slot)
			} else {
				valid
			}
		}
		TimelineEdit::CreateMarker { clip_id, marker } => {
			let Some(clip) = panel.active_clip.as_ref().filter(|c| c.clip_id == *clip_id) else { return false };
			let valid = name_field(ui, &mut marker.name);
			let label = ui.label(tr("timeline.tick"));
			ui.add(egui::DragValue::new(&mut marker.time).range(0..=clip.duration)).labelled_by(label.id);
			valid
		}
		TimelineEdit::SetExposure { clip_id, exposure } => {
			let Some(clip) = panel.active_clip.as_ref().filter(|c| c.clip_id == *clip_id) else { return false };
			egui::ComboBox::from_label(tr("skin.slot")).selected_text(&exposure.slot).show_ui(ui, |ui| {
				for slot in &clip.slots {
					if ui.selectable_value(&mut exposure.slot, slot.slot.clone(), &slot.slot).changed() {
						exposure.attachment = slot.default_attachment.clone().or_else(|| slot.attachments.first().cloned());
					}
				}
			});
			let Some(slot) = clip.slots.iter().find(|s| s.slot == exposure.slot) else { return false };
			egui::ComboBox::from_label(tr("skin.attachment"))
				.selected_text(exposure.attachment.as_deref().unwrap_or(tr("timeline.hidden")))
				.show_ui(ui, |ui| {
					ui.selectable_value(&mut exposure.attachment, None, tr("timeline.hidden"));
					for name in &slot.attachments {
						ui.selectable_value(&mut exposure.attachment, Some(name.clone()), name);
					}
				});
			if slot.attachments.is_empty() {
				ui.label(tr("timeline.slot_hint"));
			}
			ui.label(tr("timeline.range"));
			ui.horizontal(|ui| {
				ui.add(egui::DragValue::new(&mut exposure.start).range(0..=clip.duration - 1));
				exposure.end = exposure.end.max(exposure.start + 1);
				ui.add(egui::DragValue::new(&mut exposure.end).range(exposure.start + 1..=clip.duration));
			});
			true
		}
		TimelineEdit::DeleteSlot { slot, .. } => {
			ui.label(slot.as_str());
			ui.label(tr("timeline.remove_slot_hint"));
			true
		}
		TimelineEdit::DeleteClip { clip_id } => {
			let Some(clip) = panel.active_clip.as_ref().filter(|c| c.clip_id == *clip_id) else { return false };
			ui.label(&clip.name);
			ui.label(tr("timeline.remove_clip_hint"));
			true
		}
		TimelineEdit::DeleteMarker { clip_id, source_index } => {
			let Some(marker) = panel
				.active_clip
				.as_ref()
				.filter(|c| c.clip_id == *clip_id)
				.and_then(|c| c.markers.iter().find(|m| m.source_index == Some(*source_index)))
			else {
				return false;
			};
			ui.label(format!("{} · {} tick", marker.name, marker.time));
			true
		}
		TimelineEdit::RemoveExposure { .. } => unreachable!("Direct span action"),
	}
}

pub(crate) fn authoring_dialog(ui: &mut Ui, panel: &AnimationPanelState, commands: &mut Vec<Message>) {
	let id = draft_id();
	let Some(mut draft) = ui.data_mut(|data| data.remove_temp::<Option<Draft>>(id)).flatten() else {
		return;
	};
	if panel.playing || panel.authoring_header().as_ref() != Some(&draft.transaction) {
		return;
	}
	let (title, remove) = match draft.operation {
		TimelineEdit::CreateClip { .. } => ("timeline.new_clip", false),
		TimelineEdit::CreateSlot { .. } => ("timeline.new_slot", false),
		TimelineEdit::SetExposure { .. } => ("timeline.add_exposure", false),
		TimelineEdit::CreateMarker { .. } => ("timeline.new_marker", false),
		TimelineEdit::DeleteMarker { .. } => ("timeline.delete_marker", true),
		TimelineEdit::DeleteClip { .. } => ("timeline.delete_clip", true),
		TimelineEdit::DeleteSlot { .. } => ("timeline.delete_slot", true),
		TimelineEdit::RemoveExposure { .. } => unreachable!("Direct span action"),
	};
	let modal = egui::Modal::new(id).show(ui.ctx(), |ui| {
		controls::style_controls(ui);
		ui.set_max_width(270.);
		ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
		ui.strong(i18n::tr_key(ui.ctx(), title));
		let valid = fields(ui, panel, &mut draft.operation);
		let owner = match &draft.operation {
			TimelineEdit::CreateSlot { definition_id, .. } | TimelineEdit::DeleteSlot { definition_id, .. } | TimelineEdit::CreateClip { definition_id, .. } => Some(*definition_id),
			_ => panel.active_clip.as_ref().map(|c| c.definition_id),
		};
		if let Some(def) = panel.definitions.iter().find(|d| Some(d.definition_id) == owner) {
			let count = super::super::symbols::scene_counts(panel).get(&def.definition_id).copied().unwrap_or_default();
			ui.colored_label(
				tokens::SHARED,
				format!("{} · {}", def.name, i18n::tr_key(ui.ctx(), "symbols.edit_shared").replace("{count}", &count.to_string())),
			);
		}
		ui.horizontal(|ui| {
			let apply = i18n::tr_key(ui.ctx(), if remove { "timeline.remove" } else { "timeline.confirm" });
			if ui.add_enabled(valid, egui::Button::new(apply)).clicked() {
				submit(commands, Some(draft.transaction.clone()), draft.operation.clone());
				ui.close();
			}
			if ui.button(i18n::tr_key(ui.ctx(), "timeline.seq_cancel")).clicked() {
				ui.close();
			}
		});
	});
	editor::frame(ui.ctx(), |frame| {
		frame.floating_menus.push(modal.backdrop_response.rect);
		frame.menu_takes_keys = true;
		frame.text_field_focused |= ui.ctx().text_edit_focused();
	});
	if !modal.should_close() {
		ui.data_mut(|data| data.insert_temp(id, Some(draft)));
	}
}
