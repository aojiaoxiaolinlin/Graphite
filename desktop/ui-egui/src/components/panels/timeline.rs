mod authoring;
pub(crate) use authoring::{authoring_dialog, new_clip};
use graphite_editor::messages::animation::contract::authoring::{EditTransactionHeader, Exposure, TimelineEdit};
mod curve_editor;
mod menus;
pub(crate) use menus::locate;

use self::curve_editor::{CurveDragSession, draw_curve_channel};
use crate::components::editor::Cx;
use crate::components::layout::scrollbar::{self, Look};
use crate::components::workflow;
use crate::i18n;
use crate::icons::WorkbenchIcon as Icon;
use crate::theme::{controls, tokens, with_alpha};
use crate::{SequenceExportFormat, SequenceExportRequest};
use egui::{Align2, Color32, FontId, Id, Rect, ScrollArea, Sense, Stroke, StrokeKind, Ui, UiBuilder, pos2, vec2};
use graphite_editor::messages::animation::AnimationMessage;
use graphite_editor::messages::animation::panel::{AnimationPanelState, ChildTrackDetail, ClipId, ClipPanelDetail, InstanceId, MarkerEntry, SlotTrackDetail, Target, Timebase};
use graphite_editor::messages::animation::view::{AnimationView, AnimationViewOptions};
use graphite_editor::messages::portfolio::document::utility_types::misc::DocumentId;
use graphite_editor::messages::prelude::DocumentMessage;
use std::collections::{HashMap, HashSet};

const TOOLBAR_HEIGHT: f32 = tokens::BUTTON_SIZE + tokens::SPACE_SM;
const RULER_HEIGHT: f32 = tokens::RULER_HEIGHT;
const ROW_HEIGHT: f32 = tokens::ROW_HEIGHT;
const CHILD_RULER_HEIGHT: f32 = tokens::SUB_RULER_HEIGHT;
const HEADER_WIDTH: f32 = 220.;
const MIN_TIMELINE_WIDTH: f32 = 120.;
const PLAYHEAD_COLOR: Color32 = Color32::from_rgb(255, 88, 84);
const CHILD_PLAYHEAD_COLOR: Color32 = tokens::CHILD_PLAYHEAD;
const EXPOSURE_FILL: Color32 = tokens::EXPOSURE_FILL;
const EXPOSURE_ACTIVE_FILL: Color32 = tokens::EXPOSURE_ACTIVE;
const CHILD_BAR_FILL: Color32 = tokens::CHILD_BAR_FILL;
const MARKER_COLOR: Color32 = tokens::MARKER;

#[derive(Clone)]
struct SequenceDialogState {
	open: bool,
	format: SequenceExportFormat,
	start_frame: u32,
	end_frame: u32,
	step: u32,
	scale: f32,
	transparent_background: bool,
	width: u32,
	height: u32,
}

impl Default for SequenceDialogState {
	fn default() -> Self {
		Self {
			open: false,
			format: SequenceExportFormat::Png,
			start_frame: 0,
			end_frame: 0,
			step: 1,
			scale: 1.0,
			transparent_background: true,
			width: 512,
			height: 512,
		}
	}
}

#[derive(Clone, Default)]
struct TimelineUiState {
	exposure_lock: Option<EditTransactionHeader>,
	expanded_children: HashSet<Vec<InstanceId>>,
	scroll_to_selection: bool,
	selection: Option<TrackSelection>,
	draft_attachment: String,
	draft_start_frame: u32,
	draft_end_frame: u32,
	expanded_curves: HashSet<Id>,
	selected_curve_key: HashMap<Id, usize>,
	selected_curve_segment: HashMap<Id, usize>,
	active_curve_drag: Option<CurveDragSession>,
	sequence_dialog: SequenceDialogState,
}

#[derive(Clone)]
enum TrackSelection {
	Child { path: Vec<InstanceId> },
	Slot { path: Vec<InstanceId>, clip_id: ClipId, name: String },
	Curve { id: Id, clip_id: ClipId, target: Target },
}

fn child_track<'a>(clip: &'a ClipPanelDetail, path: &[InstanceId]) -> Option<&'a ChildTrackDetail> {
	let mut children = &clip.children;
	loop {
		let child = children.iter().find(|child| path.starts_with(&child.path))?;
		if child.path == path {
			return Some(child);
		}
		children = &child.children;
	}
}

impl TrackSelection {
	/// The same clip can occur at several local times. Follow the selected placement,
	/// including the path prefix when editing inside an instance.
	fn slot_at<'a>(&self, clip: &'a ClipPanelDetail, tick: u64, timebase: Timebase) -> Option<(ClipId, u32, Option<u64>, &'a SlotTrackDetail)> {
		let Self::Slot { path, clip_id, name } = self else { return None };
		let mut children = &clip.children;
		let mut slots = &clip.slots;
		let mut duration = clip.duration;
		let mut current = clip.clip_id;
		let mut current_path = &[][..];
		let mut local = Some(tick as f64);
		while current_path != path {
			let child = children.iter().find(|child| path.starts_with(&child.path))?;
			local = local.and_then(|t| child.evaluate_local_time(t, timebase)).map(|time| time.tick);
			current = child.clip_id;
			duration = child.clip_duration;
			slots = &child.slots;
			current_path = &child.path;
			children = &child.children;
		}
		let slot = slots.iter().find(|slot| current == *clip_id && slot.slot == *name)?;
		Some((current, duration, local.map(|t| t as u64), slot))
	}
}

#[derive(Clone, Copy)]
struct TrackLayout {
	header_width: f32,
	lane_min_x: f32,
	lane_width: f32,
	duration: u32,
	ticks_per_frame: u32,
}

impl TrackLayout {
	fn new(panel_rect: Rect, duration: u32, ticks_per_frame: u32) -> Self {
		let header_width = (panel_rect.width() * 0.4).clamp(100., HEADER_WIDTH).min((panel_rect.width() - MIN_TIMELINE_WIDTH).max(80.));
		let lane_min_x = panel_rect.min.x + header_width + tokens::SPACE_MD;
		let lane_width = (panel_rect.max.x - lane_min_x - tokens::SPACE_MD).max(1.);
		Self {
			header_width,
			lane_min_x,
			lane_width,
			duration: duration.max(1),
			ticks_per_frame: ticks_per_frame.max(1),
		}
	}

	fn x_for_tick(&self, tick: u64) -> f32 {
		self.x_for_time(tick as f64)
	}

	fn x_for_time(&self, tick: f64) -> f32 {
		let clamped = (tick / f64::from(self.duration)).clamp(0., 1.) as f32;
		self.lane_min_x + clamped * self.lane_width
	}

	fn time_for_x(&self, x: f32) -> f64 {
		f64::from(((x - self.lane_min_x) / self.lane_width).clamp(0., 1.)) * f64::from(self.duration)
	}

	fn lane(&self, row: Rect) -> Rect {
		Rect::from_min_max(pos2(self.lane_min_x, row.top()), pos2(self.lane_min_x + self.lane_width, row.bottom()))
	}

	fn major_step(&self) -> usize {
		let frames = self.duration as f64 / f64::from(self.ticks_per_frame);
		let digits = (self.duration / self.ticks_per_frame).max(1).ilog10() + 1;
		let spacing = f64::from(digits) * 7. + 18.;
		(frames * spacing / f64::from(self.lane_width)).ceil().max(1.) as usize
	}

	fn grid(&self, ui: &Ui, row: Rect) {
		for frame in (0..=self.duration / self.ticks_per_frame).step_by(self.major_step()) {
			let x = self.x_for_tick(u64::from(frame * self.ticks_per_frame));
			ui.painter().vline(x, row.y_range(), Stroke::new(tokens::BORDER_WIDTH, tokens::GRID_LINE));
		}
	}

	fn tick_for_x(&self, x: f32, snap_to_frame: bool) -> u64 {
		let raw = self.time_for_x(x).round() as u64;
		if snap_to_frame {
			let step = u64::from(self.ticks_per_frame);
			let frame = (raw + step / 2) / step;
			frame.saturating_mul(step).min(u64::from(self.duration))
		} else {
			raw.min(u64::from(self.duration))
		}
	}
}

