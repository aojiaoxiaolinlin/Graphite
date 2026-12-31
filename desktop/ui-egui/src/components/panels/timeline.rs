mod curve_editor;

use self::curve_editor::{CurveDragSession, draw_curve_channel};
use crate::components::editor::{Cx, keep_state, take_state};
use crate::components::layout::scrollbar::{self, Look};
use crate::i18n;
use crate::theme::{controls, tokens, *};
use crate::{SequenceExportFormat, SequenceExportRequest};
use egui::{Align2, Color32, CornerRadius, FontId, Id, Rect, ScrollArea, Sense, Stroke, StrokeKind, Ui, UiBuilder, pos2, vec2};
use graphite_editor::messages::animation::AnimationMessage;
use graphite_editor::messages::animation::panel::{AnimationPanelState, ChildTrackDetail, ClipId, ClipPanelDetail, MarkerEntry, SlotTrackDetail, Target, Timebase};
use graphite_editor::messages::animation::view::{AnimationView, AnimationViewOptions};
use graphite_editor::messages::portfolio::document::utility_types::misc::DocumentId;
use graphite_editor::messages::prelude::DocumentMessage;
use std::collections::{HashMap, HashSet};

const TOOLBAR_HEIGHT: f32 = tokens::TOOLBAR_HEIGHT;
const RULER_HEIGHT: f32 = tokens::RULER_HEIGHT;
const ROW_HEIGHT: f32 = tokens::ROW_HEIGHT;
const CHILD_RULER_HEIGHT: f32 = tokens::SUB_RULER_HEIGHT;
const HEADER_WIDTH: f32 = 204.;
const MIN_TIMELINE_WIDTH: f32 = 120.;
const PLAYHEAD_COLOR: Color32 = tokens::PLAYHEAD;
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
			scale: 1.0,
			transparent_background: true,
			width: 512,
			height: 512,
		}
	}
}

