use super::{Icon, TimelineUiState, TrackLayout, TrackSelection, playhead, secondary_controls, track_header};
use crate::components::editor::Cx;
use crate::i18n;
use crate::theme::{controls, tokens};
use egui::{Align2, Id, Pos2, Rect, Sense, Shape, Stroke, Ui, UiBuilder, pos2, vec2};
use graphite_editor::messages::animation::AnimationMessage;
use graphite_editor::messages::animation::contract::{CubicBezierHandles, CurveEditCommit, CurveEditOperation, CurveEditPreview, CurveEditorMessage, EditTransactionHeader};
use graphite_editor::messages::animation::panel::{ClipId, CurveTrackDetail, Interpolation, Target};
use graphite_editor::messages::portfolio::document::utility_types::misc::DocumentId;

const MODES: [(Interpolation, &str); 3] = [
	(Interpolation::Hold, "timeline.curve_hold"),
	(Interpolation::Linear, "timeline.curve_linear"),
	(Interpolation::CubicBezier, "timeline.curve_cubic_bezier"),
];
const GRAPH_PAD_Y: f32 = 12.;
const HANDLE_HIT_RADIUS: f32 = 8.;
const KEY_HIT_RADIUS: f32 = 7.;

pub(super) fn display_label(cx: &Cx, document_id: DocumentId, curve: &CurveTrackDetail) -> String {
	use graphite_editor::messages::animation::panel::property_short_name;
	let (id, property) = match &curve.target {
		Target::Instance { instance, property } => (*instance, property_short_name(*property)),
		Target::Parameter { instance, name } => (*instance, name.as_str()),
		_ => return curve.label.clone(),
	};
	let Some(panel) = cx.stores.portfolio.animation_panels.get(&document_id) else {
		return property.into();
	};
	format!("{}.{property}", super::super::symbols::instance_name(panel, id))
}

#[derive(Clone)]
pub(super) struct CurveDragSession {
	channel: Id,
	revision: String,
	pub kind: CurveDragKind,
	pub y_range: (f64, f64),
	pub last_operation: Option<CurveEditOperation>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum CurveDragKind {
	Keyframe { key_index: usize },
	OutHandle { segment_index: usize },
	InHandle { segment_index: usize },
}

#[derive(Clone, Copy)]
pub(super) struct CurveGraphTransform {
	pub lane_rect: Rect,
	layout: TrackLayout,
	pub y_min: f64,
	pub y_max: f64,
}

impl CurveGraphTransform {
	pub(super) fn new(lane_rect: Rect, layout: TrackLayout, y_range: (f64, f64)) -> Self {
		let (mut y_min, mut y_max) = y_range;
		if !y_min.is_finite() || !y_max.is_finite() || (y_max - y_min).abs() < 1e-6 {
			let center = if y_min.is_finite() { y_min } else { 0. };
			y_min = center - 0.5;
			y_max = center + 0.5;
		}
		Self { lane_rect, layout, y_min, y_max }
	}

	pub(super) fn y_for_value(&self, value: f64) -> f32 {
		let inner_top = self.lane_rect.min.y + GRAPH_PAD_Y;
		let inner_bottom = (self.lane_rect.max.y - GRAPH_PAD_Y).max(inner_top + 1.);
		let frac = ((value - self.y_min) / (self.y_max - self.y_min)) as f32;
		inner_bottom - frac * (inner_bottom - inner_top)
	}

	pub(super) fn value_for_y(&self, y: f32) -> f64 {
		let inner_top = self.lane_rect.min.y + GRAPH_PAD_Y;
		let inner_bottom = (self.lane_rect.max.y - GRAPH_PAD_Y).max(inner_top + 1.);
		let frac = f64::from((inner_bottom - y) / (inner_bottom - inner_top));
		self.y_min + frac * (self.y_max - self.y_min)
	}