pub(crate) fn show(ui: &mut Ui, cx: &mut Cx, id: Id) {
	#[cfg(feature = "interaction-bench")]
	let start = std::time::Instant::now();
	let body = ui.max_rect();
	ui.painter().rect_filled(body, 0., tokens::SURFACE_CANVAS);
	let Some(document_id) = cx.stores.portfolio.documents.get(cx.stores.portfolio.active_document_index).map(|doc| doc.id) else {
		controls::empty_state(ui, body, i18n::tr_key(ui.ctx(), "timeline.empty_no_doc"));
		return;
	};

	let view = cx.stores.portfolio.animation_views.get(&document_id).cloned();
	let panel = cx.stores.portfolio.animation_panels.get(&document_id).cloned();
	let (Some(view), Some(panel)) = (view, panel) else {
		controls::empty_state(ui, body, i18n::tr_key(ui.ctx(), "timeline.waiting"));
		return;
	};

	// Wide rulers already display the scope alongside the clip name.
	let body = if body.width() < 550. || panel.active_clip.is_none() {
		super::symbols::scope_badge(ui, &panel, body)
	} else {
		body
	};
	let id = id.with((document_id, panel.active_clip.as_ref().map(|clip| clip.clip_id), panel.editing.as_ref().map(|edit| &edit.instance_path)));
	// Keep track selection and expansion with the clip when the timeline is re-docked
	// or temporarily absent. A drag or modal must never resume after unmounting.
	let pass = ui.ctx().cumulative_pass_nr();
	let (last, mut state) = ui.data_mut(|data| data.remove_temp::<(u64, TimelineUiState)>(id)).unwrap_or_default();
	if last + 1 < pass {
		state.active_curve_drag = None;
		state.sequence_dialog.open = false;
	}
	let ticks_per_frame = view.timebase.ticks_per_frame().max(1);
	let current_tick = view.tick;
	let current_frame = current_tick / u64::from(ticks_per_frame);

	// 1. Top transport & clip toolbar
	let toolbar_rect = Rect::from_min_size(body.min, vec2(body.width(), TOOLBAR_HEIGHT));
	show_toolbar(ui, cx, id.with("toolbar"), toolbar_rect, document_id, &view, &panel, current_tick, current_frame, &mut state);

	let content_rect = Rect::from_min_max(pos2(body.min.x, toolbar_rect.max.y), body.max);
	let Some(clip) = panel.active_clip.as_ref() else {
		state.sequence_dialog.open = false;
		controls::empty_state(ui, content_rect, i18n::tr_key(ui.ctx(), "timeline.empty_no_clip"));
		ui.data_mut(|data| data.insert_temp(id, (pass, state)));
		return;
	};

	if state.sequence_dialog.open {
		crate::components::editor::frame(ui.ctx(), |frame| frame.menu_takes_keys = true);
		show_sequence_export_dialog(ui.ctx(), cx, id.with("seq_export_dialog"), document_id, &view, clip, ticks_per_frame, &mut state.sequence_dialog);
	}

	menus::reveal(ui, &panel, &mut state);
	let lock = panel.authoring_header().filter(|_| !panel.playing);
	if state.exposure_lock != lock {
		state.exposure_lock = lock;
		if let Some(selection @ TrackSelection::Slot { path, .. }) = state.selection.clone().as_ref()
			&& let Some((id, _, local, slot)) = selection.slot_at(clip, current_tick, view.timebase)
		{
			select_slot(&mut state, path, id, slot, (local.unwrap_or_default() / u64::from(ticks_per_frame)) as u32);
		}
	}
	let valid = match &state.selection {
		Some(TrackSelection::Child { path }) => child_track(clip, path).is_some(),
		Some(selection @ TrackSelection::Slot { .. }) => selection.slot_at(clip, current_tick, view.timebase).is_some(),
		Some(TrackSelection::Curve { clip_id, target, .. }) => clip.find_curve(*clip_id, target).is_some(),
		None => false,
	};
	if !valid {
		state.selection = None;
		if let Some(slot) = clip.slots.first() {
			select_slot(&mut state, &[], clip.clip_id, slot, current_frame as u32);
		}
	}

	#[cfg(feature = "interaction-bench")]
	{
		crate::benchmark::record("tick", current_tick);
		if panel.playing
			&& let Some(marker) = clip.markers.first()
		{
			crate::benchmark::record("playing_marker", u64::from(marker.time));
		}
	}

	// 2. Frame/tick ruler with direct click & drag scrubbing
	let ruler_rect = Rect::from_min_size(content_rect.min, vec2(content_rect.width(), RULER_HEIGHT));

	// 3. Scrollable track list (markers, slots, expandable nested child tracks with parent/child local ticks)
	let editor_bar_height = tokens::TOOLBAR_HEIGHT;
	let tracks_rect = Rect::from_min_max(
		pos2(content_rect.min.x, ruler_rect.max.y),
		pos2(content_rect.max.x, (content_rect.max.y - editor_bar_height).max(ruler_rect.max.y)),
	);

	let mut tracks_ui = ui.new_child(UiBuilder::new().id_salt(id.with("tracks")).max_rect(tracks_rect));
	tracks_ui.shrink_clip_rect(tracks_rect);
	let tracks = scrollbar::show_area(
		&mut tracks_ui,
		id.with("scroll"),
		Look::SCROLLABLE,
		[false, true],
		|area: ScrollArea| area.auto_shrink(false),
		|ui| {
			let origin = ui.cursor().min;
			let width = ui.max_rect().width();
			let row_layout = TrackLayout::new(Rect::from_min_size(origin, vec2(width, ROW_HEIGHT)), clip.duration, ticks_per_frame);
			// Register the grid underneath the track widgets so handles and menu targets win hit-testing.
			let grid = ui.interact(row_layout.lane(tracks_rect), id.with("scrub-grid"), Sense::click_and_drag());
			scrub(&grid, cx, &row_layout, current_tick);
			let mut y = origin.y;
			if state.scroll_to_selection && !matches!(state.selection, Some(TrackSelection::Child { .. })) {
				ui.scroll_to_rect(Rect::from_min_size(origin, vec2(width, ROW_HEIGHT)), Some(egui::Align::Min));
				state.scroll_to_selection = false;
			}

			if !clip.markers.is_empty() {
				let row_rect = Rect::from_min_size(pos2(origin.x, y), vec2(width, ROW_HEIGHT));
				draw_markers_row(
					ui,
					cx,
					id.with(("markers", &panel.document_revision)),
					row_rect,
					&row_layout,
					&clip.markers,
					Some(&panel),
					Some(current_tick as f64),
				);
				y += ROW_HEIGHT;
			}

			for slot in &clip.slots {
				let row_rect = Rect::from_min_size(pos2(origin.x, y), vec2(width, ROW_HEIGHT));

				draw_slot_row(
					ui,
					cx,
					id.with(("slot", &slot.slot)),
					row_rect,
					&row_layout,
					slot,
					Some(current_tick as f64),
					&[],
					clip.clip_id,
					0,
					&mut state,
				);
				y += ROW_HEIGHT;
			}

			for child in &clip.children {
				y = draw_child_subtree(ui, cx, id, origin.x, width, y, &row_layout, child, Some(current_tick as f64), &panel, 0, &mut state);
			}

			if !clip.curves.is_empty() {
				let section_rect = Rect::from_min_size(pos2(origin.x, y), vec2(width, tokens::SECTION_HEADER_HEIGHT));
				controls::section_header(ui, section_rect, &format!("{} ({})", i18n::tr_key(ui.ctx(), "timeline.curves_section"), clip.curves.len()));
				y += tokens::SECTION_HEADER_HEIGHT;

				for curve in &clip.curves {
					y = draw_curve_channel(
						ui,
						cx,
						id.with(("curve", &curve.target)),
						origin.x,
						width,
						y,
						&row_layout,
						document_id,
						&panel.document_revision,
						clip.clip_id,
						curve,
						Some(current_tick as f64),
						0,
						&mut state,
					);
				}
			}

			if y < tracks_rect.bottom() {
				let tail = tracks_rect.with_min_y(y.max(tracks_rect.top()));
				row_layout.grid(ui, tail);
				playhead(ui, &row_layout, tail, Some(current_tick as f64), false);
			}
			ui.expand_to_include_rect(Rect::from_min_max(origin, pos2(origin.x + width, y)));
			row_layout
		},
	);
	// Use the actual scroll client width, including when expanded channels add a scrollbar.
	show_ruler(ui, cx, id.with("ruler"), ruler_rect, &tracks.inner, current_tick, clip, &panel);
	let bar_rect = Rect::from_min_max(pos2(content_rect.min.x, tracks_rect.max.y), content_rect.max);
	show_exposure_editor_bar(ui, cx, id.with("exposure_bar"), bar_rect, &panel, clip, current_tick, &mut state);

	ui.data_mut(|data| data.insert_temp(id, (pass, state)));
	#[cfg(feature = "interaction-bench")]
	crate::benchmark::elapsed("timeline", start);
}

fn select_slot(state: &mut TimelineUiState, path: &[InstanceId], clip_id: ClipId, slot: &SlotTrackDetail, current_frame: u32) {
	state.selection = Some(TrackSelection::Slot {
		path: path.to_vec(),
		clip_id,
		name: slot.slot.clone(),
	});
	state.draft_attachment = slot
		.attachments
		.iter()
		.find(|name| Some(name.as_str()) != slot.default_attachment.as_deref())
		.or_else(|| slot.attachments.first())
		.cloned()
		.unwrap_or_default();
	state.draft_start_frame = current_frame;
	state.draft_end_frame = current_frame.saturating_add(1);
}

#[allow(clippy::too_many_arguments)]
fn show_toolbar(
	ui: &mut Ui,
	cx: &mut Cx,
	id: Id,
	rect: Rect,
	document_id: DocumentId,
	view: &AnimationView,
	panel: &AnimationPanelState,
	current_tick: u64,
	current_frame: u64,
	state: &mut TimelineUiState,
) {
	controls::panel_toolbar(ui, id, rect, false, |ui| {
		let locale = i18n::context_locale(ui.ctx());
		let tr = |key| i18n::translate(locale, key);
		ui.spacing_mut().item_spacing.x = tokens::SPACE_XS;
		let step = u64::from(view.timebase.ticks_per_frame().max(1));
		if controls::icon_button(ui, Icon::Start, tr("timeline.restart_tooltip"), false).clicked() {
			cx.commands.push(AnimationMessage::RestartAnimation.into());
		}
		let (icon, label) = if panel.playing { (Icon::Pause, "timeline.pause") } else { (Icon::Play, "timeline.play") };
		for (icon, label, active, key) in [
			(Icon::Previous, "timeline.prev_frame_tooltip", false, workflow::PREVIOUS),
			(icon, label, panel.playing, workflow::PLAY),
			(Icon::Next, "timeline.next_frame_tooltip", false, workflow::NEXT),
		] {
			let button = controls::icon_button(ui, icon, tr(label), active).on_hover_text(key.name());
			if button.clicked() {
				if key == workflow::PLAY {
					super::workbench::authoring::pose::request_play(ui.ctx(), panel, view.tick, cx.commands);
				} else {
					cx.commands.push(workflow::transport(key, panel, view).into());
				}
			}
			if key == workflow::PLAY {
				workflow::context_menu(&button, |ui| {
					for (label, key) in [
						(label, workflow::PLAY),
						("timeline.prev_frame_tooltip", workflow::PREVIOUS),
						("timeline.next_frame_tooltip", workflow::NEXT),
						("workbench.onion", workflow::ONION),
					] {
						if ui.add(egui::Button::new(tr(label)).shortcut_text(key.name())).clicked() {
							if key == workflow::PLAY {
								super::workbench::authoring::pose::request_play(ui.ctx(), panel, view.tick, cx.commands);
							} else {
								cx.commands.push(workflow::transport(key, panel, view).into());
							}
							ui.close();
						}
					}
				});
			}
		}
		let mode_hint = if panel.looping { "timeline.loop_on" } else { "timeline.loop_off" };
		if controls::compact_button(ui, tr("timeline.loop"), panel.looping).on_hover_text(tr(mode_hint)).clicked() {
			cx.commands.push(AnimationMessage::SetLooping { looping: !panel.looping }.into());
		}
		if rect.width() >= 415. {
			super::workbench::authoring::guide::auto_button(ui, panel, rect.width() < 840.);
		}
		ui.separator();
		authoring::menu(ui, panel, current_tick, state);
		let duration = panel.active_clip.as_ref().map_or(current_tick, |clip| u64::from(clip.duration));
		let fps = view.timebase.fps();
		let fps_text = if fps.q == 1 { format!("{} fps", fps.p) } else { format!("{}/{} fps", fps.p, fps.q) };
		let precision = format!("{current_tick} / {duration} tick · {fps_text}");
		controls::readout(ui, &format!("F{current_frame}"), &format!("F{}", duration / step), tokens::FONT_EMPHASIS, tokens::PLAYHEAD).on_hover_text(&precision);
		let required = 218. + if panel.clips.len() > 1 { 120. } else { 0. } + if panel.editing.is_some() { 100. } else { 0. };
		// FPS is also available on the frame tooltip. Keep exports one click away when possible.
		if ui.available_width() > 175. {
			ui.label("/");
			controls::readout(ui, &fps_text, &fps_text, tokens::FONT_MD, tokens::TEXT_SECONDARY).on_hover_text(precision);
		}
		if ui.available_width() > 130.
			&& controls::icon_button(ui, Icon::Onion, tr("workbench.onion"), view.options.onion_skin.enabled)
				.on_hover_text(workflow::ONION.name())
				.clicked()
		{
			cx.commands.push(workflow::transport(workflow::ONION, panel, view).into());
		}
		secondary_controls(ui, required, |ui| {
			if rect.width() < 415. {
				super::workbench::authoring::guide::auto_button(ui, panel, false);
			}
			if let Some(active) = &panel.active_clip
				&& panel.clips.len() > 1
			{
				egui::ComboBox::from_id_salt(id.with("clip_select"))
					.width(112.)
					.truncate()
					.selected_text(&active.name)
					.show_ui(ui, |ui| {
						for entry in &panel.clips {
							let selected = entry.clip_id == active.clip_id;
							if ui.selectable_label(selected, format!("{} [{}]", entry.name, entry.definition_name)).clicked() && !selected {
								let mut options: AnimationViewOptions = view.options.clone();
								options.clip_id = Some(entry.clip_id);
								options.editing = None;
								cx.commands.push(AnimationMessage::SetView { document_id, options }.into());
							}
						}
					});
			}

			if panel.editing.is_some() && controls::compact_button(ui, tr("timeline.exit_symbol"), false).clicked() {
				cx.commands.push(AnimationMessage::ExitSymbolEdit { document_id }.into());
			}
			if ui
				.add_enabled(!panel.clips.is_empty(), egui::Button::new(i18n::tr_key(ui.ctx(), "action.export_g2da")))
				.on_hover_text(i18n::tr_key(ui.ctx(), "timeline.export_g2da_tooltip"))
				.clicked()
			{
				cx.stores.portfolio.export_g2da = Some(document_id);
			}
			if ui
				.add_enabled(panel.active_clip.is_some(), egui::Button::new(i18n::tr_key(ui.ctx(), "timeline.export_sequence")))
				.on_hover_text(i18n::tr_key(ui.ctx(), "timeline.export_sequence_tooltip"))
				.clicked()
			{
				let ticks_per_frame = view.timebase.ticks_per_frame().max(1);
				let max_frame = panel.active_clip.as_ref().map_or(0, |clip| clip.duration.saturating_sub(1) / ticks_per_frame);
				state.sequence_dialog.start_frame = 0;
				state.sequence_dialog.end_frame = max_frame;
				state.sequence_dialog.open = true;
			}
		});
	});
}