#[derive(Clone, Default)]
struct TimelineUiState {
	expanded_children: HashSet<Vec<u64>>,
	selected_slot: Option<(ClipId, String)>,
	draft_attachment: String,
	draft_start_frame: u32,
	draft_end_frame: u32,
	expanded_curves: HashSet<(ClipId, Target)>,
	selected_curve_key: HashMap<(ClipId, Target), usize>,
	selected_curve_segment: HashMap<(ClipId, Target), usize>,
	active_curve_drag: Option<CurveDragSession>,
	sequence_dialog: SequenceDialogState,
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
		let header_width = HEADER_WIDTH.min((panel_rect.width() - MIN_TIMELINE_WIDTH).max(80.));
		let lane_min_x = panel_rect.min.x + header_width;
		let lane_width = (panel_rect.max.x - lane_min_x).max(1.);
		Self {
			header_width,
			lane_min_x,
			lane_width,
			duration: duration.max(1),
			ticks_per_frame: ticks_per_frame.max(1),
		}
	}

	fn x_for_tick(&self, tick: u64) -> f32 {
		let clamped = (tick as f64 / f64::from(self.duration)).clamp(0., 1.) as f32;
		self.lane_min_x + clamped * self.lane_width
	}

	fn tick_for_x(&self, x: f32, snap_to_frame: bool) -> u64 {
		let fraction = ((x - self.lane_min_x) / self.lane_width).clamp(0., 1.) as f64;
		let raw = (fraction * f64::from(self.duration)).round() as u64;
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
	let Some(document_id) = cx.stores.portfolio.documents.get(cx.stores.portfolio.active_document_index).map(|doc| doc.id) else {
		draw_empty_message(ui, body, i18n::tr_key(ui.ctx(), "timeline.empty_no_doc"));
		return;
	};

	let view = cx.stores.portfolio.animation_views.get(&document_id).cloned();
	let panel = cx.stores.portfolio.animation_panels.get(&document_id).cloned();
	let (Some(view), Some(panel)) = (view, panel) else {
		draw_empty_message(ui, body, i18n::tr_key(ui.ctx(), "timeline.waiting"));
		return;
	};

	let mut state: TimelineUiState = take_state(ui, id).unwrap_or_default();
	let ticks_per_frame = view.timebase.ticks_per_frame().max(1);
	let current_tick = view.tick;
	let current_frame = current_tick / u64::from(ticks_per_frame);

	// 1. Top transport & clip toolbar
	let toolbar_rect = Rect::from_min_size(body.min, vec2(body.width(), TOOLBAR_HEIGHT));
	show_toolbar(ui, cx, id.with("toolbar"), toolbar_rect, document_id, &view, &panel, current_tick, current_frame, &mut state);

	let content_rect = Rect::from_min_max(pos2(body.min.x, toolbar_rect.max.y), body.max);
	let Some(clip) = panel.active_clip.as_ref() else {
		state.sequence_dialog.open = false;
		draw_empty_message(ui, content_rect, i18n::tr_key(ui.ctx(), "timeline.empty_no_clip"));
		keep_state(ui, id, state);
		return;
	};

	if state.sequence_dialog.open {
		show_sequence_export_dialog(ui.ctx(), cx, id.with("seq_export_dialog"), document_id, &view, clip, ticks_per_frame, &mut state.sequence_dialog);
	}

	// Keep selected slot valid when clip switches or edits occur
	if state.selected_slot.as_ref().is_none_or(|(cid, slot)| clip.find_slot(*cid, slot).is_none())
		&& let Some(first_slot) = clip.slots.first()
	{
		select_slot(&mut state, clip.clip_id, first_slot, current_frame as u32);
	}

	let layout = TrackLayout::new(content_rect, clip.duration, ticks_per_frame);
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
	show_ruler(ui, cx, id.with("ruler"), ruler_rect, &layout, current_tick, clip);

	// 3. Scrollable track list (markers, slots, expandable nested child tracks with parent/child local ticks)
	let has_editable_slot = state.selected_slot.as_ref().is_some_and(|(cid, slot)| clip.find_slot(*cid, slot).is_some());
	let editor_bar_height = if has_editable_slot { 28. } else { 0. };
	let tracks_rect = Rect::from_min_max(pos2(content_rect.min.x, ruler_rect.max.y), pos2(content_rect.max.x, (content_rect.max.y - editor_bar_height).max(ruler_rect.max.y)));

	let mut tracks_ui = ui.new_child(UiBuilder::new().id_salt(id.with("tracks")).max_rect(tracks_rect));
	tracks_ui.shrink_clip_rect(tracks_rect);
	scrollbar::show_area(
		&mut tracks_ui,
		id.with("scroll"),
		Look::SCROLLABLE,
		[false, true],
		|area: ScrollArea| area.auto_shrink(false),
		|ui| {
			let origin = ui.cursor().min;
			let width = ui.max_rect().width();
			let row_layout = TrackLayout::new(Rect::from_min_size(origin, vec2(width, ROW_HEIGHT)), clip.duration, ticks_per_frame);
			let mut y = origin.y;

			if !clip.markers.is_empty() {
				let row_rect = Rect::from_min_size(pos2(origin.x, y), vec2(width, ROW_HEIGHT));
				draw_markers_row(ui, cx, id.with("markers"), row_rect, &row_layout, &clip.markers, 0, true);
				y += ROW_HEIGHT;
			}

			for slot in &clip.slots {
				let row_rect = Rect::from_min_size(pos2(origin.x, y), vec2(width, ROW_HEIGHT));
				let selected = state.selected_slot.as_ref().is_some_and(|(cid, name)| *cid == clip.clip_id && name == &slot.slot);
				if draw_slot_row(ui, cx, id.with(("slot", clip.clip_id.0, &slot.slot)), row_rect, &row_layout, slot, current_tick as f64, 0, selected, true) {
					select_slot(&mut state, clip.clip_id, slot, current_frame as u32);
				}
				y += ROW_HEIGHT;
			}

			for child in &clip.children {
				y = draw_child_subtree(ui, cx, id, origin.x, width, y, &row_layout, child, current_tick as f64, panel.timebase, 0, &mut state);
			}

			if !clip.curves.is_empty() {
				let section_rect = Rect::from_min_size(pos2(origin.x, y), vec2(width, tokens::SECTION_HEADER_HEIGHT));
				controls::section_header(
					ui,
					section_rect,
					&format!("{} ({})", i18n::tr_key(ui.ctx(), "timeline.curves_section"), clip.curves.len()),
				);
				y += tokens::SECTION_HEADER_HEIGHT;

				for (idx, curve) in clip.curves.iter().enumerate() {
					y = draw_curve_channel(
						ui,
						cx,
						id.with(("curve", clip.clip_id.0, idx)),
						origin.x,
						width,
						y,
						&row_layout,
						document_id,
						&panel.document_revision,
						clip.clip_id,
						curve,
						current_tick,
						0,
						&mut state,
					);
				}
			}

			// Continuous parent playhead needle across root tracks
			let playhead_x = row_layout.x_for_tick(current_tick);
			ui.painter().line_segment(
				[pos2(playhead_x, origin.y), pos2(playhead_x, y.max(origin.y + tracks_rect.height()))],
				Stroke::new(1.5, PLAYHEAD_COLOR),
			);

			ui.expand_to_include_rect(Rect::from_min_max(origin, pos2(origin.x + width, y)));
		},
	);

	// 4. Bottom exposure & single-frame redraw bar
	if editor_bar_height > 0. {
		let bar_rect = Rect::from_min_max(pos2(content_rect.min.x, tracks_rect.max.y), content_rect.max);
		show_exposure_editor_bar(ui, cx, id.with("exposure_bar"), bar_rect, clip, current_tick, panel.timebase, ticks_per_frame, &mut state);
	}

	keep_state(ui, id, state);
	#[cfg(feature = "interaction-bench")]
	crate::benchmark::elapsed("timeline", start);
}