	pub(super) fn pos_for(&self, tick: f64, value: f64) -> Pos2 {
		pos2(self.layout.x_for_time(tick), self.y_for_value(value))
	}
}

pub(super) fn compute_value_range(curve: &CurveTrackDetail) -> (f64, f64) {
	let mut min_v = f64::INFINITY;
	let mut max_v = f64::NEG_INFINITY;
	for &v in &curve.values {
		if v.is_finite() {
			min_v = min_v.min(v);
			max_v = max_v.max(v);
		}
	}
	if curve.interpolation == Interpolation::CubicBezier {
		for (seg, pair) in curve.handles.iter().enumerate() {
			if let (Some(&v0), Some(&v1)) = (curve.values.get(seg), curve.values.get(seg + 1)) {
				let dv = v1 - v0;
				for [_, hy] in pair {
					let hv = v0 + hy * dv;
					if hv.is_finite() {
						min_v = min_v.min(hv);
						max_v = max_v.max(hv);
					}
				}
			}
		}
	}
	if !min_v.is_finite() || !max_v.is_finite() {
		return (-1., 1.);
	}
	let span = (max_v - min_v).max(1.);
	let pad = span * 0.15;
	(min_v - pad, max_v + pad)
}

fn apply_local_preview(curve: &CurveTrackDetail, op: &CurveEditOperation) -> CurveTrackDetail {
	let mut preview = curve.clone();
	match op {
		CurveEditOperation::SetInterpolation { interpolation } => {
			preview.interpolation = *interpolation;
			if *interpolation == Interpolation::CubicBezier {
				let needed = preview.keys.len().saturating_sub(1);
				preview.handles.resize(needed, CubicBezierHandles::LINEAR.to_sampler_pair());
			} else {
				preview.handles.clear();
			}
		}
		CurveEditOperation::SetSegmentHandles { segment_index, handles } => {
			if preview.interpolation != Interpolation::CubicBezier {
				preview.interpolation = Interpolation::CubicBezier;
				let needed = preview.keys.len().saturating_sub(1);
				preview.handles.resize(needed, CubicBezierHandles::LINEAR.to_sampler_pair());
			}
			if let Some(slot) = preview.handles.get_mut(*segment_index) {
				*slot = handles.to_sampler_pair();
			}
		}
		CurveEditOperation::MoveKeyframe { key_index, tick, value } => {
			if let (Some(k), Some(v)) = (preview.keys.get_mut(*key_index), preview.values.get_mut(*key_index)) {
				*k = *tick;
				*v = *value;
			}
		}
		CurveEditOperation::InsertKeyframe { .. } | CurveEditOperation::DeleteKeyframe { .. } => {}
	}
	preview
}

fn make_commit(document_id: DocumentId, revision: &str, clip_id: ClipId, target: &Target, operations: Vec<CurveEditOperation>) -> AnimationMessage {
	AnimationMessage::CurveEdit {
		message: CurveEditorMessage::Commit(CurveEditCommit {
			transaction: EditTransactionHeader {
				document_id: document_id.0.to_string(),
				revision: if revision.is_empty() { "0".to_string() } else { revision.to_string() },
				request_id: None,
			},
			clip_id,
			target: target.clone(),
			operations,
		}),
	}
}

fn make_preview(document_id: DocumentId, clip_id: ClipId, target: &Target, operation: CurveEditOperation) -> AnimationMessage {
	AnimationMessage::CurveEdit {
		message: CurveEditorMessage::Preview(CurveEditPreview {
			document_id,
			clip_id,
			target: target.clone(),
			operation,
		}),
	}
}

fn interpolation_short_label(ctx: &egui::Context, mode: Interpolation) -> &'static str {
	match mode {
		Interpolation::Hold => i18n::tr_key(ctx, "timeline.curve_hold"),
		Interpolation::Linear => i18n::tr_key(ctx, "timeline.curve_linear"),
		Interpolation::CubicBezier => i18n::tr_key(ctx, "timeline.curve_bezier_short"),
	}
}