fn secondary_controls(ui: &mut Ui, required: f32, controls: impl FnOnce(&mut Ui)) {
	if ui.available_width() >= required {
		controls(ui);
	} else {
		ui.menu_button(i18n::tr_key(ui.ctx(), "timeline.more"), |ui| {
			controls::style_controls(ui);
			controls(ui);
		});
	}
}

#[allow(clippy::too_many_arguments)]
fn show_sequence_export_dialog(
	ctx: &egui::Context,
	cx: &mut Cx,
	id: Id,
	document_id: DocumentId,
	view: &AnimationView,
	clip: &ClipPanelDetail,
	ticks_per_frame: u32,
	dialog: &mut SequenceDialogState,
) {
	let max_frame = clip.duration.saturating_sub(1) / ticks_per_frame.max(1);
	let rate = view.timebase.fps();
	let mut open = dialog.open;
	let title = format!("{} — {}", i18n::tr_key(ctx, "timeline.seq_dialog_title"), clip.name);

	egui::Window::new(title)
		.id(id)
		.open(&mut open)
		.collapsible(false)
		.resizable(false)
		.anchor(Align2::CENTER_CENTER, vec2(0., 0.))
		.show(ctx, |ui| {
			controls::style_controls(ui);
			ui.set_min_width(320.);

			egui::Grid::new(id.with("grid")).num_columns(2).spacing(vec2(tokens::SPACE_MD, tokens::SPACE_SM)).show(ui, |ui| {
				ui.label(i18n::tr_key(ctx, "timeline.seq_format"));
				ui.horizontal(|ui| {
					if controls::compact_button(ui, i18n::tr_key(ctx, "timeline.seq_format_png"), dialog.format == SequenceExportFormat::Png).clicked() {
						dialog.format = SequenceExportFormat::Png;
					}
					if controls::compact_button(ui, i18n::tr_key(ctx, "timeline.seq_format_svg"), dialog.format == SequenceExportFormat::Svg).clicked() {
						dialog.format = SequenceExportFormat::Svg;
					}
				});
				ui.end_row();

				ui.label(i18n::tr_key(ctx, "timeline.seq_frame_range"));
				ui.horizontal(|ui| {
					ui.add(egui::DragValue::new(&mut dialog.start_frame).prefix("F").range(0..=max_frame));
					ui.label("–");
					ui.add(egui::DragValue::new(&mut dialog.end_frame).prefix("F").range(0..=max_frame));
				});
				ui.end_row();

				let step_label = i18n::tr_key(ctx, "export.step");
				ui.label(step_label);
				ui.add(egui::DragValue::new(&mut dialog.step).range(1..=u32::MAX)).accessible_name(step_label);
				ui.end_row();

				ui.label(i18n::tr_key(ctx, "timeline.seq_scale"));
				ui.horizontal(|ui| {
					ui.add(egui::DragValue::new(&mut dialog.scale).speed(0.1).range(0.1..=16.0).suffix("x").fixed_decimals(2));
					for preset in [0.5_f32, 1.0, 2.0] {
						let label = if preset == 0.5 {
							"0.5x"
						} else if preset == 1.0 {
							"1x"
						} else {
							"2x"
						};
						if controls::compact_button(ui, label, (dialog.scale - preset).abs() < 1e-3).clicked() {
							dialog.scale = preset;
						}
					}
				});
				ui.end_row();

				ui.label(i18n::tr_key(ctx, "timeline.seq_dimensions"));
				ui.horizontal(|ui| {
					ui.add(egui::DragValue::new(&mut dialog.width).range(1..=16384));
					ui.label("×");
					ui.add(egui::DragValue::new(&mut dialog.height).range(1..=16384));
					let out_w = (f64::from(dialog.width) * f64::from(dialog.scale)).round().max(1.) as u32;
					let out_h = (f64::from(dialog.height) * f64::from(dialog.scale)).round().max(1.) as u32;
					ui.colored_label(tokens::TEXT_MUTED, format!("→ {out_w}×{out_h} px"));
				});
				ui.end_row();

				ui.label("");
				ui.checkbox(&mut dialog.transparent_background, i18n::tr_key(ctx, "timeline.seq_transparent"));
				ui.end_row();
			});

			let validation_error = if dialog.start_frame > dialog.end_frame {
				Some(i18n::tr_key(ctx, "timeline.seq_invalid_range"))
			} else if dialog.end_frame > max_frame {
				Some(i18n::tr_key(ctx, "timeline.seq_range_exceeds"))
			} else if !dialog.scale.is_finite() || !(0.1..=16.0).contains(&dialog.scale) {
				Some(i18n::tr_key(ctx, "timeline.seq_invalid_scale"))
			} else {
				None
			};

			if let Some(error) = validation_error {
				ui.add_space(tokens::SPACE_XS);
				ui.colored_label(tokens::ERROR, error);
			}

			ui.add_space(tokens::SPACE_SM);
			ui.horizontal(|ui| {
				if ui.button(i18n::tr_key(ctx, "timeline.seq_cancel")).clicked() {
					dialog.open = false;
				}
				if ui
					.add_enabled(
						validation_error.is_none() && !cx.stores.portfolio.exporting(),
						egui::Button::new(i18n::tr_key(ctx, "timeline.seq_choose_folder")),
					)
					.clicked()
				{
					cx.stores.portfolio.export_sequence = Some(SequenceExportRequest {
						batch: Vec::new(),
						document_id,
						clip_name: clip.name.clone(),
						format: dialog.format,
						start_frame: dialog.start_frame,
						end_frame: dialog.end_frame,
						scale: dialog.scale,
						transparent_background: dialog.transparent_background,
						fps: rate.p,
						fps_denominator: rate.q,
						step: dialog.step,
						width: dialog.width,
						height: dialog.height,
					});
					dialog.open = false;
				}
			});
		});

	if !open {
		dialog.open = false;
	}
}

fn fitted_text(ui: &Ui, rect: Rect, text: &str, font: FontId, color: Color32) {
	if rect.width() < tokens::SPACE_LG || !ui.is_rect_visible(rect) {
		return;
	}
	let mut job = egui::text::LayoutJob::simple_singleline(text.into(), font, color);
	job.wrap = egui::text::TextWrapping::truncate_at_width(rect.width());
	let galley = ui.painter().layout_job(job);
	ui.painter().galley(rect.left_center() - vec2(0., galley.size().y * 0.5), galley, color);
}

#[allow(clippy::too_many_arguments)]
fn track_header(ui: &mut Ui, rect: Rect, depth: usize, icon: Icon, label: &str, color: Color32, expanded: Option<bool>, badge: Option<&str>) {
	let center = rect.center().y;
	let mut left = rect.left() + tokens::SPACE_MD + (depth as f32 * tokens::INDENT_STEP).min(rect.width() * 0.25);
	let mut right = rect.right() - tokens::SPACE_SM;
	if let Some(open) = expanded {
		let points = if open {
			vec![pos2(left, center - 2.), pos2(left + 8., center - 2.), pos2(left + 4., center + 3.)]
		} else {
			vec![pos2(left + 1., center - 4.), pos2(left + 6., center), pos2(left + 1., center + 4.)]
		};
		ui.painter().add(egui::Shape::convex_polygon(points, tokens::TEXT_MUTED, Stroke::NONE));
		left += tokens::SPACE_LG;
	}
	icon.paint(ui, pos2(left + tokens::ICON_SIZE * 0.5, center), color);
	left += tokens::ICON_SIZE + tokens::SPACE_XS;
	if let Some(status) = badge {
		let width = ui.painter().layout_no_wrap(status.into(), FontId::proportional(tokens::FONT_XS), color).size().x + 2. * tokens::SPACE_SM;
		if right - left > width + 38. {
			let badge = Rect::from_min_size(pos2(right - width, center - 8.), vec2(width, 16.));
			controls::badge(ui, badge, status, with_alpha(color, 0.12), with_alpha(color, 0.45), color);
			right = badge.left() - tokens::SPACE_XS;
		}
	}
	fitted_text(
		ui,
		Rect::from_min_max(pos2(left, rect.top()), pos2(right, rect.bottom())),
		label,
		FontId::proportional(tokens::FONT_MD),
		tokens::TEXT_PRIMARY,
	);
	ui.painter().vline(rect.right(), rect.y_range(), Stroke::new(tokens::BORDER_WIDTH, tokens::BORDER_STRONG));
}

fn playhead(ui: &Ui, layout: &TrackLayout, row: Rect, tick: Option<f64>, nested: bool) {
	if let Some(tick) = tick {
		let color = if nested { CHILD_PLAYHEAD_COLOR } else { PLAYHEAD_COLOR };
		ui.painter().vline(layout.x_for_time(tick), row.y_range(), Stroke::new(1.5, color));
	}
}

#[allow(clippy::too_many_arguments)]
fn show_ruler(ui: &mut Ui, cx: &mut Cx, id: Id, rect: Rect, layout: &TrackLayout, current_tick: u64, clip: &ClipPanelDetail, panel: &AnimationPanelState) {
	ui.painter().rect_filled(rect, 0., tokens::SURFACE_HEADER);
	ui.painter().hline(rect.x_range(), rect.bottom(), Stroke::new(tokens::BORDER_WIDTH, tokens::BORDER_STRONG));
	let header = Rect::from_min_size(rect.min, vec2(layout.header_width, rect.height()));
	let count = super::symbols::scene_counts(panel).get(&clip.definition_id).copied().unwrap_or_default();
	let shared = format!("{} × {count}", i18n::tr_key(ui.ctx(), "workbench.shared"));
	track_header(ui, header, 0, Icon::Symbol, &clip.name, tokens::SHARED, None, (count > 0).then_some(&shared));
	ui.interact(header, id.with("scope"), Sense::hover()).on_hover_text(format!("{} · {shared}", clip.name));
	let lane_rect = layout.lane(rect);
	#[cfg(feature = "interaction-bench")]
	if *crate::benchmark::ENABLED {
		*crate::benchmark::RULER.lock().unwrap() = Some(lane_rect);
	}
	let response = ui.interact(lane_rect.expand2(vec2(tokens::SPACE_SM, 0.)), id, Sense::click_and_drag());
	scrub(&response, cx, layout, current_tick);
	response.on_hover_cursor(egui::CursorIcon::ResizeHorizontal).on_hover_text(i18n::tr_key(ui.ctx(), "timeline.scrub"));
	draw_frame_ticks(ui, lane_rect, layout, Some(current_tick as f64), false);
	for marker in &clip.markers {
		let x = layout.x_for_tick(u64::from(marker.time));
		if (x - layout.x_for_tick(current_tick)).abs() > 16. {
			let y = rect.bottom();
			ui.painter()
				.add(egui::Shape::convex_polygon(vec![pos2(x, y), pos2(x - 4., y - 6.), pos2(x + 4., y - 6.)], MARKER_COLOR, Stroke::NONE));
		}
	}
}