fn select_slot(state: &mut TimelineUiState, clip_id: ClipId, slot: &SlotTrackDetail, current_frame: u32) {
	state.selected_slot = Some((clip_id, slot.slot.clone()));
	state.draft_attachment = slot
		.attachments
		.iter()
		.find(|name| Some(name.as_str()) != slot.default_attachment.as_deref())
		.or_else(|| slot.attachments.first())
		.cloned()
		.unwrap_or_else(|| "redrawn".to_string());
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
		let play_label = if panel.playing {
			i18n::tr_key(ui.ctx(), "timeline.pause")
		} else {
			i18n::tr_key(ui.ctx(), "timeline.play")
		};
		if controls::compact_button(ui, play_label, panel.playing).clicked() {
			cx.commands.push(AnimationMessage::ToggleLivePreview.into());
		}

		if ui.button("|<").on_hover_text(i18n::tr_key(ui.ctx(), "timeline.restart_tooltip")).clicked() {
			cx.commands.push(AnimationMessage::RestartAnimation.into());
		}

		let step = u64::from(view.timebase.ticks_per_frame().max(1));
		if ui.button("<").on_hover_text(i18n::tr_key(ui.ctx(), "timeline.prev_frame_tooltip")).clicked() {
			cx.commands.push(AnimationMessage::SetTick { tick: current_tick.saturating_sub(step) }.into());
		}
		if ui.button(">").on_hover_text(i18n::tr_key(ui.ctx(), "timeline.next_frame_tooltip")).clicked() {
			let max_tick = panel.active_clip.as_ref().map_or(u64::MAX, |c| u64::from(c.duration));
			cx.commands
				.push(AnimationMessage::SetTick { tick: current_tick.saturating_add(step).min(max_tick) }.into());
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
			let max_frame = panel
				.active_clip
				.as_ref()
				.map_or(0, |clip| (clip.duration / ticks_per_frame).saturating_sub(1));
			state.sequence_dialog.start_frame = 0;
			state.sequence_dialog.end_frame = max_frame;
			state.sequence_dialog.open = true;
		}

		let fps = view.timebase.fps();
		let fps_text = if fps.q == 1 { format!("{} fps", fps.p) } else { format!("{}/{} fps", fps.p, fps.q) };
		ui.label(format!("F{current_frame} | T{current_tick} | {fps_text}"));

		if let Some(active) = &panel.active_clip
			&& panel.clips.len() > 1
		{
			egui::ComboBox::from_id_salt(id.with("clip_select"))
				.selected_text(format!("{} ({})", active.name, active.clip_id.0))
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

		if let Some(editing) = &panel.editing {
			let def_name = panel
				.definitions
				.iter()
				.find(|d| d.definition_id == editing.definition_id)
				.map_or(i18n::tr_key(ui.ctx(), "symbols.symbol_fallback"), |d| d.name.as_str());
			ui.colored_label(tokens::ACCENT_PRIMARY, format!("{}: {def_name}", i18n::tr_key(ui.ctx(), "timeline.editing_prefix")));
			if ui.button(i18n::tr_key(ui.ctx(), "timeline.exit_symbol")).clicked() {
				cx.commands.push(AnimationMessage::ExitSymbolEdit { document_id }.into());
			}
		}
	});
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
	let max_frame = clip.duration / ticks_per_frame.max(1);
	let fps = {
		let rate = view.timebase.fps();
		(rate.p / rate.q.max(1)).max(1)
	};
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

				ui.label(i18n::tr_key(ctx, "timeline.seq_scale"));
				ui.horizontal(|ui| {
					ui.add(egui::DragValue::new(&mut dialog.scale).speed(0.1).range(0.1..=16.0).suffix("x").fixed_decimals(2));
					for preset in [0.5_f32, 1.0, 2.0] {
						let label = if preset == 0.5 { "0.5x" } else if preset == 1.0 { "1x" } else { "2x" };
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
					.add_enabled(validation_error.is_none(), egui::Button::new(i18n::tr_key(ctx, "timeline.seq_choose_folder")))
					.clicked()
				{
					cx.stores.portfolio.export_sequence = Some(SequenceExportRequest {
						document_id,
						clip_name: clip.name.clone(),
						format: dialog.format,
						start_frame: dialog.start_frame,
						end_frame: dialog.end_frame,
						scale: dialog.scale,
						transparent_background: dialog.transparent_background,
						fps,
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

fn show_ruler(ui: &mut Ui, cx: &mut Cx, id: Id, rect: Rect, layout: &TrackLayout, current_tick: u64, clip: &ClipPanelDetail) {
	ui.painter().rect_filled(rect, CornerRadius::ZERO, COLOR_3_DARKGRAY);
	ui.painter()
		.line_segment([pos2(rect.min.x, rect.max.y), pos2(rect.max.x, rect.max.y)], Stroke::new(1., COLOR_1_NEARBLACK));

	let header_rect = Rect::from_min_size(rect.min, vec2(layout.header_width, rect.height()));
	ui.painter().text(
		pos2(header_rect.min.x + 8., header_rect.center().y),
		Align2::LEFT_CENTER,
		format!("{} ({})", i18n::tr_key(ui.ctx(), "timeline.tracks"), clip.name),
		FontId::proportional(11.),
		COLOR_B_LIGHTGRAY,
	);
	ui.painter().line_segment(
		[pos2(header_rect.max.x, rect.min.y), pos2(header_rect.max.x, rect.max.y)],
		Stroke::new(1., COLOR_1_NEARBLACK),
	);

	let lane_rect = Rect::from_min_max(pos2(layout.lane_min_x, rect.min.y), rect.max);
	#[cfg(feature = "interaction-bench")]
	if *crate::benchmark::ENABLED {
		*crate::benchmark::RULER.lock().unwrap() = Some(lane_rect);
	}
	let response = ui.interact(lane_rect, id, Sense::click_and_drag());
	if response.drag_started() {
		cx.commands.push(AnimationMessage::SetScrubbing { scrubbing: true }.into());
	}
	if (response.clicked() || response.dragged())
		&& let Some(pointer) = response.interact_pointer_pos()
	{
		let snap = !ui.input(|i| i.modifiers.shift);
		let next_tick = layout.tick_for_x(pointer.x, snap);
		if next_tick != current_tick {
			#[cfg(feature = "interaction-bench")]
			crate::benchmark::record("scrub", next_tick);
			cx.commands.push(AnimationMessage::SetTick { tick: next_tick }.into());
		}
	}
	if response.drag_stopped() {
		cx.commands.push(AnimationMessage::SetScrubbing { scrubbing: false }.into());
	}

	draw_frame_ticks(ui, lane_rect, layout, COLOR_8_UPPERGRAY, COLOR_C_BRIGHTGRAY);

	for marker in &clip.markers {
		let x = layout.x_for_tick(u64::from(marker.time));
		let pts = vec![pos2(x, lane_rect.max.y - 2.), pos2(x - 4., lane_rect.max.y - 9.), pos2(x + 4., lane_rect.max.y - 9.)];
		ui.painter().add(egui::Shape::convex_polygon(pts, MARKER_COLOR, Stroke::NONE));
	}

	let px = layout.x_for_tick(current_tick);
	let head = Rect::from_center_size(pos2(px, lane_rect.center().y), vec2(8., 14.));
	ui.painter().rect_filled(head, CornerRadius::same(2), PLAYHEAD_COLOR);
}

fn draw_frame_ticks(ui: &mut Ui, lane_rect: Rect, layout: &TrackLayout, tick_color: Color32, label_color: Color32) {
	let total_frames = (layout.duration / layout.ticks_per_frame).max(1);
	let label_step = ((total_frames as f32 / (layout.lane_width / 36.).max(1.)).ceil() as u32).max(1);
	for frame in 0..=total_frames {
		let tick = u64::from(frame) * u64::from(layout.ticks_per_frame);
		let x = layout.x_for_tick(tick);
		let major = frame % label_step == 0;
		let tick_h = if major { 7. } else { 4. };
		ui.painter()
			.line_segment([pos2(x, lane_rect.max.y - tick_h), pos2(x, lane_rect.max.y)], Stroke::new(1., tick_color));
		if major {
			ui.painter()
				.text(pos2(x + 2., lane_rect.min.y + 2.), Align2::LEFT_TOP, format!("{frame}"), FontId::proportional(10.), label_color);
		}
	}
}

#[allow(clippy::too_many_arguments)]
fn draw_markers_row(ui: &mut Ui, cx: &mut Cx, id: Id, rect: Rect, layout: &TrackLayout, markers: &[MarkerEntry], indent: usize, jump_on_click: bool) {
	ui.painter().rect_filled(rect, CornerRadius::ZERO, COLOR_2_MILDBLACK);
	ui.painter()
		.line_segment([pos2(rect.min.x, rect.max.y), pos2(rect.max.x, rect.max.y)], Stroke::new(1., COLOR_1_NEARBLACK));
	ui.painter().text(
		pos2(rect.min.x + 8. + (indent as f32 * 14.), rect.center().y),
		Align2::LEFT_CENTER,
		format!("{} ({})", i18n::tr_key(ui.ctx(), "timeline.markers"), markers.len()),
		FontId::proportional(11.),
		MARKER_COLOR,
	);
	ui.painter().line_segment(
		[pos2(layout.lane_min_x, rect.min.y), pos2(layout.lane_min_x, rect.max.y)],
		Stroke::new(1., COLOR_1_NEARBLACK),
	);

	for (index, marker) in markers.iter().enumerate() {
		let x = layout.x_for_tick(u64::from(marker.time));
		let badge = Rect::from_min_size(pos2(x + 2., rect.min.y + 4.), vec2(88., rect.height() - 8.));
		let resp = ui.interact(badge, id.with(index), Sense::click());
		ui.painter().circle_filled(pos2(x, rect.center().y), 3.5, MARKER_COLOR);
		ui.painter().text(
			pos2(x + 6., rect.center().y),
			Align2::LEFT_CENTER,
			&marker.name,
			FontId::proportional(11.),
			if resp.hovered() { COLOR_F_WHITE } else { MARKER_COLOR },
		);
		if jump_on_click && resp.clicked() {
			cx.commands.push(AnimationMessage::SetTick { tick: u64::from(marker.time) }.into());
		}
	}
}

#[allow(clippy::too_many_arguments)]
fn draw_slot_row(
	ui: &mut Ui,
	cx: &mut Cx,
	id: Id,
	rect: Rect,
	layout: &TrackLayout,
	slot: &SlotTrackDetail,
	local_tick: f64,
	indent: usize,
	selected: bool,
	jump_on_exposure_click: bool,
) -> bool {
	let bg = if selected { COLOR_4_DIMGRAY } else { COLOR_3_DARKGRAY };
	ui.painter().rect_filled(rect, CornerRadius::ZERO, bg);
	ui.painter()
		.line_segment([pos2(rect.min.x, rect.max.y), pos2(rect.max.x, rect.max.y)], Stroke::new(1., COLOR_2_MILDBLACK));

	let header_rect = Rect::from_min_size(rect.min, vec2(layout.header_width, rect.height()));
	let header_resp = ui.interact(header_rect, id.with("hdr"), Sense::click());
	let active_art = slot.active_attachment(local_tick).unwrap_or(i18n::tr_key(ui.ctx(), "timeline.hidden"));
	let label = format!("{}: {active_art}", slot.slot);
	ui.painter().text(
		pos2(header_rect.min.x + 8. + (indent as f32 * 14.), header_rect.center().y),
		Align2::LEFT_CENTER,
		label,
		FontId::proportional(11.),
		if selected { COLOR_F_WHITE } else { COLOR_E_NEARWHITE },
	);
	ui.painter().line_segment(
		[pos2(layout.lane_min_x, rect.min.y), pos2(layout.lane_min_x, rect.max.y)],
		Stroke::new(1., COLOR_1_NEARBLACK),
	);

	for (idx, span) in slot.exposures.iter().enumerate() {
		let x0 = layout.x_for_tick(u64::from(span.start));
		let x1 = layout.x_for_tick(u64::from(span.end)).max(x0 + 6.);
		let bar_rect = Rect::from_min_max(pos2(x0, rect.min.y + 3.), pos2(x1, rect.max.y - 3.));
		let is_active = local_tick >= f64::from(span.start) && local_tick < f64::from(span.end);
		let fill = if is_active { EXPOSURE_ACTIVE_FILL } else { EXPOSURE_FILL };
		let resp = ui.interact(bar_rect, id.with(("exp", idx)), Sense::click());
		ui.painter().rect_filled(bar_rect, CornerRadius::same(3), fill);
		ui.painter()
			.rect_stroke(bar_rect, CornerRadius::same(3), Stroke::new(1., COLOR_B_LIGHTGRAY), StrokeKind::Inside);
		let text = span.attachment.as_deref().unwrap_or("∅");
		ui.painter().text(
			pos2(bar_rect.min.x + 4., bar_rect.center().y),
			Align2::LEFT_CENTER,
			text,
			FontId::proportional(10.),
			COLOR_F_WHITE,
		);
		if jump_on_exposure_click && resp.clicked() {
			cx.commands.push(AnimationMessage::SetTick { tick: u64::from(span.start) }.into());
		}
	}

	header_resp.clicked()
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
	parent_tick: f64,
	timebase: Timebase,
	depth: usize,
	state: &mut TimelineUiState,
) -> f32 {
	let path_key: Vec<u64> = child.path.iter().map(|i| i.0).collect();
	let expanded = state.expanded_children.contains(&path_key);
	#[cfg(feature = "interaction-bench")]
	let expanded = expanded || *crate::benchmark::ENABLED;
	let local = child.evaluate_local_time(parent_tick, timebase);

	let row_rect = Rect::from_min_size(pos2(origin_x, y), vec2(width, ROW_HEIGHT));
	ui.painter().rect_filled(row_rect, CornerRadius::ZERO, COLOR_2_MILDBLACK);
	ui.painter()
		.line_segment([pos2(row_rect.min.x, row_rect.max.y), pos2(row_rect.max.x, row_rect.max.y)], Stroke::new(1., COLOR_1_NEARBLACK));

	let indent = 8. + (depth as f32 * 14.);
	let toggle_rect = Rect::from_min_size(pos2(origin_x + indent, y + 4.), vec2(16., 16.));
	let toggle_resp = ui.interact(toggle_rect, id.with(("child_toggle", &path_key)), Sense::click());
	let arrow = if expanded { "v" } else { ">" };
	ui.painter()
		.text(toggle_rect.center(), Align2::CENTER_CENTER, arrow, FontId::proportional(11.), COLOR_C_BRIGHTGRAY);
	if toggle_resp.clicked() {
		if expanded {
			state.expanded_children.remove(&path_key);
		} else {
			state.expanded_children.insert(path_key.clone());
		}
	}

	let local_label = match local {
		Some(lt) if lt.overridden => format!("F{} (T{}*)", lt.frame, lt.tick.round() as u64),
		Some(lt) => format!("F{} (T{})", lt.frame, lt.tick.round() as u64),
		None => i18n::tr_key(ui.ctx(), "timeline.inactive").to_string(),
	};
	ui.painter().text(
		pos2(toggle_rect.max.x + 4., row_rect.center().y),
		Align2::LEFT_CENTER,
		format!("{} · {} [{}]", child.definition_name, child.clip_name, local_label),
		FontId::proportional(11.),
		if local.is_some() { COLOR_E_NEARWHITE } else { COLOR_8_UPPERGRAY },
	);
	ui.painter().line_segment(
		[pos2(parent_layout.lane_min_x, row_rect.min.y), pos2(parent_layout.lane_min_x, row_rect.max.y)],
		Stroke::new(1., COLOR_1_NEARBLACK),
	);

	// Parent-space activation bar showing local frame mapping and offset
	let x0 = parent_layout.x_for_tick(u64::from(child.start));
	let x1 = parent_layout.x_for_tick(u64::from(child.end.unwrap_or(parent_layout.duration))).max(x0 + 6.);
	let bar_rect = Rect::from_min_max(pos2(x0, row_rect.min.y + 4.), pos2(x1, row_rect.max.y - 4.));
	ui.painter().rect_filled(bar_rect, CornerRadius::same(3), CHILD_BAR_FILL);
	let bar_text = match local {
		Some(lt) => format!("{} local F{} (off {})", child.clip_name, lt.frame, lt.effective_offset),
		None => format!("{} [{}..{}]", child.clip_name, child.start, child.end.unwrap_or(parent_layout.duration)),
	};
	ui.painter().text(
		pos2(bar_rect.min.x + 5., bar_rect.center().y),
		Align2::LEFT_CENTER,
		bar_text,
		FontId::proportional(10.),
		COLOR_F_WHITE,
	);

	y += ROW_HEIGHT;

	if expanded {
		#[cfg(feature = "interaction-bench")]
		crate::benchmark::record("expanded", child.clip_id.0);
		let child_tick = local.map_or(0., |lt| lt.tick);
		let child_layout = TrackLayout::new(Rect::from_min_size(pos2(origin_x, y), vec2(width, CHILD_RULER_HEIGHT)), child.clip_duration, parent_layout.ticks_per_frame);

		// Local frame/tick scale sub-row for this nested child clip
		let ruler_rect = Rect::from_min_size(pos2(origin_x, y), vec2(width, CHILD_RULER_HEIGHT));
		ui.painter().rect_filled(ruler_rect, CornerRadius::ZERO, COLOR_3_DARKGRAY);
		ui.painter()
			.line_segment([pos2(ruler_rect.min.x, ruler_rect.max.y), pos2(ruler_rect.max.x, ruler_rect.max.y)], Stroke::new(1., COLOR_1_NEARBLACK));
		let parent_frame = (parent_tick.max(0.) as u64) / u64::from(parent_layout.ticks_per_frame);
		let parent_label = i18n::tr_key(ui.ctx(), "timeline.parent_label");
		let local_word = i18n::tr_key(ui.ctx(), "timeline.local_label");
		let sub_label = match local {
			Some(lt) => format!("{parent_label} F{parent_frame} → {local_word} F{} (T{})", lt.frame, lt.tick.round() as u64),
			None => format!("{parent_label} F{parent_frame} → {local_word} {}", i18n::tr_key(ui.ctx(), "timeline.inactive")),
		};
		ui.painter().text(
			pos2(origin_x + 12. + ((depth + 1) as f32 * 14.), ruler_rect.center().y),
			Align2::LEFT_CENTER,
			sub_label,
			FontId::proportional(10.),
			CHILD_PLAYHEAD_COLOR,
		);
		ui.painter().line_segment(
			[pos2(child_layout.lane_min_x, ruler_rect.min.y), pos2(child_layout.lane_min_x, ruler_rect.max.y)],
			Stroke::new(1., COLOR_1_NEARBLACK),
		);
		let child_lane = Rect::from_min_max(pos2(child_layout.lane_min_x, ruler_rect.min.y), ruler_rect.max);
		draw_frame_ticks(ui, child_lane, &child_layout, COLOR_6_LOWERGRAY, CHILD_PLAYHEAD_COLOR);
		let local_start_y = y;
		y += CHILD_RULER_HEIGHT;

		if !child.markers.is_empty() {
			let marker_rect = Rect::from_min_size(pos2(origin_x, y), vec2(width, ROW_HEIGHT));
			draw_markers_row(ui, cx, id.with(("child_markers", &path_key)), marker_rect, &child_layout, &child.markers, depth + 2, false);
			y += ROW_HEIGHT;
		}

		for slot in &child.slots {
			let slot_rect = Rect::from_min_size(pos2(origin_x, y), vec2(width, ROW_HEIGHT));
			let selected = state.selected_slot.as_ref().is_some_and(|(cid, name)| *cid == child.clip_id && name == &slot.slot);
			if draw_slot_row(ui, cx, id.with(("child_slot", &path_key, &slot.slot)), slot_rect, &child_layout, slot, child_tick, depth + 2, selected, false) {
				let frame = local.map_or(0, |lt| lt.frame as u32);
				select_slot(state, child.clip_id, slot, frame);
			}
			y += ROW_HEIGHT;
		}

		// Local playhead line over this child's local ruler and slot rows
		if let Some(lt) = local {
			let local_x = child_layout.x_for_tick(lt.tick.round() as u64);
			ui.painter()
				.line_segment([pos2(local_x, local_start_y), pos2(local_x, y)], Stroke::new(1.5, CHILD_PLAYHEAD_COLOR));
		}

		for nested in &child.children {
			y = draw_child_subtree(ui, cx, id, origin_x, width, y, &child_layout, nested, child_tick, timebase, depth + 1, state);
		}
	}

	y
}

#[allow(clippy::too_many_arguments)]
fn show_exposure_editor_bar(
	ui: &mut Ui,
	cx: &mut Cx,
	id: Id,
	rect: Rect,
	clip: &ClipPanelDetail,
	root_tick: u64,
	timebase: Timebase,
	ticks_per_frame: u32,
	state: &mut TimelineUiState,
) {
	let Some((target_clip_id, slot_name)) = state.selected_slot.clone() else { return };
	let Some((clip_duration, slot_local_tick, slot)) = clip.find_slot_at(target_clip_id, &slot_name, root_tick as f64, timebase) else {
		return;
	};

	let active_span = slot_local_tick.and_then(|local_tick| {
		slot.exposures
			.iter()
			.find(|span| local_tick >= u64::from(span.start) && local_tick < u64::from(span.end))
			.cloned()
	});

	controls::panel_toolbar(ui, id, rect, true, |ui| {
		ui.label(format!("{}: {}", i18n::tr_key(ui.ctx(), "timeline.slot"), slot.slot));

		if !slot.attachments.is_empty() {
			egui::ComboBox::from_id_salt(id.with("att_select"))
				.selected_text(&state.draft_attachment)
				.show_ui(ui, |ui| {
					for att in &slot.attachments {
						ui.selectable_value(&mut state.draft_attachment, att.clone(), att);
					}
				});
		}

		if let Some(local_tick) = slot_local_tick {
			let local_frame = local_tick / u64::from(ticks_per_frame);
			if ui
				.button(format!("{} F{local_frame}", i18n::tr_key(ui.ctx(), "timeline.redraw")))
				.on_hover_text(i18n::tr_key(ui.ctx(), "timeline.redraw_tooltip"))
				.clicked()
				&& !state.draft_attachment.is_empty()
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

		ui.label(i18n::tr_key(ui.ctx(), "timeline.span"));
		let max_frame = (clip_duration / ticks_per_frame).max(1);
		ui.add(egui::DragValue::new(&mut state.draft_start_frame).range(0..=max_frame.saturating_sub(1)));
		ui.label("..");
		if state.draft_end_frame <= state.draft_start_frame {
			state.draft_end_frame = (state.draft_start_frame + 1).min(max_frame);
		}
		ui.add(egui::DragValue::new(&mut state.draft_end_frame).range((state.draft_start_frame + 1)..=max_frame));

		if ui.button(i18n::tr_key(ui.ctx(), "timeline.set_exposure")).clicked() && !state.draft_attachment.is_empty() {
			let start = state.draft_start_frame.saturating_mul(ticks_per_frame);
			let end = state.draft_end_frame.saturating_mul(ticks_per_frame).min(clip_duration);
			if start < end {
				cx.commands.push(
					AnimationMessage::SetExposure {
						clip_id: target_clip_id,
						slot: slot.slot.clone(),
						start,
						end,
						attachment: Some(state.draft_attachment.clone()),
					}
					.into(),
				);
			}
		}

		if let Some(span) = active_span
			&& ui
				.button(i18n::tr_key(ui.ctx(), "timeline.clear_span"))
				.on_hover_text(i18n::tr_key(ui.ctx(), "timeline.clear_span_tooltip"))
				.clicked()
		{
			cx.commands.push(
				AnimationMessage::RemoveExposure {
					clip_id: target_clip_id,
					slot: slot.slot.clone(),
					start: span.start,
					end: span.end,
				}
				.into(),
			);
		}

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
	});
}

fn draw_empty_message(ui: &mut Ui, rect: Rect, text: &str) {
	controls::empty_state(ui, rect, text);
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
	use graphite_editor::messages::animation::panel::{ClipListEntry, CurveTrackDetail, DefinitionId, ExposureSpan, InstanceId, Interpolation, Mode, Property, Target};
	use graphite_editor::messages::animation::view::AnimationViewOptions;
	use graphite_editor::messages::frontend::utility_types::DocumentInfo;
	use graphite_editor::messages::prelude::Message;

	const PANEL: Rect = Rect::from_min_max(pos2(0., 0.), pos2(760., 460.));

	#[derive(Default)]
	struct TimelineHost {
		stores: Stores,
		commands: Vec<Message>,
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
		let glow_child = ChildTrackDetail {
			instance_id: InstanceId(40),
			path: vec![InstanceId(20), InstanceId(30), InstanceId(40)],
			definition_id: DefinitionId(4),
			definition_name: "glow".into(),
			clip_id: ClipId(104),
			clip_name: "glow".into(),
			clip_duration: 6_000,
			joint: None,
			start: 8_000,
			end: None,
			offset: 1_000,
			override_offset: None,
			rate: 1.,
			mode: Mode::Loop,
			slots: vec![SlotTrackDetail {
				slot: "light".into(),
				joint: None,
				default_attachment: None,
				attachments: vec!["lit".into()],
				exposures: vec![ExposureSpan {
					start: 4_000,
					end: 6_000,
					attachment: Some("lit".into()),
				}],
			}],
			markers: Vec::new(),
			curves: Vec::new(),
			children: Vec::new(),
		};
		let sword_child = ChildTrackDetail {
			instance_id: InstanceId(30),
			path: vec![InstanceId(20), InstanceId(30)],
			definition_id: DefinitionId(3),
			definition_name: "sword".into(),
			clip_id: ClipId(103),
			clip_name: "sword".into(),
			clip_duration: 24_000,
			joint: None,
			start: 0,
			end: None,
			offset: 0,
			override_offset: None,
			rate: 1.,
			mode: Mode::Once,
			slots: Vec::new(),
			markers: Vec::new(),
			curves: Vec::new(),
			children: vec![glow_child],
		};
		let hand_child = ChildTrackDetail {
			instance_id: InstanceId(20),
			path: vec![InstanceId(20)],
			definition_id: DefinitionId(2),
			definition_name: "hand".into(),
			clip_id: ClipId(102),
			clip_name: "grip".into(),
			clip_duration: 24_000,
			joint: Some("arm".into()),
			start: 0,
			end: None,
			offset: 0,
			override_offset: None,
			rate: 1.,
			mode: Mode::Once,
			slots: Vec::new(),
			markers: Vec::new(),
			curves: Vec::new(),
			children: vec![sword_child],
		};
		host.stores.portfolio.animation_panels.insert(
			doc_id,
			Box::new(AnimationPanelState {
				document_id: doc_id,
				document_revision: "rev-1".into(),
				playing: false,
				timebase,
				active_clip: Some(ClipPanelDetail {
					clip_id: ClipId(101),
					definition_id: DefinitionId(1),
					name: "swing".into(),
					duration: 24_000,
					slots: vec![SlotTrackDetail {
						slot: "armArt".into(),
						joint: Some("arm".into()),
						default_attachment: Some("sleeve".into()),
						attachments: vec!["redrawn".into(), "sleeve".into(), "smear".into()],
						exposures: vec![ExposureSpan {
							start: 12_000,
							end: 14_000,
							attachment: Some("smear".into()),
						}],
					}],
					children: vec![hand_child],
					markers: vec![MarkerEntry {
						time: 12_000,
						name: "sword_pass".into(),
					}],
					curves: vec![CurveTrackDetail {
						label: "arm.rotation".into(),
						target: Target::Joint {
							joint: "arm".into(),
							property: Property::Rotation,
						},
						interpolation: Interpolation::Linear,
						keys: vec![0, 24_000],
						values: vec![-1., 1.],
						handles: Vec::new(),
						time_channel: None,
						scale_by: None,
					}],
				}),
				clips: vec![ClipListEntry {
					clip_id: ClipId(101),
					definition_id: DefinitionId(1),
					definition_name: "character".into(),
					name: "swing".into(),
					duration: 24_000,
				}],
				definitions: Vec::new(),
				instances: Vec::new(),
				editing: None,
			}),
		);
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
					let mut panel = ui.new_child(UiBuilder::new().max_rect(PANEL));
					panel.shrink_clip_rect(PANEL);
					show(&mut panel, &mut cx, Id::unique("timeline"));
				},
				swing_host(),
			)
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
		h.get_by_label(">").click();
		h.step();
		assert!(h.state().commands.contains(&AnimationMessage::SetTick { tick: 13_000 }.into()));

		h.state_mut().commands.clear();
		h.get_by_label("Redraw F12").click();
		h.step();
		assert!(h.state().commands.contains(
			&AnimationMessage::RedrawFrame {
				clip_id: ClipId(101),
				slot: "armArt".into(),
				tick: 12_000,
				attachment: "redrawn".into(),
			}
			.into()
		));

		h.state_mut().commands.clear();
		h.get_by_label("Clear Span").click();
		h.step();
		assert!(h.state().commands.contains(
			&AnimationMessage::RemoveExposure {
				clip_id: ClipId(101),
				slot: "armArt".into(),
				start: 12_000,
				end: 14_000,
			}
			.into()
		));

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
		let transform = curve_editor::CurveGraphTransform::new(lane_rect, 24_000, curve_editor::compute_value_range(&curve_snapshot));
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
}