#[allow(clippy::too_many_arguments)]
pub(super) fn draw_curve_channel(
	ui: &mut Ui,
	cx: &mut Cx,
	id: Id,
	origin_x: f32,
	width: f32,
	mut y: f32,
	layout: &TrackLayout,
	document_id: DocumentId,
	document_revision: &str,
	clip_id: ClipId,
	curve: &CurveTrackDetail,
	current_tick: Option<f64>,
	indent: usize,
	state: &mut TimelineUiState,
) -> f32 {
	let expanded = state.expanded_curves.contains(&id);
	let selected = matches!(&state.selection, Some(TrackSelection::Curve {id: selected, ..}) if *selected == id);
	// Build effective curve with any active local drag preview applied for instant feedback
	let effective_curve = state
		.active_curve_drag
		.as_ref()
		.filter(|drag| drag.channel == id)
		.and_then(|drag| drag.last_operation.as_ref())
		.map(|op| apply_local_preview(curve, op));
	let display_curve = effective_curve.as_ref().unwrap_or(curve);

	let row = Rect::from_min_size(pos2(origin_x, y), vec2(width, tokens::ROW_HEIGHT));
	let header = Rect::from_min_size(row.min, vec2(layout.header_width, row.height()));
	let response = ui.interact(row, id.with("hdr"), Sense::click());
	let label = display_label(cx, document_id, curve);
	response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, selected, &label));
	controls::list_row_bg(ui, row, selected, false, response.hovered(), false);
	let badge = interpolation_short_label(ui.ctx(), curve.interpolation);
	track_header(ui, header, indent, Icon::Keyframe, &label, tokens::CURVE_STROKE, Some(expanded), Some(badge));
	layout.grid(ui, row);
	playhead(ui, layout, row, current_tick, indent > 0);
	let mut menu_key = None;
	let hit = draw_sparkline(
		ui,
		id,
		layout.lane(row).shrink2(vec2(0., 4.)),
		layout,
		display_curve,
		state.selected_curve_key.get(&id).copied(),
		&mut menu_key,
	);
	let (anchor, key) = menu_key.as_ref().map_or((&response, None), |(response, index)| (response, Some(*index)));
	curve_menu(anchor, key, cx, id, layout, document_id, document_revision, clip_id, curve, current_tick, state);
	if response.on_hover_text(format!("{} · {badge}", curve.label)).clicked() {
		state.selection = Some(TrackSelection::Curve {
			id,
			clip_id,
			target: curve.target.clone(),
		});
		if expanded {
			state.expanded_curves.remove(&id);
		} else {
			state.expanded_curves.insert(id);
		}
	}
	if let Some(index) = hit {
		select_key(state, id, clip_id, curve, index);
		state.expanded_curves.insert(id);
		if indent == 0 {
			cx.commands.push(AnimationMessage::SetTick { tick: u64::from(curve.keys[index]) }.into());
		}
	}
	y += tokens::ROW_HEIGHT;
	if !expanded {
		return y;
	}

	// 2. Curve control strip (interpolation mode switcher, easing presets, keyframe add/delete)
	let control_rect = Rect::from_min_size(pos2(origin_x, y), vec2(width, tokens::CURVE_CONTROL_HEIGHT));
	if ui.rect_contains_pointer(control_rect) && ui.input(|input| input.pointer.primary_pressed()) {
		state.selection = Some(TrackSelection::Curve {
			id,
			clip_id,
			target: curve.target.clone(),
		});
	}
	draw_curve_controls(ui, cx, id, control_rect, document_id, document_revision, clip_id, display_curve, current_tick, state);
	y += tokens::CURVE_CONTROL_HEIGHT;

	// 3. Interactive curve graph canvas
	let graph_row_rect = Rect::from_min_size(pos2(origin_x, y), vec2(width, tokens::CURVE_GRAPH_HEIGHT));
	draw_curve_canvas(
		ui,
		cx,
		id,
		graph_row_rect,
		layout,
		indent > 0,
		document_id,
		document_revision,
		clip_id,
		display_curve,
		current_tick,
		state,
	);
	y += tokens::CURVE_GRAPH_HEIGHT;

	y
}

fn select_key(state: &mut TimelineUiState, id: Id, clip_id: ClipId, curve: &CurveTrackDetail, index: usize) {
	state.selection = Some(TrackSelection::Curve {
		id,
		clip_id,
		target: curve.target.clone(),
	});
	state.selected_curve_key.insert(id, index);
	state.selected_curve_segment.insert(id, index.min(curve.keys.len().saturating_sub(2)));
}

fn diamond(ui: &Ui, pos: Pos2, r: f32, selected: bool) {
	let diamond = vec![pos2(pos.x, pos.y - r), pos2(pos.x + r, pos.y), pos2(pos.x, pos.y + r), pos2(pos.x - r, pos.y)];
	let fill = if selected { tokens::CURVE_KEY_SELECTED } else { tokens::CURVE_KEY };
	ui.painter().add(Shape::convex_polygon(diamond, fill, Stroke::new(1., tokens::BORDER_STRONG)));
}