fn scrub(response: &egui::Response, cx: &mut Cx, layout: &TrackLayout, current_tick: u64) {
	let primary = egui::PointerButton::Primary;
	if response.drag_started_by(primary) {
		cx.commands.push(AnimationMessage::SetScrubbing { scrubbing: true }.into());
	}
	// egui can give the grid a potential drag underneath a click-only widget.
	// Leave that widget's press alone until the gesture becomes a real drag.
	let pressed = (response.is_pointer_button_down_on() || response.clicked())
		&& response.ctx.input(|i| i.pointer.primary_pressed())
		&& response
			.ctx
			.interaction_snapshot(|state| state.hovered.clone())
			.iter()
			.all(|&id| id == response.id || !response.ctx.read_response(id).is_some_and(|other| other.sense.senses_click()));
	let last_tick = response.id.with("scrub-tick");
	if (pressed || response.dragged_by(primary) || response.drag_stopped_by(primary))
		&& let Some(pointer) = response.interact_pointer_pos()
	{
		let snap = !response.ctx.input(|i| i.modifiers.shift);
		let next_tick = layout.tick_for_x(pointer.x, snap);
		// The editor's playhead update may arrive several pointer events later.
		let previous = response.ctx.data_mut(|data| {
			let previous = data.get_temp::<u64>(last_tick);
			data.insert_temp(last_tick, next_tick);
			previous
		});
		if next_tick != previous.unwrap_or(current_tick) {
			#[cfg(feature = "interaction-bench")]
			crate::benchmark::record("scrub", next_tick);
			cx.commands.push(AnimationMessage::SetTick { tick: next_tick }.into());
		}
	}
	if response.clicked() || response.drag_stopped() {
		response.ctx.data_mut(|data| data.remove::<u64>(last_tick));
	}
	if response.drag_stopped() {
		cx.commands.push(AnimationMessage::SetScrubbing { scrubbing: false }.into());
	}
}

fn draw_frame_ticks(ui: &Ui, lane: Rect, layout: &TrackLayout, tick: Option<f64>, nested: bool) {
	let major = layout.major_step();
	let last = layout.duration / layout.ticks_per_frame;
	let color = if nested { CHILD_PLAYHEAD_COLOR } else { PLAYHEAD_COLOR };
	let font = tokens::numerals(tokens::FONT_SM);
	let head = tick.map(|tick| {
		let visible_tick = if nested { tick.min(f64::from(layout.duration).next_down()) } else { tick };
		let frame = (visible_tick / f64::from(layout.ticks_per_frame)) as u64;
		let text = ui.painter().layout_no_wrap(frame.to_string(), font.clone(), tokens::SURFACE_WINDOW);
		let width = (text.size().x + 10.).max(24.).min(lane.width());
		let x = layout.x_for_time(tick);
		let left = (x - width * 0.5).max(lane.left()).min(lane.right() - width);
		let tip = if nested { 0. } else { 6. };
		let rect = Rect::from_min_size(pos2(left, lane.top() + 1.), vec2(width, lane.height() - 2. - tip));
		(rect, text, x)
	});
	// Limit even the minor marks to visible resolution on very long clips.
	let minor = if last as f32 * 5. > lane.width() { major } else { 1 };
	for frame in (0..=last).step_by(minor) {
		let x = layout.x_for_tick(u64::from(frame * layout.ticks_per_frame));
		let labeled = (frame as usize).is_multiple_of(major);
		let height = if labeled { 5. } else { 3. };
		ui.painter().vline(x, lane.bottom() - height..=lane.bottom(), Stroke::new(tokens::BORDER_WIDTH, tokens::GRID_AXIS));
		if labeled {
			let text = ui.painter().layout_no_wrap(frame.to_string(), font.clone(), tokens::TEXT_MUTED);
			let rect = Rect::from_center_size(pos2(x, lane.center().y - 1.), text.size());
			if rect.right() <= lane.right() + tokens::SPACE_SM && rect.left() >= lane.left() - tokens::SPACE_SM && head.as_ref().is_none_or(|(badge, _, _)| !badge.expand(3.).intersects(rect)) {
				ui.painter().galley(rect.min, text, tokens::TEXT_MUTED);
			}
		}
	}
	if let Some((rect, text, x)) = head {
		ui.painter().vline(x, lane.y_range(), Stroke::new(1.5, color));
		ui.painter().rect_filled(rect, tokens::RADIUS_MD, color);
		if !nested {
			let y = rect.bottom() - 1.;
			let base = rect.center().x;
			ui.painter()
				.add(egui::Shape::convex_polygon(vec![pos2(base - 7., y), pos2(base + 7., y), pos2(x, lane.bottom())], color, Stroke::NONE));
		}
		ui.painter().galley(rect.center() - text.size() * 0.5, text, tokens::SURFACE_WINDOW);
	}
}

#[allow(clippy::too_many_arguments)]
fn draw_markers_row(ui: &mut Ui, cx: &mut Cx, id: Id, rect: Rect, layout: &TrackLayout, markers: &[MarkerEntry], panel: Option<&AnimationPanelState>, tick: Option<f64>) {
	controls::list_row_bg(ui, rect, false, false, false, true);
	layout.grid(ui, rect);
	let label = format!("{} ({})", i18n::tr_key(ui.ctx(), "timeline.markers"), markers.len());
	let header = Rect::from_min_size(rect.min, vec2(layout.header_width, rect.height()));
	fitted_text(ui, header.shrink2(vec2(tokens::SPACE_MD, 0.)), &label, FontId::proportional(tokens::FONT_MD), MARKER_COLOR);
	for (index, marker) in markers.iter().enumerate() {
		let x = layout.x_for_tick(u64::from(marker.time));
		let end = markers.get(index + 1).map_or(rect.right(), |next| layout.x_for_tick(u64::from(next.time)) - 5.);
		let badge = Rect::from_min_max(pos2(x - 4., rect.top()), pos2((x + 120.).min(end).max(x + 4.), rect.bottom()));
		let resp = ui.interact(badge, id.with(index), if panel.is_some() { Sense::click() } else { Sense::hover() });
		let color = if resp.hovered() { tokens::TEXT_PRIMARY } else { MARKER_COLOR };
		ui.painter().circle_filled(pos2(x, rect.center().y), 3.5, color);
		fitted_text(ui, Rect::from_min_max(pos2(x + 7., rect.top()), badge.max), &marker.name, FontId::proportional(tokens::FONT_SM), color);
		if resp.clicked() {
			cx.commands.push(AnimationMessage::SetTick { tick: u64::from(marker.time) }.into());
		}
		if let Some(panel) = panel.filter(|p| !p.playing)
			&& let Some(clip) = &panel.active_clip
			&& let Some(source_index) = marker.source_index
		{
			workflow::context_menu(&resp, |ui| {
				if ui.button(i18n::tr_key(ui.ctx(), "timeline.delete_marker")).clicked() {
					authoring::open(ui, panel, TimelineEdit::DeleteMarker { clip_id: clip.clip_id, source_index });
					ui.close();
				}
			});
		}
		resp.on_hover_text(format!("{} · {} tick", marker.name, marker.time));
	}
	playhead(ui, layout, rect, tick, panel.is_none());
}

#[allow(clippy::too_many_arguments)]
fn draw_slot_row(
	ui: &mut Ui,
	cx: &mut Cx,
	id: Id,
	rect: Rect,
	layout: &TrackLayout,
	slot: &SlotTrackDetail,
	tick: Option<f64>,
	path: &[InstanceId],
	clip_id: ClipId,
	depth: usize,
	state: &mut TimelineUiState,
) {
	let header = Rect::from_min_size(rect.min, vec2(layout.header_width, rect.height()));
	let response = ui.interact(header, id.with(("hdr", &state.exposure_lock.as_ref().map(|l| &l.revision))), Sense::click());
	let selected = matches!(&state.selection,Some(TrackSelection::Slot{path:selected, name, ..}) if selected == path && name == &slot.slot);
	controls::list_row_bg(ui, rect, selected, false, response.hovered(), false);
	layout.grid(ui, rect);
	let active = match tick {
		Some(t) => slot.active_attachment(t).unwrap_or(i18n::tr_key(ui.ctx(), "timeline.hidden")),
		None => i18n::tr_key(ui.ctx(), "timeline.inactive"),
	};
	let label = format!("{} · {active}", slot.slot);
	track_header(ui, header, depth, Icon::Onion, &label, tokens::ACCENT_PRIMARY, None, None);
	response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, selected, &label));
	menus::exposure_menu(&response, cx, layout, slot, None, tick, path, clip_id, state);
	if response.on_hover_text(&label).clicked() {
		select_slot(state, path, clip_id, slot, tick.unwrap_or_default() as u32 / layout.ticks_per_frame);
	}
	for (idx, span) in slot.exposures.iter().enumerate() {
		let start = layout.x_for_tick(u64::from(span.start));
		let end = layout.x_for_tick(u64::from(span.end));
		let bar = Rect::from_min_max(pos2(start, rect.top() + 3.), pos2(end, rect.bottom() - 3.));
		let active = tick.is_some_and(|t| t >= f64::from(span.start) && t < f64::from(span.end));
		let resp = ui.interact(
			bar,
			id.with(("exp", idx, span.start, span.end, &span.attachment, state.exposure_lock.as_ref().map(|l| &l.revision))),
			Sense::click(),
		);
		menus::exposure_menu(&resp, cx, layout, slot, Some(span), tick, path, clip_id, state);
		let border = if resp.hovered() {
			tokens::TEXT_PRIMARY
		} else if active {
			tokens::ACCENT_PRIMARY
		} else {
			tokens::GRID_AXIS
		};
		ui.painter().rect_filled(bar, tokens::RADIUS_SM, if active { EXPOSURE_ACTIVE_FILL } else { EXPOSURE_FILL });
		ui.painter().rect_stroke(bar, tokens::RADIUS_SM, Stroke::new(1., border), StrokeKind::Inside);
		let text = span.attachment.as_deref().unwrap_or(i18n::tr_key(ui.ctx(), "timeline.hidden"));
		fitted_text(ui, bar.shrink2(vec2(tokens::SPACE_XS, 0.)), text, FontId::proportional(tokens::FONT_SM), tokens::TEXT_PRIMARY);
		let hint = format!("{text} · [{}..{}) tick", span.start, span.end);
		resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &hint));
		if resp.on_hover_text(&hint).clicked() {
			select_slot(state, path, clip_id, slot, span.start / layout.ticks_per_frame);
			state.draft_end_frame = span.end.div_ceil(layout.ticks_per_frame);
			if let Some(attachment) = &span.attachment {
				state.draft_attachment.clone_from(attachment);
			}
			if path.is_empty() {
				cx.commands.push(AnimationMessage::SetTick { tick: u64::from(span.start) }.into());
			}
		}
	}
	playhead(ui, layout, rect, tick, !path.is_empty());
}

