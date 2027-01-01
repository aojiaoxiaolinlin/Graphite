use super::*;
use egui::Response;
use graphite_editor::messages::animation::panel::ExposureSpan;
use graphite_editor::messages::animation::view::SymbolEditPath;

/// The menu stays anchored to the opening click, even as the cursor moves
/// across other tracks. Headers use the local playhead at opening instead.
pub(super) fn menu_tick(response: &Response, layout: &TrackLayout, playhead: Option<f64>) -> Option<u32> {
	let id = response.id.with("menu-tick");
	if response.secondary_clicked() {
		let tick = match response.interact_pointer_pos() {
			Some(pos) if pos.x >= layout.lane_min_x => Some(layout.tick_for_x(pos.x, true) as u32),
			_ => playhead.map(|tick| tick.round() as u32),
		};
		response.ctx.data_mut(|data| data.insert_temp(id, tick));
	}
	response.ctx.data(|data| data.get_temp::<Option<u32>>(id)).flatten()
}

#[allow(clippy::too_many_arguments)]
pub(super) fn exposure_menu(
	response: &Response,
	cx: &mut Cx,
	layout: &TrackLayout,
	slot: &SlotTrackDetail,
	span: Option<&ExposureSpan>,
	playhead: Option<f64>,
	path: &[InstanceId],
	clip_id: ClipId,
	state: &mut TimelineUiState,
) {
	if state.exposure_lock.is_none() || (!response.secondary_clicked() && !response.context_menu_opened()) {
		return;
	}
	let tick = menu_tick(response, layout, playhead).map(|tick| span.map_or(tick, |span| tick.clamp(span.start, span.end.saturating_sub(1))));
	if response.secondary_clicked() && !matches!(&state.selection, Some(TrackSelection::Slot { path: p, name, .. }) if p == path && name == &slot.slot) {
		select_slot(state, path, clip_id, slot, tick.unwrap_or_default() / layout.ticks_per_frame);
	}
	workflow::context_menu(response, |ui| {
		let locale = i18n::context_locale(ui.ctx());
		let tr = |key| i18n::translate(locale, key);
		let Some(tick) = tick.filter(|&tick| tick < layout.duration) else {
			ui.label(tr("timeline.inactive"));
			return;
		};
		let step = layout.ticks_per_frame;
		if path.is_empty()
			&& span.is_none()
			&& let Some(panel) = cx
				.stores
				.portfolio
				.documents
				.get(cx.stores.portfolio.active_document_index)
				.and_then(|d| cx.stores.portfolio.animation_panels.get(&d.id))
			&& let Some(clip) = panel.active_clip.as_ref().filter(|c| c.clip_id == clip_id)
		{
			if ui.button(tr("timeline.add_exposure")).clicked() {
				authoring::open(ui, panel, authoring::exposure(slot, clip_id, layout.duration, u64::from(tick), step));
				ui.close();
			}
			if ui.button(tr("timeline.delete_slot")).clicked() {
				authoring::open(
					ui,
					panel,
					TimelineEdit::DeleteSlot {
						definition_id: clip.definition_id,
						slot: slot.slot.clone(),
					},
				);
				ui.close();
			}
			ui.separator();
		}
		let frame = tick / step;
		let redraw = format!("{} F{frame} · {}", tr("timeline.redraw"), state.draft_attachment);
		if ui.add_enabled(!state.draft_attachment.is_empty(), egui::Button::new(redraw)).clicked() {
			cx.commands.push(
				AnimationMessage::RedrawFrame {
					clip_id,
					slot: slot.slot.clone(),
					tick: u64::from(tick),
					attachment: state.draft_attachment.clone(),
				}
				.into(),
			);
			ui.close();
		}
		let Some(span) = span.or_else(|| slot.exposures.iter().find(|s| (s.start..s.end).contains(&tick))) else {
			return;
		};
		let split = frame * step;
		let end = span.end.saturating_add(step).min(layout.duration);
		// Extending a block must not silently overwrite its neighbor.
		let can_extend = end > span.end && !slot.exposures.iter().any(|s| (span.end..end).contains(&s.start));
		let range = if ui
			.add_enabled(split > span.start && split < span.end, egui::Button::new(format!("{} F{frame}", tr("timeline.split"))))
			.clicked()
		{
			Some((split, span.end))
		} else if ui.add_enabled(can_extend, egui::Button::new(tr("timeline.extend"))).clicked() {
			Some((span.start, end))
		} else {
			None
		};
		if let Some((start, end)) = range {
			authoring::submit(
				cx.commands,
				state.exposure_lock.clone(),
				TimelineEdit::SetExposure {
					clip_id,
					exposure: Exposure {
						slot: slot.slot.clone(),
						start,
						end,
						attachment: span.attachment.clone(),
					},
				},
			);
			ui.close();
		}
		if ui.button(tr("timeline.clear_span")).clicked() {
			authoring::submit(
				cx.commands,
				state.exposure_lock.clone(),
				TimelineEdit::RemoveExposure {
					clip_id,
					slot: slot.slot.clone(),
					start: span.start,
					end: span.end,
				},
			);
			ui.close();
		}
	});
}

pub(crate) fn locate(ctx: &egui::Context, document: DocumentId, owner: &SymbolEditPath, target: &SymbolEditPath) {
	let id = Id::unique("locate-track").with(document);
	ctx.data_mut(|data| data.insert_temp(id, (owner.clone(), target.instance_path.iter().skip(1).copied().collect::<Vec<_>>())));
}

pub(super) fn reveal(ui: &Ui, panel: &AnimationPanelState, state: &mut TimelineUiState) {
	let id = Id::unique("locate-track").with(panel.document_id);
	let Some((owner, path)) = ui.data(|data| data.get_temp::<(SymbolEditPath, Vec<InstanceId>)>(id)) else {
		return;
	};
	if panel.editing.as_ref() != Some(&owner) {
		return;
	}
	ui.data_mut(|data| data.remove::<(SymbolEditPath, Vec<InstanceId>)>(id));
	for length in 1..=path.len() {
		state.expanded_children.insert(path[..length].to_vec());
	}
	state.selection = (!path.is_empty()).then_some(TrackSelection::Child { path });
	state.scroll_to_selection = true;
}