/// Hold segments need two vertices at each change. Uniform sampling alone would
/// give them a visible ramp and could miss short linear segments altogether.
fn curve_points(curve: &CurveTrackDetail, duration: u32, samples: u32, pos: impl Fn(f64, f64) -> Pos2) -> Vec<Pos2> {
	if curve.interpolation == Interpolation::CubicBezier {
		return (0..=samples)
			.map(|i| {
				let tick = f64::from(i) * f64::from(duration) / f64::from(samples);
				pos(tick, curve.evaluate(tick))
			})
			.collect();
	}
	let mut points = vec![pos(0., curve.evaluate(0.))];
	for (index, (&tick, &value)) in curve.keys.iter().zip(&curve.values).enumerate() {
		if index > 0 && curve.interpolation == Interpolation::Hold {
			points.push(pos(f64::from(tick), curve.values[index - 1]));
		}
		points.push(pos(f64::from(tick), value));
	}
	points.push(pos(f64::from(duration), curve.evaluate(f64::from(duration))));
	points
}

fn draw_sparkline(ui: &mut Ui, id: Id, rect: Rect, layout: &TrackLayout, curve: &CurveTrackDetail, selected: Option<usize>, menu_key: &mut Option<(egui::Response, usize)>) -> Option<usize> {
	if curve.keys.is_empty() || !ui.is_rect_visible(rect) {
		return None;
	}
	let (min, max) = compute_value_range(curve);
	let pos = |tick: f64, value: f64| pos2(layout.x_for_time(tick), rect.bottom() - ((value - min) / (max - min)) as f32 * rect.height());
	let points = curve_points(curve, layout.duration, 40, pos);
	ui.painter().add(Shape::line(points, Stroke::new(1.25, tokens::CURVE_STROKE)));
	let mut hit = None;
	for (index, (&tick, &value)) in curve.keys.iter().zip(&curve.values).enumerate() {
		let center = pos(f64::from(tick), value);
		let resp = ui.interact(Rect::from_center_size(center, vec2(14., 14.)), id.with(("summary", index)), Sense::click_and_drag());
		if resp.secondary_clicked() || resp.context_menu_opened() {
			*menu_key = Some((resp.clone(), index));
		}
		diamond(ui, center, if resp.hovered() { 6. } else { 4.5 }, selected == Some(index));
		if resp.on_hover_text(format!("{tick} tick · {value:.3}")).clicked() {
			hit = Some(index);
		}
	}
	hit
}

#[allow(clippy::too_many_arguments)]
fn draw_curve_controls(
	ui: &mut Ui,
	cx: &mut Cx,
	id: Id,
	rect: Rect,
	document_id: DocumentId,
	document_revision: &str,
	clip_id: ClipId,
	curve: &CurveTrackDetail,
	current_tick: Option<f64>,
	state: &mut TimelineUiState,
) {
	// Keep transport gestures out of the interpolation and key editing controls.
	ui.interact(rect, id.with("controls-background"), Sense::click_and_drag());
	controls::panel_toolbar(ui, id.with("ctrl"), rect, false, |ui| {
		let value_now = current_tick.map(|tick| curve.evaluate(tick));
		if rect.width() > 620.
			&& let Some(value) = value_now
		{
			controls::readout(ui, &format!("{value:.3}"), "-000.000", tokens::FONT_MD, tokens::CURVE_STROKE);
		}

		for (mode, key) in MODES {
			let active = curve.interpolation == mode;
			if controls::compact_button(ui, i18n::tr_key(ui.ctx(), key), active).clicked() && !active {
				cx.commands.push(
					make_commit(
						document_id,
						document_revision,
						clip_id,
						&curve.target,
						vec![CurveEditOperation::SetInterpolation { interpolation: mode }],
					)
					.into(),
				);
			}
		}

		secondary_controls(ui, 340., |ui| {
			let seg_count = curve.keys.len().saturating_sub(1);
			if curve.interpolation == Interpolation::CubicBezier && seg_count > 0 {
				let active_seg = state.selected_curve_segment.get(&id).copied().unwrap_or(0).min(seg_count - 1);
				for (label_key, handles) in [
					(
						"timeline.curve_ease",
						CubicBezierHandles {
							out_tangent: [0.25, 0.1],
							in_tangent: [0.25, 1.0],
						},
					),
					(
						"timeline.curve_ease_in_out",
						CubicBezierHandles {
							out_tangent: [0.42, 0.0],
							in_tangent: [0.58, 1.0],
						},
					),
				] {
					if controls::compact_button(ui, i18n::tr_key(ui.ctx(), label_key), false).clicked() {
						cx.commands.push(
							make_commit(
								document_id,
								document_revision,
								clip_id,
								&curve.target,
								vec![CurveEditOperation::SetSegmentHandles { segment_index: active_seg, handles }],
							)
							.into(),
						);
					}
				}
			}

			if ui
				.add_enabled(current_tick.is_some(), egui::Button::new(i18n::tr_key(ui.ctx(), "timeline.curve_add_key")))
				.on_hover_text(i18n::tr_key(ui.ctx(), "timeline.curve_add_key_tooltip"))
				.clicked() && let (Some(tick), Some(value_now)) = (current_tick.map(|t| t.round() as u32), value_now)
			{
				cx.commands.push(
					make_commit(
						document_id,
						document_revision,
						clip_id,
						&curve.target,
						vec![CurveEditOperation::InsertKeyframe { tick, value: value_now }],
					)
					.into(),
				);
			}

			let selected_key = state.selected_curve_key.get(&id).copied().filter(|&idx| idx < curve.keys.len());
			let can_delete = curve.keys.len() > 1 && selected_key.is_some();
			if ui
				.add_enabled(
					can_delete,
					egui::Button::new(egui::RichText::new(i18n::tr_key(ui.ctx(), "timeline.curve_del_key")).size(tokens::FONT_SM)),
				)
				.on_hover_text(i18n::tr_key(ui.ctx(), "timeline.curve_del_key_tooltip"))
				.clicked() && let Some(key_index) = selected_key
			{
				cx.commands
					.push(make_commit(document_id, document_revision, clip_id, &curve.target, vec![CurveEditOperation::DeleteKeyframe { key_index }]).into());
			}
		});
	});
}