#[allow(clippy::too_many_arguments)]
fn draw_child_subtree(
	ui: &mut Ui,
	cx: &mut Cx,
	id: Id,
	origin_x: f32,
	width: f32,
	mut y: f32,
	parent_layout: &TrackLayout,
	child: &ChildTrackDetail,
	parent_tick: Option<f64>,
	panel: &AnimationPanelState,
	depth: usize,
	state: &mut TimelineUiState,
) -> f32 {
	let id = id.with((&child.path, child.clip_id));
	let expanded = state.expanded_children.contains(&child.path);
	#[cfg(feature = "interaction-bench")]
	let expanded = expanded || *crate::benchmark::ENABLED;
	let local = parent_tick.and_then(|t| child.evaluate_local_time(t, panel.timebase));
	let row = |y, height| Rect::from_min_size(pos2(origin_x, y), vec2(width, height));
	let rect = row(y, ROW_HEIGHT);
	let header = Rect::from_min_size(rect.min, vec2(parent_layout.header_width, ROW_HEIGHT));
	let resp = ui.interact(rect, id.with("toggle"), Sense::click());
	let selected = matches!(&state.selection, Some(TrackSelection::Child { path }) if *path == child.path);
	if selected && state.scroll_to_selection {
		ui.scroll_to_rect(rect, Some(egui::Align::Center));
		state.scroll_to_selection = false;
	}
	controls::list_row_bg(ui, rect, selected, false, resp.hovered(), true);
	parent_layout.grid(ui, rect);
	let instance_override = panel
		.instances
		.iter()
		.find(|instance| instance.instance_id == child.instance_id)
		.is_some_and(super::symbols::has_local_override);
	let (icon, color, key) = if child.override_offset.is_some() || instance_override {
		(Icon::Override, tokens::INSTANCE_OVERRIDE, "workbench.override")
	} else {
		(Icon::Symbol, tokens::SHARED, "workbench.shared")
	};
	let status = i18n::tr_key(ui.ctx(), key);
	let name = super::symbols::instance_name(panel, child.instance_id);
	track_header(ui, header, depth, icon, &name, color, Some(expanded), Some(status));
	let label = format!("{name} · {status}");
	resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, expanded, &label));
	let start = parent_layout.x_for_tick(u64::from(child.start));
	let end = parent_layout.x_for_tick(u64::from(child.end.unwrap_or(parent_layout.duration)));
	let bar = Rect::from_min_max(pos2(start, rect.top() + 3.), pos2(end, rect.bottom() - 3.));
	ui.painter().rect_filled(bar, tokens::RADIUS_SM, CHILD_BAR_FILL);
	ui.painter().rect_stroke(bar, tokens::RADIUS_SM, Stroke::new(1., color), StrokeKind::Inside);
	let time = local.map_or_else(|| i18n::tr_key(ui.ctx(), "timeline.inactive").into(), |lt| format!("F{}", lt.frame));
	let bar_text = format!("{}  /  {time}", child.clip_name);
	let mut caption = bar.shrink2(vec2(tokens::SPACE_SM, 0.));
	if let Some(tick) = parent_tick {
		let needle = parent_layout.x_for_time(tick);
		let text_width = ui.painter().layout_no_wrap(bar_text.clone(), tokens::numerals(tokens::FONT_SM), tokens::TEXT_PRIMARY).size().x;
		if needle >= caption.left() && needle < caption.left() + text_width && needle + tokens::SPACE_SM + text_width <= caption.right() {
			caption.min.x = needle + tokens::SPACE_SM;
		}
	}
	fitted_text(ui, caption, &bar_text, tokens::numerals(tokens::FONT_SM), tokens::TEXT_PRIMARY);
	playhead(ui, parent_layout, rect, parent_tick, depth > 0);
	let hint = format!(
		"{label} #{} · {bar_text} · {} · {} {} tick",
		child.instance_id.0,
		local.map_or_else(|| "–".into(), |lt| format!("{} tick", lt.tick as u64)),
		i18n::tr_key(ui.ctx(), "symbols.offset"),
		child.override_offset.unwrap_or(child.offset)
	);
	workflow::context_menu(&resp, |ui| {
		let label = if expanded { "timeline.collapse" } else { "timeline.expand" };
		if ui.button(i18n::tr_key(ui.ctx(), label)).clicked() {
			if !state.expanded_children.remove(&child.path) {
				state.expanded_children.insert(child.path.clone());
			}
			ui.close();
		}
		if !child.curves.is_empty() && ui.button(i18n::tr_key(ui.ctx(), "timeline.open_curve")).clicked() {
			state.expanded_children.insert(child.path.clone());
			state.expanded_curves.insert(id.with(("curve", &child.curves[0].target)));
			ui.scroll_to_rect(rect, Some(egui::Align::Min));
			ui.close();
		}
	});
	if resp.on_hover_text(hint).clicked() && !state.expanded_children.remove(&child.path) {
		state.expanded_children.insert(child.path.clone());
	}
	y += ROW_HEIGHT;
	if !expanded {
		return y;
	}
	#[cfg(feature = "interaction-bench")]
	crate::benchmark::record("expanded", child.clip_id.0);
	let tick = local.map(|lt| lt.tick);
	let layout = TrackLayout {
		duration: child.clip_duration.max(1),
		..*parent_layout
	};
	let ruler = row(y, CHILD_RULER_HEIGHT);
	ui.painter().rect_filled(ruler, 0., tokens::SURFACE_INPUT);
	let parent = parent_tick.map_or_else(|| "–".into(), |t| format!("F{}", t as u64 / u64::from(layout.ticks_per_frame)));
	let local_label = local.map_or_else(|| i18n::tr_key(ui.ctx(), "timeline.inactive").into(), |lt| format!("F{}", lt.frame));
	let subtitle = format!(
		"{} {parent} / {} {local_label}",
		i18n::tr_key(ui.ctx(), "timeline.parent_label"),
		i18n::tr_key(ui.ctx(), "timeline.local_label")
	);
	let gutter = Rect::from_min_size(ruler.min, vec2(layout.header_width, CHILD_RULER_HEIGHT));
	fitted_text(ui, gutter.shrink2(vec2(tokens::SPACE_MD, 0.)), &subtitle, tokens::numerals(tokens::FONT_XS), CHILD_PLAYHEAD_COLOR);
	draw_frame_ticks(ui, layout.lane(ruler), &layout, tick, true);
	y += CHILD_RULER_HEIGHT;
	if !child.markers.is_empty() {
		draw_markers_row(ui, cx, id.with("markers"), row(y, ROW_HEIGHT), &layout, &child.markers, None, tick);
		y += ROW_HEIGHT;
	}
	for slot in &child.slots {
		draw_slot_row(
			ui,
			cx,
			id.with(("slot", &slot.slot)),
			row(y, ROW_HEIGHT),
			&layout,
			slot,
			tick,
			&child.path,
			child.clip_id,
			depth + 1,
			state,
		);
		y += ROW_HEIGHT;
	}
	for curve in &child.curves {
		y = draw_curve_channel(
			ui,
			cx,
			id.with(("curve", &curve.target)),
			origin_x,
			width,
			y,
			&layout,
			panel.document_id,
			&panel.document_revision,
			child.clip_id,
			curve,
			tick,
			depth + 1,
			state,
		);
	}
	for nested in &child.children {
		y = draw_child_subtree(ui, cx, id, origin_x, width, y, &layout, nested, tick, panel, depth + 1, state);
	}
	y
}

#[allow(clippy::too_many_arguments)]
fn show_exposure_editor_bar(ui: &mut Ui, cx: &mut Cx, id: Id, rect: Rect, panel: &AnimationPanelState, clip: &ClipPanelDetail, root_tick: u64, state: &mut TimelineUiState) {
	let timebase = panel.timebase;
	let ticks_per_frame = timebase.ticks_per_frame();
	controls::panel_toolbar(ui, id, rect, true, |ui| {
		ui.spacing_mut().item_spacing.x = tokens::SPACE_XS;
		let Some((target_clip_id, clip_duration, slot_local_tick, slot)) = state.selection.as_ref().and_then(|s| s.slot_at(clip, root_tick, timebase)) else {
			show_history(ui, cx);
			if let Some(TrackSelection::Child { path }) = &state.selection
				&& let Some(child) = child_track(clip, path)
			{
				ui.separator();
				let name = super::symbols::instance_name(panel, child.instance_id);
				ui.add(egui::Label::new(format!("{name} · {}", child.clip_name)).truncate())
					.on_hover_text(format!("#{}", child.instance_id.0));
			}
			if let Some(TrackSelection::Curve { clip_id, target, .. }) = &state.selection
				&& let Some((_, curve)) = clip.find_curve(*clip_id, target)
			{
				ui.separator();
				let name = curve_editor::display_label(cx, panel.document_id, curve);
				ui.add(egui::Label::new(egui::RichText::new(name).color(tokens::CURVE_STROKE)).truncate()).on_hover_text(&curve.label);
			}
			return;
		};
		let active_span = slot_local_tick.and_then(|local_tick| slot.exposures.iter().find(|span| local_tick >= u64::from(span.start) && local_tick < u64::from(span.end)).cloned());

		if rect.width() >= 650. {
			ui.add_sized(
				[92., 20.],
				egui::Label::new(egui::RichText::new(&slot.slot).size(tokens::FONT_MD).color(tokens::ACCENT_PRIMARY)).truncate(),
			);
		}

		if !slot.attachments.is_empty() {
			egui::ComboBox::from_id_salt(id.with("att_select"))
				.width(100.)
				.truncate()
				.selected_text(&state.draft_attachment)
				.show_ui(ui, |ui| {
					for att in &slot.attachments {
						ui.selectable_value(&mut state.draft_attachment, att.clone(), att);
					}
				});
		}

		if let Some(local_tick) = slot_local_tick.filter(|_| !state.draft_attachment.is_empty()) {
			let local_frame = local_tick / u64::from(ticks_per_frame);
			if ui
				.button(format!("{} F{local_frame}", i18n::tr_key(ui.ctx(), "timeline.redraw")))
				.on_hover_text(i18n::tr_key(ui.ctx(), "timeline.redraw_tooltip"))
				.clicked() && !state.draft_attachment.is_empty()
			{
				cx.commands.push(
					AnimationMessage::RedrawFrame {
						clip_id: target_clip_id,
						slot: slot.slot.clone(),
						tick: local_tick,
						attachment: state.draft_attachment.clone(),
					}
					.into(),
				);
			}
		}

		secondary_controls(ui, 455., |ui| {
			ui.label(i18n::tr_key(ui.ctx(), "timeline.span"));
			let max_frame = clip_duration.div_ceil(ticks_per_frame).max(1);
			state.draft_start_frame = state.draft_start_frame.min(max_frame - 1);
			ui.add(egui::DragValue::new(&mut state.draft_start_frame).range(0..=max_frame.saturating_sub(1)));
			ui.label("–");
			if state.draft_end_frame <= state.draft_start_frame {
				state.draft_end_frame = (state.draft_start_frame + 1).min(max_frame);
			}
			ui.add(egui::DragValue::new(&mut state.draft_end_frame).range((state.draft_start_frame + 1)..=max_frame));

			if ui
				.add_enabled(state.exposure_lock.is_some(), egui::Button::new(i18n::tr_key(ui.ctx(), "timeline.set_exposure")))
				.clicked()
			{
				let start = state.draft_start_frame.saturating_mul(ticks_per_frame);
				let end = state.draft_end_frame.saturating_mul(ticks_per_frame).min(clip_duration);
				if start < end {
					authoring::submit(
						cx.commands,
						state.exposure_lock.clone(),
						TimelineEdit::SetExposure {
							clip_id: target_clip_id,
							exposure: Exposure {
								slot: slot.slot.clone(),
								start,
								end,
								attachment: (!state.draft_attachment.is_empty()).then(|| state.draft_attachment.clone()),
							},
						},
					);
				}
			}

			if let Some(span) = active_span.filter(|_| state.exposure_lock.is_some())
				&& ui
					.button(i18n::tr_key(ui.ctx(), "timeline.clear_span"))
					.on_hover_text(i18n::tr_key(ui.ctx(), "timeline.clear_span_tooltip"))
					.clicked()
			{
				authoring::submit(
					cx.commands,
					state.exposure_lock.clone(),
					TimelineEdit::RemoveExposure {
						clip_id: target_clip_id,
						slot: slot.slot.clone(),
						start: span.start,
						end: span.end,
					},
				);
			}

			show_history(ui, cx);
		});
	});
}

fn show_history(ui: &mut Ui, cx: &mut Cx) {
	if ui
		.button(i18n::tr_key(ui.ctx(), "menu.edit.undo"))
		.on_hover_text(i18n::tr_key(ui.ctx(), "timeline.undo_tooltip"))
		.clicked()
	{
		cx.commands.push(DocumentMessage::Undo.into());
	}

	if ui
		.button(i18n::tr_key(ui.ctx(), "timeline.redo"))
		.on_hover_text(i18n::tr_key(ui.ctx(), "timeline.redo_tooltip"))
		.clicked()
	{
		cx.commands.push(DocumentMessage::Redo.into());
	}
}