#[allow(clippy::too_many_arguments)]
fn draw_curve_canvas(
	ui: &mut Ui,
	cx: &mut Cx,
	id: Id,
	row_rect: Rect,
	layout: &TrackLayout,
	nested: bool,
	document_id: DocumentId,
	document_revision: &str,
	clip_id: ClipId,
	curve: &CurveTrackDetail,
	current_tick: Option<f64>,
	state: &mut TimelineUiState,
) {
	let header_rect = Rect::from_min_size(row_rect.min, vec2(layout.header_width, row_rect.height()));
	let lane_rect = layout.lane(row_rect);

	// Backgrounds & dividers
	ui.painter().rect_filled(header_rect, egui::CornerRadius::ZERO, tokens::SURFACE_ROW_ALT);
	ui.painter().rect_filled(lane_rect, egui::CornerRadius::ZERO, tokens::SURFACE_CANVAS);
	ui.painter().line_segment(
		[pos2(layout.lane_min_x, row_rect.min.y), pos2(layout.lane_min_x, row_rect.max.y)],
		Stroke::new(tokens::BORDER_WIDTH, tokens::BORDER_STRONG),
	);
	ui.painter().line_segment(
		[pos2(row_rect.min.x, row_rect.max.y), pos2(row_rect.max.x, row_rect.max.y)],
		Stroke::new(tokens::BORDER_WIDTH, tokens::BORDER_STRONG),
	);

	// Keep Y-range locked while actively dragging this curve so the graph doesn't jump under the cursor
	let y_range = state
		.active_curve_drag
		.as_ref()
		.filter(|drag| drag.channel == id)
		.map(|drag| drag.y_range)
		.unwrap_or_else(|| compute_value_range(curve));
	let transform = CurveGraphTransform::new(lane_rect, *layout, y_range);

	// Left gutter: Y-axis value labels & handle telemetry
	let mid_v = (transform.y_min + transform.y_max) * 0.5;
	ui.painter().text(
		pos2(header_rect.max.x - tokens::SPACE_SM, lane_rect.min.y + GRAPH_PAD_Y),
		Align2::RIGHT_CENTER,
		format!("{:.2}", transform.y_max),
		tokens::numerals(tokens::FONT_XS),
		tokens::TEXT_MUTED,
	);
	ui.painter().text(
		pos2(header_rect.max.x - tokens::SPACE_SM, lane_rect.center().y),
		Align2::RIGHT_CENTER,
		format!("{mid_v:.2}"),
		tokens::numerals(tokens::FONT_XS),
		tokens::TEXT_DISABLED,
	);
	ui.painter().text(
		pos2(header_rect.max.x - tokens::SPACE_SM, lane_rect.max.y - GRAPH_PAD_Y),
		Align2::RIGHT_CENTER,
		format!("{:.2}", transform.y_min),
		tokens::numerals(tokens::FONT_XS),
		tokens::TEXT_MUTED,
	);

	ui.painter().text(
		pos2(header_rect.min.x + tokens::SPACE_MD, header_rect.min.y + GRAPH_PAD_Y),
		Align2::LEFT_CENTER,
		format!("{} {}", curve.keys.len(), i18n::tr_key(ui.ctx(), "timeline.curve_keys")),
		tokens::numerals(tokens::FONT_XS),
		tokens::TEXT_MUTED,
	);
	if header_rect.width() > 160.
		&& curve.interpolation == Interpolation::CubicBezier
		&& let Some(active_seg) = state.selected_curve_segment.get(&id).copied().or_else(|| (!curve.handles.is_empty()).then_some(0))
		&& let Some(&[[x1, y1], [x2, y2]]) = curve.handles.get(active_seg)
	{
		ui.painter().text(
			pos2(header_rect.min.x + tokens::SPACE_MD, header_rect.max.y - GRAPH_PAD_Y - 12.),
			Align2::LEFT_CENTER,
			format!("P1 ({x1:.2}, {y1:.2})"),
			tokens::numerals(tokens::FONT_XS),
			tokens::CURVE_HANDLE,
		);
		ui.painter().text(
			pos2(header_rect.min.x + tokens::SPACE_MD, header_rect.max.y - GRAPH_PAD_Y),
			Align2::LEFT_CENTER,
			format!("P2 ({x2:.2}, {y2:.2})"),
			tokens::numerals(tokens::FONT_XS),
			tokens::CURVE_HANDLE,
		);
	}

	// Horizontal value grid & zero baseline
	for frac in [0., 0.25, 0.5, 0.75, 1.] {
		let v = transform.y_min + frac * (transform.y_max - transform.y_min);
		let gy = transform.y_for_value(v);
		ui.painter().line_segment([pos2(lane_rect.min.x, gy), pos2(lane_rect.max.x, gy)], Stroke::new(1., tokens::GRID_LINE));
	}
	if transform.y_min < 0. && transform.y_max > 0. {
		let zero_y = transform.y_for_value(0.);
		ui.painter()
			.line_segment([pos2(lane_rect.min.x, zero_y), pos2(lane_rect.max.x, zero_y)], Stroke::new(1., tokens::GRID_AXIS));
	}

	// Vertical frame grid aligned with timeline ruler
	layout.grid(ui, row_rect);
	playhead(ui, layout, row_rect, current_tick, nested);

	// Sampled continuous curve polyline
	let mut graph_ui = ui.new_child(UiBuilder::new().id_salt(id.with("canvas")).max_rect(row_rect));
	graph_ui.shrink_clip_rect(lane_rect.expand2(vec2(KEY_HIT_RADIUS, 0.)));
	if !curve.keys.is_empty() {
		let pts = curve_points(curve, layout.duration, 96, |tick, value| transform.pos_for(tick, value));
		graph_ui.painter().add(Shape::line(pts, Stroke::new(2., tokens::CURVE_STROKE)));

		// Playhead intersection dot
		if let Some(tick) = current_tick {
			let play_pos = transform.pos_for(tick, curve.evaluate(tick));
			graph_ui.painter().circle_filled(play_pos, 3.5, if nested { tokens::CHILD_PLAYHEAD } else { tokens::PLAYHEAD });
		}
	}

	// Escape cancels any active drag on this curve
	if state
		.active_curve_drag
		.as_ref()
		.is_some_and(|drag| drag.channel == id && (drag.revision != document_revision || ui.input(|i| i.key_pressed(egui::Key::Escape))))
	{
		state.active_curve_drag = None;
		cx.commands.push(
			AnimationMessage::CurveEdit {
				message: CurveEditorMessage::CancelPreview { document_id },
			}
			.into(),
		);
	}

	let selected_key = state.selected_curve_key.get(&id).copied();
	let mut handle_drag = |resp: &egui::Response, kind, operation: &dyn Fn(Pos2) -> CurveEditOperation| {
		if resp.clicked() || resp.drag_started() {
			match kind {
				CurveDragKind::Keyframe { key_index } => select_key(state, id, clip_id, curve, key_index),
				CurveDragKind::InHandle { segment_index } | CurveDragKind::OutHandle { segment_index } => {
					state.selection = Some(TrackSelection::Curve {
						id,
						clip_id,
						target: curve.target.clone(),
					});
					state.selected_curve_segment.insert(id, segment_index);
				}
			}
		}
		if resp.drag_started() {
			state.active_curve_drag = Some(CurveDragSession {
				channel: id,
				revision: document_revision.into(),
				kind,
				y_range: (transform.y_min, transform.y_max),
				last_operation: None,
			});
		}
		let Some(session) = state.active_curve_drag.as_mut().filter(|drag| drag.channel == id && drag.kind == kind) else {
			return;
		};
		if resp.dragged()
			&& let Some(pointer) = resp.interact_pointer_pos()
		{
			let op = operation(pointer);
			session.last_operation = Some(op.clone());
			cx.commands.push(make_preview(document_id, clip_id, &curve.target, op).into());
		}
		if resp.drag_stopped() {
			if let Some(op) = session.last_operation.take() {
				cx.commands.push(make_commit(document_id, &session.revision, clip_id, &curve.target, vec![op]).into());
			}
			state.active_curve_drag = None;
		}
	};

	// Cubic Bezier handles (drawn & interacted before keyframes so keyframes stay clickable when handles collapse)
	if curve.interpolation == Interpolation::CubicBezier {
		for (seg_idx, &pair) in curve.handles.iter().enumerate() {
			let (Some(&t0), Some(&t1), Some(&v0), Some(&v1)) = (curve.keys.get(seg_idx), curve.keys.get(seg_idx + 1), curve.values.get(seg_idx), curve.values.get(seg_idx + 1)) else {
				continue;
			};
			let dt = f64::from(t1.saturating_sub(t0)).max(1.);
			let dv = v1 - v0;
			let p0 = transform.pos_for(f64::from(t0), v0);
			let p3 = transform.pos_for(f64::from(t1), v1);
			let handles = CubicBezierHandles::from_sampler_pair(pair);

			for is_out in [true, false] {
				let tangent = if is_out { handles.out_tangent } else { handles.in_tangent };
				let handle_pos = transform.pos_for(f64::from(t0) + tangent[0] * dt, v0 + tangent[1] * dv);
				let anchor_pos = if is_out { p0 } else { p3 };
				let drag_kind = if is_out {
					CurveDragKind::OutHandle { segment_index: seg_idx }
				} else {
					CurveDragKind::InHandle { segment_index: seg_idx }
				};

				graph_ui.painter().line_segment([anchor_pos, handle_pos], Stroke::new(1.2, tokens::CURVE_TANGENT_LINE));

				let hit_rect = Rect::from_center_size(handle_pos, vec2(HANDLE_HIT_RADIUS * 2., HANDLE_HIT_RADIUS * 2.));
				let resp = graph_ui.interact(hit_rect, id.with(("bez", seg_idx, is_out)), Sense::click_and_drag());
				let is_active = resp.hovered() || resp.dragged();
				let fill = if is_active { tokens::CURVE_HANDLE_ACTIVE } else { tokens::CURVE_HANDLE };
				graph_ui.painter().circle_filled(handle_pos, if is_active { 5. } else { 4. }, fill);
				graph_ui.painter().circle_stroke(handle_pos, if is_active { 5. } else { 4. }, Stroke::new(1., tokens::BORDER_STRONG));

				handle_drag(&resp, drag_kind, &|pointer| {
					let mut handles = handles;
					let new_tick = layout.time_for_x(pointer.x);
					let new_val = transform.value_for_y(pointer.y);
					let hx = ((new_tick - f64::from(t0)) / dt).clamp(0.0, 1.0);
					let hy = if dv.abs() > 1e-6 { (new_val - v0) / dv } else { 0.0 };
					if is_out {
						handles.out_tangent = [hx, hy];
					} else {
						handles.in_tangent = [hx, hy];
					}
					CurveEditOperation::SetSegmentHandles { segment_index: seg_idx, handles }
				});
			}
		}
	}

	// Draggable keyframe diamonds
	let mut menu_key = None;
	for (key_idx, (&tick, &val)) in curve.keys.iter().zip(curve.values.iter()).enumerate() {
		let pos = transform.pos_for(f64::from(tick), val);
		let hit_rect = Rect::from_center_size(pos, vec2(KEY_HIT_RADIUS * 2., KEY_HIT_RADIUS * 2.));
		let resp = graph_ui.interact(hit_rect, id.with(("key", key_idx)), Sense::click_and_drag());
		if resp.secondary_clicked() || resp.context_menu_opened() {
			menu_key = Some((resp.clone(), key_idx));
		}
		let is_selected = selected_key == Some(key_idx);
		let drag_kind = CurveDragKind::Keyframe { key_index: key_idx };
		let is_active = resp.hovered() || resp.dragged() || is_selected;
		diamond(&graph_ui, pos, if is_active { 6. } else { 5. }, is_selected);
		handle_drag(&resp, drag_kind, &|pointer| {
			let min_tick = key_idx.checked_sub(1).map_or(0, |prev| curve.keys[prev].saturating_add(1));
			let max_tick = curve.keys.get(key_idx + 1).map_or(layout.duration, |next| next.saturating_sub(1));
			let tick = layout.tick_for_x(pointer.x, !ui.input(|input| input.modifiers.shift)) as u32;
			let tick = if (min_tick..=max_tick).contains(&tick) {
				tick
			} else {
				(layout.tick_for_x(pointer.x, false) as u32).clamp(min_tick, max_tick)
			};
			CurveEditOperation::MoveKeyframe {
				key_index: key_idx,
				tick,
				value: transform.value_for_y(pointer.y),
			}
		});
	}
	if let Some((response, index)) = menu_key {
		curve_menu(&response, Some(index), cx, id, layout, document_id, document_revision, clip_id, curve, current_tick, state);
	}
}