#[cfg(test)]
pub(crate) fn swing_panel() -> AnimationPanelState {
	let project: serde_json::Value = serde_json::from_str(include_str!("../../../../../editor/src/messages/portfolio/document/storage_tests/fixtures/swing.graphite")).unwrap();
	let animation = serde_json::from_value(project["animation"].clone()).unwrap();
	AnimationPanelState::new(DocumentId(1), "rev-1".into(), &animation, false, Some(ClipId(101)), None)
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::stores::Stores;
	use crate::theme;
	use egui::Pos2;
	use egui_kittest::Harness;
	use egui_kittest::kittest::Queryable;
	use graphite_editor::messages::animation::contract::{CubicBezierHandles, CurveEditOperation, CurveEditorMessage};
	use graphite_editor::messages::animation::panel::{Interpolation, Property, Target};
	use graphite_editor::messages::animation::view::AnimationViewOptions;
	use graphite_editor::messages::frontend::utility_types::DocumentInfo;
	use graphite_editor::messages::prelude::Message;

	const PANEL: Rect = Rect::from_min_max(pos2(0., 0.), pos2(760., 460.));

	#[derive(Default)]
	struct TimelineHost {
		stores: Stores,
		commands: Vec<Message>,
	}

	fn expected_edit(operation: TimelineEdit) -> Message {
		use graphite_editor::messages::animation::contract::authoring::{AuthoringCommit, AuthoringEdit};
		AnimationMessage::CommitAuthoring {
			commit: Box::new(AuthoringCommit {
				transaction: swing_panel().authoring_header().unwrap(),
				edit: AuthoringEdit::Timeline { operation },
			}),
		}
		.into()
	}

	fn swing_host() -> TimelineHost {
		let doc_id = DocumentId(1);
		let mut host = TimelineHost::default();
		host.stores.portfolio.documents.push(DocumentInfo {
			id: doc_id,
			name: "swing.graphite".into(),
			path: None,
			is_saved: true,
			session: None,
			session_token: None,
		});
		let timebase = Timebase::new(24_000, 24, 1).unwrap();
		host.stores.portfolio.animation_views.insert(
			doc_id,
			Box::new(AnimationView {
				document_id: doc_id,
				timebase,
				tick: 12_000,
				options: AnimationViewOptions {
					clip_id: Some(ClipId(101)),
					..Default::default()
				},
				total_tracks: 5,
				tracks: Vec::new(),
			}),
		);
		host.stores.portfolio.animation_panels.insert(doc_id, Box::new(swing_panel()));
		host
	}

	fn harness<'a>() -> Harness<'a, TimelineHost> {
		Harness::builder()
			.with_size(PANEL.max.to_vec2())
			.with_accessibility_check(false)
			.with_context_setup(|ctx| {
				ctx.set_fonts(theme::font_definitions());
				theme::register(ctx);
			})
			.build_ui_state(
				|ui, host: &mut TimelineHost| {
					let mut cx = Cx {
						stores: &mut host.stores,
						commands: &mut host.commands,
					};
					let rect = ui.ctx().content_rect();
					let mut panel = ui.new_child(UiBuilder::new().max_rect(rect));
					panel.shrink_clip_rect(rect);
					show(&mut panel, &mut cx, Id::unique("timeline"));
					super::super::symbols::override_dialog(ui, &mut cx);
				},
				swing_host(),
			)
	}

	#[test]
	fn authoring_dialog_uses_original_revision_and_preserves_chinese_names() {
		for &locale in i18n::Locale::ALL {
			let mut h = harness();
			let tr = |key| i18n::translate(locale, key);
			i18n::set_context_locale(&h.ctx, locale);
			h.set_size(vec2(400., 540.));
			h.run();
			for action in ["timeline.new_clip", "timeline.new_slot", "timeline.new_marker"] {
				h.state_mut().commands.clear();
				h.get_by_label(tr("timeline.edit")).click();
				h.run();
				h.get_by_label(tr(action)).click();
				h.run();
				let name = if action == "timeline.new_marker" { "sword_pass" } else { "短剑" };
				h.get_by_role(egui::Role::TextInput).click();
				h.run();
				h.get_by_role(egui::Role::TextInput).type_text(name);
				h.run();
				assert!(h.state().commands.is_empty());
				h.get_by_label(tr("timeline.confirm")).click();
				h.run();
				let [Message::Animation(AnimationMessage::CommitAuthoring { commit })] = &h.state().commands[..] else {
					panic!("expected one commit for {action}")
				};
				assert_eq!(commit.transaction, swing_panel().authoring_header().unwrap());
				let graphite_editor::messages::animation::contract::authoring::AuthoringEdit::Timeline { operation } = &commit.edit else {
					panic!()
				};
				match operation {
					TimelineEdit::CreateClip { name, duration, .. } => {
						assert_eq!(name, "短剑");
						assert_eq!(duration.get(), 24000);
					}
					TimelineEdit::CreateSlot { slot, joint, .. } => {
						assert_eq!(slot, "短剑");
						assert_eq!(*joint, None);
					}
					TimelineEdit::CreateMarker { marker, .. } => {
						assert_eq!(marker.name, "sword_pass");
						assert_eq!(marker.time, 12000);
					}
					_ => panic!(),
				}
			}
			h.state_mut().commands.clear();
			h.get_by_label(tr("timeline.edit")).click();
			h.run();
			h.get_by_label(tr("timeline.add_exposure")).click();
			h.run();
			h.get_by_label(tr("timeline.confirm"));
			h.state_mut().stores.portfolio.animation_panels.get_mut(&DocumentId(1)).unwrap().document_revision = "rev-2".into();
			h.run();
			assert!(h.query_by_label(tr("timeline.confirm")).is_none());
			assert!(h.state().commands.is_empty());
		}
	}

	#[test]
	fn sorted_marker_context_deletion_commits_source_index_after_confirmation() {
		let mut h = harness();
		let panel = h.state_mut().stores.portfolio.animation_panels.get_mut(&DocumentId(1)).unwrap();
		panel.active_clip.as_mut().unwrap().markers[0].source_index = Some(3);
		h.run();
		h.get_by_label("sword_pass · 12000 tick").click_secondary();
		h.run();
		h.get_by_label("Delete Marker").click();
		h.run();
		assert!(h.state().commands.is_empty());
		h.get_by_label("Delete").click();
		h.run();
		assert_eq!(
			h.state().commands,
			[expected_edit(TimelineEdit::DeleteMarker {
				clip_id: ClipId(101),
				source_index: 3
			})]
		);
	}

	#[test]
	fn export_requests_the_active_document_only_once() {
		let mut h = harness();
		h.step();
		h.get_by_label("Export G2DA…").click();
		h.step();
		assert_eq!(h.state_mut().stores.portfolio.export_g2da.take(), Some(DocumentId(1)));
		h.step();
		assert!(h.state().stores.portfolio.export_g2da.is_none());
		assert!(h.state().commands.is_empty());
	}

	#[test]
	fn sequence_export_dialog_emits_configured_request_and_supports_cancel() {
		let mut h = harness();
		h.step();

		// Open dialog and cancel -> no request emitted
		h.get_by_label("Export Sequence…").click();
		h.run();
		h.get_by_label("Cancel").click();
		h.run();
		assert!(h.state().stores.portfolio.export_sequence.is_none());

		// Re-open, switch to SVG Sequence, click 2x scale, uncheck transparent background, and confirm
		h.get_by_label("Export Sequence…").click();
		h.run();
		h.get_by_label("SVG Sequence").click();
		h.run();
		h.get_by_label("2x").click();
		h.run();
		h.get_by_label("Transparent background").click();
		h.run();
		h.get_by_label("Choose Folder & Export…").click();
		h.run();

		let request = h.state_mut().stores.portfolio.export_sequence.take().expect("sequence export request");
		assert_eq!(request.document_id, DocumentId(1));
		assert_eq!(request.clip_name, "swing");
		assert_eq!(request.format, SequenceExportFormat::Svg);
		assert_eq!(request.start_frame, 0);
		assert_eq!(request.end_frame, 23);
		assert!((request.scale - 2.0).abs() < 1e-6);
		assert!(!request.transparent_background);
		assert_eq!(request.fps, 24);
		assert_eq!((request.width, request.height), (512, 512));

		// Next frame must not re-emit
		h.step();
		assert!(h.state().stores.portfolio.export_sequence.is_none());
	}

	#[test]
	fn transport_redraw_exposure_clear_and_undo_emit_expected_messages() {
		let mut h = harness();
		h.step();

		h.get_by_label("Play").click();
		h.step();
		assert!(h.state().commands.contains(&AnimationMessage::ToggleLivePreview.into()));

		h.state_mut().commands.clear();
		h.get_by_label("Next Frame").click();
		h.step();
		assert!(h.state().commands.contains(&AnimationMessage::SetTick { tick: 13_000 }.into()));

		h.state_mut().commands.clear();
		h.get_by_label("Redraw F12").click();
		h.step();
		assert!(
			h.state().commands.contains(
				&AnimationMessage::RedrawFrame {
					clip_id: ClipId(101),
					slot: "armArt".into(),
					tick: 12_000,
					attachment: "redrawn".into(),
				}
				.into()
			)
		);

		h.state_mut().commands.clear();
		h.get_by_label("Clear Span").click();
		h.step();
		assert!(h.state().commands.contains(&expected_edit(TimelineEdit::RemoveExposure {
			clip_id: ClipId(101),
			slot: "armArt".into(),
			start: 12000,
			end: 14000
		}),));

		h.state_mut().commands.clear();
		h.get_by_label("Undo").click();
		h.step();
		assert!(h.state().commands.contains(&DocumentMessage::Undo.into()));
	}

	fn click_at(harness: &mut Harness<'_, TimelineHost>, position: Pos2) {
		harness.hover_at(position);
		harness.drag_at(position);
		harness.drop_at(position);
		harness.step();
	}

	#[test]
	fn ruler_scrubbing_and_nested_child_expansion_align_with_swing_frames() {
		let mut h = harness();
		h.step();

		let content_rect = Rect::from_min_max(pos2(0., TOOLBAR_HEIGHT), PANEL.max);
		let layout = TrackLayout::new(content_rect, 24_000, 1_000);
		let ruler_y = TOOLBAR_HEIGHT + RULER_HEIGHT * 0.5;

		for frame in [11u64, 13, 14, 20, 12] {
			let expected_tick = frame * 1_000;
			h.state_mut().commands.clear();
			click_at(&mut h, pos2(layout.x_for_tick(expected_tick), ruler_y));
			assert!(
				h.state().commands.contains(&AnimationMessage::SetTick { tick: expected_tick }.into()),
				"clicking frame {frame} should emit SetTick({expected_tick})"
			);
			// Apply incremental playhead update back to the store
			h.state_mut().stores.portfolio.animation_views.get_mut(&DocumentId(1)).unwrap().tick = expected_tick;
			h.step();
		}

		// Expand hand -> sword -> glow child rows and verify layout stays stable
		let first_child_toggle = pos2(16., TOOLBAR_HEIGHT + RULER_HEIGHT + ROW_HEIGHT * 2. + 12.);
		click_at(&mut h, first_child_toggle);
		let second_child_toggle = pos2(30., TOOLBAR_HEIGHT + RULER_HEIGHT + ROW_HEIGHT * 3. + CHILD_RULER_HEIGHT + 12.);
		click_at(&mut h, second_child_toggle);
	}

	#[test]
	fn knight_demo_plays_in_loop_and_scrubs_across_tracks() {
		let mut h = harness();
		let project: serde_json::Value = serde_json::from_str(include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/../../tools/graphite-animation-export/examples/knight-swing.graphite"
		)))
		.unwrap();
		let animation = serde_json::from_value(project["animation"].clone()).unwrap();
		let doc = DocumentId(1);
		let panel = AnimationPanelState::new(doc, "knight".into(), &animation, false, Some(ClipId(101)), None);
		assert!(panel.looping);
		let layout = TrackLayout::new(PANEL, panel.active_clip.as_ref().unwrap().duration, 1000);
		h.state_mut().stores.portfolio.animation_panels.insert(doc, Box::new(panel));
		h.step();
		h.run();
		h.get_by_label("Play").click();
		h.step();
		assert!(h.state().commands.contains(&AnimationMessage::ToggleLivePreview.into()));
		h.state_mut().commands.clear();
		let rows = TOOLBAR_HEIGHT + RULER_HEIGHT;
		let from = pos2(layout.x_for_tick(5000), rows + 8.);
		let to = pos2(layout.x_for_tick(17000), rows + 4.5 * ROW_HEIGHT);
		h.hover_at(from);
		h.drag_at(from);
		h.step();
		h.hover_at(to);
		h.step();
		h.drop_at(to);
		h.step();
		for tick in [5000, 17000] {
			assert!(h.state().commands.contains(&AnimationMessage::SetTick { tick }.into()), "{:?}", h.state().commands);
		}
		assert!(h.state().commands.contains(&AnimationMessage::SetScrubbing { scrubbing: false }.into()));
	}

	#[test]
	fn loop_switch_and_grid_presses_seek_without_starting_curve_edits() {
		let mut h = harness();
		h.get_by_label("Loop").click();
		h.run();
		assert!(h.state().commands.contains(&AnimationMessage::SetLooping { looping: false }.into()));
		h.get_by_role_and_label(egui::Role::Button, "arm.rotation").click();
		h.run();
		let layout = TrackLayout::new(PANEL, 24_000, 1_000);
		let rows = TOOLBAR_HEIGHT + RULER_HEIGHT;
		let graph = rows + ROW_HEIGHT * 4. + tokens::SECTION_HEADER_HEIGHT + tokens::CURVE_CONTROL_HEIGHT;
		for (start, y) in [(12_000, TOOLBAR_HEIGHT + 4.), (5_000, rows + 8.), (12_000, rows + ROW_HEIGHT * 1.5), (5_000, graph + 15.)] {
			h.state_mut().commands.clear();
			let from = pos2(layout.x_for_tick(start), y);
			let to = pos2(layout.x_for_tick(17_000), graph + 45.);
			h.hover_at(from);
			h.drag_at(from);
			h.step();
			if start != 12_000 {
				assert!(h.state().commands.contains(&AnimationMessage::SetTick { tick: start }.into()), "press {from:?}");
			}
			h.hover_at(to);
			h.step();
			h.drop_at(to);
			h.step();
			let messages = &h.state().commands;
			assert!(messages.contains(&AnimationMessage::SetTick { tick: 17_000 }.into()), "drag {from:?}: {messages:?}");
			assert!(messages.contains(&AnimationMessage::SetScrubbing { scrubbing: false }.into()));
			assert!(!messages.iter().any(|m| matches!(m, Message::Animation(AnimationMessage::CurveEdit { .. }))));
		}
		h.state_mut().commands.clear();
		click_at(&mut h, pos2(layout.x_for_tick(8000), graph + 20.));
		assert_eq!(h.state().commands, [Message::from(AnimationMessage::SetTick { tick: 8000 })]);
		h.state_mut().commands.clear();
		click_at(&mut h, pos2(layout.x_for_tick(13_000), rows + ROW_HEIGHT * 1.5));
		assert_eq!(h.state().commands, [Message::from(AnimationMessage::SetTick { tick: 12_000 })]);
	}

	#[test]
	fn placement_and_curve_labels_use_aliases_or_stable_numbers_even_for_long_ids() {
		let mut host = swing_host();
		let panel = host.stores.portfolio.animation_panels.get_mut(&DocumentId(1)).unwrap();
		let id = InstanceId(8_231_446_277_884_680_133);
		let first = InstanceId(id.0 - 1);
		panel.instances[0].instance_id = id;
		panel.instances[1].instance_id = first;
		assert_eq!(super::super::symbols::instance_name(panel, first), "character 1");
		assert_eq!(super::super::symbols::instance_name(panel, id), "character 2");
		panel.instances[0].alias = "主角".into();
		panel.instances.reverse();
		assert_eq!(super::super::symbols::instance_name(panel, id), "主角");
		let mut curve = panel.active_clip.as_ref().unwrap().curves[0].clone();
		curve.target = Target::Parameter { instance: id, name: "wind".into() };
		curve.label = format!("character#{}.wind", id.0);
		let cx = Cx {
			stores: &mut host.stores,
			commands: &mut host.commands,
		};
		assert_eq!(curve_editor::display_label(&cx, DocumentId(1), &curve), "主角.wind");
	}

	#[test]
	fn ruler_drag_emits_scrubbing_busy_boundaries() {
		let mut h = harness();
		h.step();

		let content_rect = Rect::from_min_max(pos2(0., TOOLBAR_HEIGHT), PANEL.max);
		let layout = TrackLayout::new(content_rect, 24_000, 1_000);
		let ruler_y = TOOLBAR_HEIGHT + RULER_HEIGHT * 0.5;
		let start_pos = pos2(layout.x_for_tick(11_000), ruler_y);
		let end_pos = pos2(layout.x_for_tick(14_000), ruler_y);

		h.state_mut().commands.clear();
		h.hover_at(start_pos);
		h.drag_at(start_pos);
		h.step();
		h.hover_at(end_pos);
		h.step();
		assert!(
			h.state().commands.contains(&AnimationMessage::SetScrubbing { scrubbing: true }.into()),
			"starting a timeline ruler drag must signal SetScrubbing(true)"
		);
		assert!(
			h.state().commands.contains(&AnimationMessage::SetTick { tick: 14_000 }.into()),
			"dragging the ruler must scrub to the target tick"
		);

		h.state_mut().commands.clear();
		h.drop_at(end_pos);
		h.step();
		assert!(
			h.state().commands.contains(&AnimationMessage::SetScrubbing { scrubbing: false }.into()),
			"stopping a timeline ruler drag must signal SetScrubbing(false)"
		);
	}

	#[test]
	fn track_layout_snaps_scrub_positions_to_exact_document_ticks() {
		let layout = TrackLayout::new(Rect::from_min_size(Pos2::ZERO, vec2(444., 24.)), 24_000, 1_000);
		for frame in [11u64, 12, 13, 14, 20] {
			let tick = frame * 1_000;
			assert_eq!(layout.tick_for_x(layout.x_for_tick(tick), true), tick);
		}
	}

	#[test]
	fn bilingual_swing_transport_and_curve_controls_fit_at_each_scale() {
		let mut h = harness();
		for &locale in i18n::Locale::ALL {
			i18n::set_context_locale(&h.ctx, locale);
			let tr = |key| i18n::translate(locale, key);
			for scale in [1., 1.25, 1.5, 2.] {
				h.set_pixels_per_point(scale);
				h.step();
				for width in [320., 480., 760., 1080.] {
					h.set_size(vec2(width, 460.));
					h.run();
					assert_eq!(h.output().pixels_per_point, scale);
					let frame = h.get_by_label("F12").rect();
					let next = h.get_by_label(tr("timeline.next_frame_tooltip")).rect();
					assert!(next.right() < frame.left() && frame.right() < width);
					h.get_by_role_and_label(egui::Role::Button, "arm.rotation").click();
					h.run();
					assert!(h.get_by_label(tr("timeline.curve_cubic_bezier")).rect().right() <= width);
					if width >= 760. {
						assert!(h.get_by_label(tr("timeline.export_sequence")).rect().right() <= width);
						let fps = h.get_by_label("24 fps").rect();
						assert!(fps.left() > frame.right());
						assert!(h.query_by_label("12000 tick").is_none());
					}
					let mut bounds = Vec::new();
					for clipped in &h.output().shapes {
						if let egui::Shape::Text(text) = &clipped.shape {
							let rect = text.visual_bounding_rect();
							let label = text.galley.text();
							assert!(rect.right() <= width + 1., "{label} {rect:?} at {width} x {scale}");
							for (prev, other) in &bounds {
								assert!(!rect.shrink(0.5).intersects(*other), "{label} overlaps {prev} at {width} x {scale}");
							}
							bounds.push((label, rect));
						}
					}
					h.get_by_role_and_label(egui::Role::Button, "arm.rotation").click();
					h.run();
				}
			}
		}
	}

	#[test]
	fn compact_toolbar_keeps_exports_reachable_and_onion_preserves_the_view() {
		let mut h = harness();
		h.get_by_label("Onion skin").click();
		h.run();
		let mut options = h.state().stores.portfolio.animation_views[&DocumentId(1)].options.clone();
		options.onion_skin.enabled = true;
		assert_eq!(h.state().commands, vec![Message::from(AnimationMessage::SetView { document_id: DocumentId(1), options })]);
		h.set_size(vec2(320., 460.));
		h.run();
		let more = h.query_all_by_label("More").find(|node| node.rect().top() < TOOLBAR_HEIGHT).unwrap().rect().center();
		click_at(&mut h, more);
		h.run();
		h.get_by_label("Export Sequence…");
		h.get_by_label("Export G2DA…").click();
		h.run();
		assert_eq!(h.state_mut().stores.portfolio.export_g2da.take(), Some(DocumentId(1)));
	}

	#[test]
	fn exposure_click_selects_its_half_open_range_and_nested_redraw_uses_the_selected_path() {
		let mut h = harness();
		let panel = h.state_mut().stores.portfolio.animation_panels.get_mut(&DocumentId(1)).unwrap();
		let mut glow = panel.instances.iter().find(|entry| entry.instance_id == InstanceId(40)).unwrap().clone();
		glow.instance_id = InstanceId(41);
		panel.instances.push(glow);
		let sword = &mut panel.active_clip.as_mut().unwrap().children[0].children[0];
		let mut repeated = sword.children[0].clone();
		repeated.instance_id = InstanceId(41);
		repeated.path[2] = repeated.instance_id;
		repeated.override_offset = Some(0);
		sword.children.push(repeated);
		h.run();
		h.get_by_label("smear · [12000..14000) tick").click();
		h.run();
		h.get_by_label("Set Exposure").click();
		h.run();
		assert!(h.state().commands.contains(&expected_edit(TimelineEdit::SetExposure {
			clip_id: ClipId(101),
			exposure: Exposure {
				slot: "armArt".into(),
				start: 12000,
				end: 14000,
				attachment: Some("smear".into())
			}
		})));
		for label in ["hand 1 · Shared definition", "sword 1 · Shared definition", "glow 2 · Instance override", "light · lit"] {
			h.get_by_label(label).click();
			h.run();
		}
		h.state_mut().commands.clear();
		h.get_by_label("Redraw F4").click();
		h.run();
		assert_eq!(
			h.state().commands,
			vec![Message::from(AnimationMessage::RedrawFrame {
				clip_id: ClipId(104),
				slot: "light".into(),
				tick: 4000,
				attachment: "lit".into()
			})]
		);
		h.state_mut().stores.portfolio.animation_views.get_mut(&DocumentId(1)).unwrap().tick = 7_000;
		h.run();
		h.get_by_label("light · inactive");
	}

	#[test]
	fn key_drag_snaps_to_the_ruler_and_escape_finishes_the_preview() {
		let mut h = harness();
		h.get_by_role_and_label(egui::Role::Button, "arm.rotation").click();
		h.run();
		let layout = TrackLayout::new(PANEL, 24_000, 1_000);
		let top = TOOLBAR_HEIGHT + RULER_HEIGHT + ROW_HEIGHT * 4. + tokens::SECTION_HEADER_HEIGHT + tokens::CURVE_CONTROL_HEIGHT;
		let graph = Rect::from_min_size(pos2(layout.lane_min_x, top), vec2(layout.lane_width, tokens::CURVE_GRAPH_HEIGHT));
		let transform = curve_editor::CurveGraphTransform::new(graph, layout, (-1.3, 1.3));
		let start = transform.pos_for(0., -1.);
		let target = transform.pos_for(12_300., 0.);
		h.state_mut().commands.clear();
		h.hover_at(start);
		h.drag_at(start);
		h.step();
		h.hover_at(target);
		h.step();
		assert!(
			!h.state()
				.commands
				.iter()
				.any(|m| matches!(m, Message::Animation(AnimationMessage::SetTick { .. } | AnimationMessage::SetScrubbing { .. })))
		);
		assert!(h.state().commands.iter().any(|msg|matches!(msg,Message::Animation(AnimationMessage::CurveEdit{message: CurveEditorMessage::Preview(preview)}) if matches!(preview.operation,CurveEditOperation::MoveKeyframe{key_index:0,tick:12000,..}))));
		h.state_mut().commands.clear();
		h.key_press(egui::Key::Escape);
		h.step();
		h.hover_at(start);
		h.step();
		h.drop_at(start);
		h.step();
		assert_eq!(
			h.state().commands,
			vec![Message::from(AnimationMessage::CurveEdit {
				message: CurveEditorMessage::CancelPreview { document_id: DocumentId(1) }
			})]
		);
	}

	#[test]
	fn curve_editor_mode_switch_bezier_handle_drag_and_zh_cn_i18n() {
		let mut h = harness();
		h.step();

		// Curve row sits below markers (0), slot (1), child (2), and curves section header (22px).
		let curve_row_y = TOOLBAR_HEIGHT + RULER_HEIGHT + ROW_HEIGHT * 3. + tokens::SECTION_HEADER_HEIGHT + ROW_HEIGHT * 0.5;
		click_at(&mut h, pos2(60., curve_row_y));

		// Switch arm.rotation from Linear -> Cubic Bezier via control strip button.
		h.state_mut().commands.clear();
		h.get_by_label("Cubic Bezier").click();
		h.step();
		let switched = h.state().commands.iter().any(|msg| {
			matches!(
				msg,
				Message::Animation(AnimationMessage::CurveEdit {
					message: CurveEditorMessage::Commit(commit),
				}) if commit.clip_id == ClipId(101)
					&& commit.target == Target::Joint { joint: "arm".into(), property: Property::Rotation }
					&& commit.operations == vec![CurveEditOperation::SetInterpolation { interpolation: Interpolation::CubicBezier }]
			)
		});
		assert!(switched, "clicking Cubic Bezier must commit SetInterpolation(CubicBezier)");

		// Reflect the committed CubicBezier state back into the panel store so handles become draggable.
		{
			let panel = h.state_mut().stores.portfolio.animation_panels.get_mut(&DocumentId(1)).unwrap();
			let curve = &mut panel.active_clip.as_mut().unwrap().curves[0];
			curve.interpolation = Interpolation::CubicBezier;
			curve.handles = vec![CubicBezierHandles::LINEAR.to_sampler_pair()];
		}
		h.step();

		// Compute exact screen position of segment 0's out_tangent handle ([1/3, 1/3]) and drag it.
		let content_rect = Rect::from_min_max(pos2(0., TOOLBAR_HEIGHT), PANEL.max);
		let layout = TrackLayout::new(content_rect, 24_000, 1_000);
		let graph_top = TOOLBAR_HEIGHT + RULER_HEIGHT + ROW_HEIGHT * 3. + tokens::SECTION_HEADER_HEIGHT + ROW_HEIGHT + tokens::CURVE_CONTROL_HEIGHT;
		let lane_rect = Rect::from_min_max(pos2(layout.lane_min_x, graph_top), pos2(layout.lane_min_x + layout.lane_width, graph_top + tokens::CURVE_GRAPH_HEIGHT));
		let curve_snapshot = h.state().stores.portfolio.animation_panels[&DocumentId(1)].active_clip.as_ref().unwrap().curves[0].clone();
		let transform = curve_editor::CurveGraphTransform::new(lane_rect, layout, curve_editor::compute_value_range(&curve_snapshot));
		let handle_start = transform.pos_for(8_000., -1. + 2. / 3.);
		let handle_target = transform.pos_for(4_000., 0.8);

		h.state_mut().commands.clear();
		h.hover_at(handle_start);
		h.drag_at(handle_start);
		h.step();
		h.hover_at(handle_target);
		h.step();
		let saw_preview = h.state().commands.iter().any(|msg| {
			matches!(
				msg,
				Message::Animation(AnimationMessage::CurveEdit {
					message: CurveEditorMessage::Preview(preview),
				}) if matches!(preview.operation, CurveEditOperation::SetSegmentHandles { segment_index: 0, .. })
			)
		});
		assert!(saw_preview, "dragging a Bezier handle must emit live CurveEditorMessage::Preview");

		h.state_mut().commands.clear();
		h.drop_at(handle_target);
		h.step();
		let saw_commit = h.state().commands.iter().any(|msg| {
			matches!(
				msg,
				Message::Animation(AnimationMessage::CurveEdit {
					message: CurveEditorMessage::Commit(commit),
				}) if matches!(commit.operations.as_slice(), [CurveEditOperation::SetSegmentHandles { segment_index: 0, handles }] if handles.out_tangent[0] < 0.25 && handles.out_tangent[1] > 0.7)
			)
		});
		assert!(saw_commit, "releasing a Bezier handle drag must emit a single CurveEditorMessage::Commit");
		assert_eq!(h.state().commands.len(), 1);

		// Switch UI locale to zh-CN and verify localized curve & timeline buttons render and respond.
		i18n::set_context_locale(&h.ctx, i18n::Locale::ZhCn);
		h.step();
		h.state_mut().commands.clear();
		h.get_by_label("阶梯").click();
		h.step();
		let switched_hold = h.state().commands.iter().any(|msg| {
			matches!(
				msg,
				Message::Animation(AnimationMessage::CurveEdit {
					message: CurveEditorMessage::Commit(commit),
				}) if commit.operations == vec![CurveEditOperation::SetInterpolation { interpolation: Interpolation::Hold }]
			)
		});
		assert!(switched_hold, "zh-CN '阶梯' button must commit SetInterpolation(Hold)");
		let _ = h.get_by_label("缓动");
		let _ = h.get_by_label("+ 关键帧");
		let _ = h.get_by_label("重做");
	}

	#[test]
	fn artist_workflow_context_split_extend_and_child_expansion_at_each_scale() {
		let mut h = harness();
		h.set_size(vec2(360., 540.));
		for &locale in i18n::Locale::ALL {
			i18n::set_context_locale(&h.ctx, locale);
			let tr = |key| i18n::translate(locale, key);
			for scale in [1., 1.25, 1.5, 2.] {
				h.set_pixels_per_point(scale);
				h.step();
				h.run();
				h.get_by_label("F12");
				for (label, start, end) in [(format!("{} F13", tr("timeline.split")), 13000, 14000), (tr("timeline.extend").into(), 12000, 15000)] {
					h.state_mut().commands.clear();
					h.get_by_label("smear · [12000..14000) tick").click_secondary();
					h.run();
					let button = h.get_by_label(&label);
					assert!(button.rect().right() <= 360.);
					button.click();
					h.run();
					assert_eq!(
						h.state().commands,
						[expected_edit(TimelineEdit::SetExposure {
							clip_id: ClipId(101),
							exposure: Exposure {
								slot: "armArt".into(),
								start,
								end,
								attachment: Some("smear".into())
							}
						})]
					);
				}
				let hand = format!("hand 1 · {}", tr("workbench.shared"));
				for key in ["timeline.expand", "timeline.collapse"] {
					h.get_by_label(&hand).click_secondary();
					h.run();
					h.get_by_label(tr(key)).click();
					h.run();
					assert_eq!(h.query_by_label(&format!("sword 1 · {}", tr("workbench.shared"))).is_some(), key == "timeline.expand");
				}
			}
		}
	}

	#[test]
	fn artist_workflow_slot_and_curve_menus_use_local_target_and_single_commit() {
		let mut h = harness();
		h.run();
		h.get_by_label("armArt · smear").click_secondary();
		h.run();
		let button = h.get_by_label_contains("Redraw F12 ·");
		button.click();
		h.run();
		assert!(matches!(&h.state().commands[..], [Message::Animation(AnimationMessage::RedrawFrame { clip_id: ClipId(101), slot, tick: 12000, .. })] if slot == "armArt"));
		let operation = |h: &Harness<'_, TimelineHost>| {
			let [
				Message::Animation(AnimationMessage::CurveEdit {
					message: CurveEditorMessage::Commit(commit),
				}),
			] = &h.state().commands[..]
			else {
				panic!("{:?}", h.state().commands)
			};
			assert_eq!(commit.clip_id, ClipId(101));
			assert_eq!(commit.operations.len(), 1);
			commit.operations[0].clone()
		};
		for (label, expected) in [
			("Hold", CurveEditOperation::SetInterpolation { interpolation: Interpolation::Hold }),
			(
				"Cubic Bezier",
				CurveEditOperation::SetInterpolation {
					interpolation: Interpolation::CubicBezier,
				},
			),
			("Insert keyframe", CurveEditOperation::InsertKeyframe { tick: 12000, value: 0. }),
		] {
			h.state_mut().commands.clear();
			let rect = h.get_by_role_and_label(egui::Role::Button, "arm.rotation").rect();
			right_click(&mut h, rect.left_center() + vec2(40., 0.));
			h.get_by_label(label).click();
			h.run();
			assert_eq!(operation(&h), expected);
		}
		let rect = h.get_by_role_and_label(egui::Role::Button, "arm.rotation").rect();
		right_click(&mut h, rect.left_center() + vec2(40., 0.));
		h.get_by_label("Show curve").click();
		h.run();
		h.state_mut().commands.clear();
		let layout = TrackLayout::new(PANEL, 24_000, 1_000);
		let graph = Rect::from_min_size(
			pos2(layout.lane_min_x, rect.bottom() + tokens::CURVE_CONTROL_HEIGHT),
			vec2(layout.lane_width, tokens::CURVE_GRAPH_HEIGHT),
		);
		let transform = curve_editor::CurveGraphTransform::new(graph, layout, (-1.3, 1.3));
		right_click(&mut h, transform.pos_for(0., -1.));
		h.get_by_label("Delete keyframe").click();
		h.run();
		assert_eq!(operation(&h), CurveEditOperation::DeleteKeyframe { key_index: 0 });
	}

	fn right_click(h: &mut Harness<'_, TimelineHost>, pos: Pos2) {
		for pressed in [true, false] {
			h.input_mut().events.extend([
				egui::Event::PointerMoved(pos),
				egui::Event::PointerButton {
					pos,
					pressed,
					button: egui::PointerButton::Secondary,
					modifiers: egui::Modifiers::NONE,
				},
			]);
			h.step();
		}
		h.run();
	}

	#[test]
	fn artist_workflow_locate_opens_all_ancestors_for_one_actor() {
		use graphite_editor::messages::animation::panel::DefinitionId;
		use graphite_editor::messages::animation::view::SymbolEditPath;
		let mut h = harness();
		let owner = SymbolEditPath {
			definition_id: DefinitionId(1),
			instance_path: vec![InstanceId(11)],
		};
		let target = SymbolEditPath {
			definition_id: DefinitionId(4),
			instance_path: vec![InstanceId(11), InstanceId(20), InstanceId(30), InstanceId(40)],
		};
		locate(&h.ctx, DocumentId(1), &owner, &target);
		h.run();
		assert!(h.query_by_label("light · lit").is_none());
		h.state_mut().stores.portfolio.animation_panels.get_mut(&DocumentId(1)).unwrap().editing = Some(owner);
		h.step();
		h.run();
		h.get_by_label("light · lit");
		h.get_by_label("glow 1 · glow");
		assert!(h.state().commands.is_empty());
	}
}