#[allow(clippy::too_many_arguments)]
fn curve_menu(
	response: &egui::Response,
	key: Option<usize>,
	cx: &mut Cx,
	id: Id,
	layout: &TrackLayout,
	document_id: DocumentId,
	revision: &str,
	clip_id: ClipId,
	curve: &CurveTrackDetail,
	current_tick: Option<f64>,
	state: &mut TimelineUiState,
) {
	if state.active_curve_drag.is_some() || (!response.secondary_clicked() && !response.context_menu_opened()) {
		return;
	}
	let tick = key.map(|index| curve.keys[index]).or_else(|| super::menus::menu_tick(response, layout, current_tick));
	let index = tick.and_then(|tick| curve.keys.binary_search(&tick).ok());
	if response.secondary_clicked() {
		if let Some(index) = index {
			select_key(state, id, clip_id, curve, index);
		} else {
			state.selection = Some(TrackSelection::Curve {
				id,
				clip_id,
				target: curve.target.clone(),
			});
		}
		response.ctx.data_mut(|data| data.insert_temp(response.id.with("revision"), revision.to_owned()));
	}
	super::workflow::context_menu(response, |ui| {
		if ui.data(|data| data.get_temp::<String>(response.id.with("revision"))).as_deref() != Some(revision) {
			ui.close();
			return;
		}
		let locale = i18n::context_locale(ui.ctx());
		let tr = |key| i18n::translate(locale, key);
		let label = display_label(cx, document_id, curve);
		let mut commit = |operation| cx.commands.push(make_commit(document_id, revision, clip_id, &curve.target, vec![operation]).into());
		if let Some(tick) = tick.filter(|&tick| tick <= layout.duration) {
			ui.label(format!("{label} · F{}", tick / layout.ticks_per_frame))
				.on_hover_text(format!("{} · {tick} tick", curve.label));
			if ui.add_enabled(index.is_none(), egui::Button::new(tr("timeline.insert"))).clicked() {
				commit(CurveEditOperation::InsertKeyframe {
					tick,
					value: curve.evaluate(f64::from(tick)),
				});
				ui.close();
			}
			if ui.add_enabled(index.is_some() && curve.keys.len() > 1, egui::Button::new(tr("timeline.delete"))).clicked()
				&& let Some(key_index) = index
			{
				commit(CurveEditOperation::DeleteKeyframe { key_index });
				state.selected_curve_key.remove(&id);
				state.selected_curve_segment.remove(&id);
				ui.close();
			}
			ui.separator();
		}
		for (mode, label) in MODES {
			if ui.selectable_label(mode == curve.interpolation, tr(label)).clicked() {
				if mode != curve.interpolation {
					commit(CurveEditOperation::SetInterpolation { interpolation: mode });
				}
				ui.close();
			}
		}
		ui.separator();
		let expanded = state.expanded_curves.contains(&id);
		if ui.button(tr(if expanded { "timeline.close_curve" } else { "timeline.open_curve" })).clicked() {
			if !state.expanded_curves.remove(&id) {
				state.expanded_curves.insert(id);
				response.scroll_to_me(Some(egui::Align::Min));
			}
			ui.close();
		}
	});
}
