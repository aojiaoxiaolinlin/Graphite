use super::{TimelineUiState, TrackLayout};
use crate::components::editor::Cx;
use crate::i18n;
use crate::theme::{controls, tokens};
use egui::{Align2, FontId, Id, Pos2, Rect, Sense, Shape, Stroke, Ui, UiBuilder, pos2, vec2};
use graphite_editor::messages::animation::AnimationMessage;
use graphite_editor::messages::animation::contract::{CubicBezierHandles, CurveEditCommit, CurveEditOperation, CurveEditPreview, CurveEditorMessage, EditTransactionHeader};
use graphite_editor::messages::animation::panel::{ClipId, CurveTrackDetail, Interpolation, Target};
use graphite_editor::messages::portfolio::document::utility_types::misc::DocumentId;

const GRAPH_PAD_Y: f32 = 12.;
const HANDLE_HIT_RADIUS: f32 = 8.;
const KEY_HIT_RADIUS: f32 = 7.;

#[derive(Clone)]
pub(super) struct CurveDragSession {
	pub clip_id: ClipId,
	pub target: Target,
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
	pub duration: f64,
	pub y_min: f64,
	pub y_max: f64,
}

impl CurveGraphTransform {
	pub(super) fn new(lane_rect: Rect, duration: u32, y_range: (f64, f64)) -> Self {
		let (mut y_min, mut y_max) = y_range;
		if !y_min.is_finite() || !y_max.is_finite() || (y_max - y_min).abs() < 1e-6 {
			let center = if y_min.is_finite() { y_min } else { 0. };
			y_min = center - 0.5;
			y_max = center + 0.5;
		}
		Self {
			lane_rect,
			duration: f64::from(duration.max(1)),
			y_min,
			y_max,
		}
	}

	pub(super) fn x_for_tick(&self, tick: f64) -> f32 {
		let frac = (tick / self.duration).clamp(0., 1.) as f32;
		self.lane_rect.min.x + frac * self.lane_rect.width()
	}

	pub(super) fn tick_for_x(&self, x: f32) -> f64 {
		let frac = ((x - self.lane_rect.min.x) / self.lane_rect.width().max(1.)).clamp(0., 1.) as f64;
		frac * self.duration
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
		pos2(self.x_for_tick(tick), self.y_for_value(value))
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
	current_tick: u64,
	indent: usize,
	state: &mut TimelineUiState,
) -> f32 {
	let curve_key = (clip_id, curve.target.clone());
	let expanded = state.expanded_curves.contains(&curve_key);

	// 1. Summary track row with expand toggle, interpolation badge, and mini sparkline
	let row_rect = Rect::from_min_size(pos2(origin_x, y), vec2(width, tokens::ROW_HEIGHT));
	let header_rect = Rect::from_min_size(row_rect.min, vec2(layout.header_width, row_rect.height()));
	let header_resp = ui.interact(header_rect, id.with("hdr"), Sense::click());
	controls::list_row_bg(ui, row_rect, expanded, false, header_resp.hovered(), false);

	let indent_x = origin_x + tokens::SPACE_MD + (indent as f32 * tokens::INDENT_STEP);
	let arrow = if expanded { "v" } else { ">" };
	ui.painter().text(
		pos2(indent_x + 4., row_rect.center().y),
		Align2::CENTER_CENTER,
		arrow,
		FontId::proportional(tokens::FONT_SM),
		tokens::TEXT_MUTED,
	);
	ui.painter().text(
		pos2(indent_x + 14., row_rect.center().y),
		Align2::LEFT_CENTER,
		&curve.label,
		FontId::proportional(tokens::FONT_SM),
		if expanded { tokens::TEXT_PRIMARY } else { tokens::TEXT_SECONDARY },
	);

	// Interpolation badge on right edge of header
	let badge_text = interpolation_short_label(ui.ctx(), curve.interpolation);
	let badge_w = 46.;
	let badge_rect = Rect::from_min_max(
		pos2((header_rect.max.x - badge_w - tokens::SPACE_XS).max(indent_x + 60.), row_rect.min.y + 4.),
		pos2(header_rect.max.x - tokens::SPACE_XS, row_rect.max.y - 4.),
	);
	controls::badge(ui, badge_rect, badge_text, tokens::BADGE_CURVE_BG, tokens::ACCENT_PRIMARY, tokens::CURVE_STROKE);

	ui.painter().line_segment(
		[pos2(layout.lane_min_x, row_rect.min.y), pos2(layout.lane_min_x, row_rect.max.y)],
		Stroke::new(tokens::BORDER_WIDTH, tokens::BORDER_STRONG),
	);

	// Mini sparkline preview in the collapsed/summary lane
	let lane_rect = Rect::from_min_max(pos2(layout.lane_min_x, row_rect.min.y + 3.), pos2(row_rect.max.x, row_rect.max.y - 3.));
	draw_sparkline(ui, lane_rect, layout.duration, curve);

	if header_resp.clicked() {
		if expanded {
			state.expanded_curves.remove(&curve_key);
		} else {
			state.expanded_curves.insert(curve_key.clone());
		}
	}

	y += tokens::ROW_HEIGHT;

	if !expanded {
		return y;
	}

	// Build effective curve with any active local drag preview applied for instant feedback
	let effective_curve = state
		.active_curve_drag
		.as_ref()
		.filter(|drag| drag.clip_id == clip_id && drag.target == curve.target)
		.and_then(|drag| drag.last_operation.as_ref())
		.map(|op| apply_local_preview(curve, op));
	let display_curve = effective_curve.as_ref().unwrap_or(curve);

	// 2. Curve control strip (interpolation mode switcher, easing presets, keyframe add/delete)
	let control_rect = Rect::from_min_size(pos2(origin_x, y), vec2(width, tokens::CURVE_CONTROL_HEIGHT));
	draw_curve_controls(
		ui,
		cx,
		id.with("ctrl"),
		control_rect,
		document_id,
		document_revision,
		clip_id,
		display_curve,
		current_tick,
		state,
	);
	y += tokens::CURVE_CONTROL_HEIGHT;

	// 3. Interactive curve graph canvas
	let graph_row_rect = Rect::from_min_size(pos2(origin_x, y), vec2(width, tokens::CURVE_GRAPH_HEIGHT));
	draw_curve_canvas(
		ui,
		cx,
		id.with("canvas"),
		graph_row_rect,
		layout,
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

fn draw_sparkline(ui: &mut Ui, rect: Rect, duration: u32, curve: &CurveTrackDetail) {
	if curve.keys.is_empty() || rect.width() <= 2. {
		return;
	}
	let (y_min, y_max) = compute_value_range(curve);
	let span = (y_max - y_min).max(1e-6);
	let steps = 40usize;
	let mut points = Vec::with_capacity(steps + 1);
	for i in 0..=steps {
		let frac = i as f64 / steps as f64;
		let tick = frac * f64::from(duration.max(1));
		let val = curve.evaluate(tick);
		let x = rect.min.x + (frac as f32) * rect.width();
		let y = rect.max.y - (((val - y_min) / span) as f32).clamp(0., 1.) * rect.height();
		points.push(pos2(x, y));
	}
	ui.painter().add(Shape::line(points, Stroke::new(1.25, tokens::CURVE_STROKE)));
	for (&tick, &val) in curve.keys.iter().zip(curve.values.iter()) {
		let frac = (f64::from(tick) / f64::from(duration.max(1))).clamp(0., 1.) as f32;
		let x = rect.min.x + frac * rect.width();
		let y = rect.max.y - (((val - y_min) / span) as f32).clamp(0., 1.) * rect.height();
		ui.painter().circle_filled(pos2(x, y), 2.5, tokens::CURVE_KEY);
	}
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
	current_tick: u64,
	state: &mut TimelineUiState,
) {
	controls::panel_toolbar(ui, id, rect, false, |ui| {
		let value_now = curve.evaluate(current_tick as f64);
		ui.label(egui::RichText::new(format!("{} = {value_now:.3}", curve.label)).size(tokens::FONT_SM).color(tokens::TEXT_SECONDARY));

		for (mode, key) in [
			(Interpolation::Hold, "timeline.curve_hold"),
			(Interpolation::Linear, "timeline.curve_linear"),
			(Interpolation::CubicBezier, "timeline.curve_cubic_bezier"),
		] {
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

		let curve_key = (clip_id, curve.target.clone());
		let seg_count = curve.keys.len().saturating_sub(1);
		if curve.interpolation == Interpolation::CubicBezier && seg_count > 0 {
			let active_seg = state.selected_curve_segment.get(&curve_key).copied().unwrap_or(0).min(seg_count - 1);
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
							vec![CurveEditOperation::SetSegmentHandles {
								segment_index: active_seg,
								handles,
							}],
						)
						.into(),
					);
				}
			}
		}

		if controls::compact_button(ui, i18n::tr_key(ui.ctx(), "timeline.curve_add_key"), false)
			.on_hover_text(i18n::tr_key(ui.ctx(), "timeline.curve_add_key_tooltip"))
			.clicked()
			&& let Ok(tick) = u32::try_from(current_tick)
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

		let selected_key = state.selected_curve_key.get(&curve_key).copied().filter(|&idx| idx < curve.keys.len());
		let can_delete = curve.keys.len() > 1 && selected_key.is_some();
		if ui
			.add_enabled(
				can_delete,
				egui::Button::new(egui::RichText::new(i18n::tr_key(ui.ctx(), "timeline.curve_del_key")).size(tokens::FONT_SM)),
			)
			.on_hover_text(i18n::tr_key(ui.ctx(), "timeline.curve_del_key_tooltip"))
			.clicked()
			&& let Some(key_index) = selected_key
		{
			cx.commands.push(
				make_commit(
					document_id,
					document_revision,
					clip_id,
					&curve.target,
					vec![CurveEditOperation::DeleteKeyframe { key_index }],
				)
				.into(),
			);
		}
	});
}

#[allow(clippy::too_many_arguments)]
fn draw_curve_canvas(
	ui: &mut Ui,
	cx: &mut Cx,
	id: Id,
	row_rect: Rect,
	layout: &TrackLayout,
	document_id: DocumentId,
	document_revision: &str,
	clip_id: ClipId,
	curve: &CurveTrackDetail,
	current_tick: u64,
	state: &mut TimelineUiState,
) {
	let header_rect = Rect::from_min_size(row_rect.min, vec2(layout.header_width, row_rect.height()));
	let lane_rect = Rect::from_min_max(pos2(layout.lane_min_x, row_rect.min.y), row_rect.max);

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
		.filter(|drag| drag.clip_id == clip_id && drag.target == curve.target)
		.map(|drag| drag.y_range)
		.unwrap_or_else(|| compute_value_range(curve));
	let transform = CurveGraphTransform::new(lane_rect, layout.duration, y_range);

	// Left gutter: Y-axis value labels & handle telemetry
	let mid_v = (transform.y_min + transform.y_max) * 0.5;
	ui.painter().text(
		pos2(header_rect.max.x - tokens::SPACE_SM, lane_rect.min.y + GRAPH_PAD_Y),
		Align2::RIGHT_CENTER,
		format!("{:.2}", transform.y_max),
		FontId::proportional(tokens::FONT_XS),
		tokens::TEXT_MUTED,
	);
	ui.painter().text(
		pos2(header_rect.max.x - tokens::SPACE_SM, lane_rect.center().y),
		Align2::RIGHT_CENTER,
		format!("{mid_v:.2}"),
		FontId::proportional(tokens::FONT_XS),
		tokens::TEXT_DISABLED,
	);
	ui.painter().text(
		pos2(header_rect.max.x - tokens::SPACE_SM, lane_rect.max.y - GRAPH_PAD_Y),
		Align2::RIGHT_CENTER,
		format!("{:.2}", transform.y_min),
		FontId::proportional(tokens::FONT_XS),
		tokens::TEXT_MUTED,
	);

	let curve_key = (clip_id, curve.target.clone());
	ui.painter().text(
		pos2(header_rect.min.x + tokens::SPACE_MD, header_rect.min.y + GRAPH_PAD_Y),
		Align2::LEFT_CENTER,
		format!("{} {}", curve.keys.len(), i18n::tr_key(ui.ctx(), "timeline.curve_keys")),
		FontId::proportional(tokens::FONT_XS),
		tokens::TEXT_MUTED,
	);
	if curve.interpolation == Interpolation::CubicBezier
		&& let Some(active_seg) = state
			.selected_curve_segment
			.get(&curve_key)
			.copied()
			.or_else(|| (!curve.handles.is_empty()).then_some(0))
		&& let Some(&[[x1, y1], [x2, y2]]) = curve.handles.get(active_seg)
	{
		ui.painter().text(
			pos2(header_rect.min.x + tokens::SPACE_MD, header_rect.max.y - GRAPH_PAD_Y - 12.),
			Align2::LEFT_CENTER,
			format!("P1 ({x1:.2}, {y1:.2})"),
			FontId::proportional(tokens::FONT_XS),
			tokens::CURVE_HANDLE,
		);
		ui.painter().text(
			pos2(header_rect.min.x + tokens::SPACE_MD, header_rect.max.y - GRAPH_PAD_Y),
			Align2::LEFT_CENTER,
			format!("P2 ({x2:.2}, {y2:.2})"),
			FontId::proportional(tokens::FONT_XS),
			tokens::CURVE_HANDLE,
		);
	}

	// Horizontal value grid & zero baseline
	for frac in [0., 0.25, 0.5, 0.75, 1.] {
		let v = transform.y_min + frac * (transform.y_max - transform.y_min);
		let gy = transform.y_for_value(v);
		ui.painter()
			.line_segment([pos2(lane_rect.min.x, gy), pos2(lane_rect.max.x, gy)], Stroke::new(1., tokens::GRID_LINE));
	}
	if transform.y_min < 0. && transform.y_max > 0. {
		let zero_y = transform.y_for_value(0.);
		ui.painter()
			.line_segment([pos2(lane_rect.min.x, zero_y), pos2(lane_rect.max.x, zero_y)], Stroke::new(1., tokens::GRID_AXIS));
	}

	// Vertical frame grid aligned with timeline ruler
	let total_frames = (layout.duration / layout.ticks_per_frame).max(1);
	let frame_step = ((total_frames as f32 / (layout.lane_width / 48.).max(1.)).ceil() as u32).max(1);
	for frame in (0..=total_frames).step_by(frame_step as usize) {
		let tick = f64::from(frame) * f64::from(layout.ticks_per_frame);
		let gx = transform.x_for_tick(tick);
		ui.painter()
			.line_segment([pos2(gx, lane_rect.min.y), pos2(gx, lane_rect.max.y)], Stroke::new(1., tokens::GRID_LINE));
	}

	// Sampled continuous curve polyline
	let mut graph_ui = ui.new_child(UiBuilder::new().id_salt(id).max_rect(lane_rect));
	graph_ui.shrink_clip_rect(lane_rect);
	if !curve.keys.is_empty() {
		let samples = 96usize;
		let mut pts = Vec::with_capacity(samples + 1);
		for i in 0..=samples {
			let tick = (i as f64 / samples as f64) * transform.duration;
			pts.push(transform.pos_for(tick, curve.evaluate(tick)));
		}
		graph_ui.painter().add(Shape::line(pts, Stroke::new(2., tokens::CURVE_STROKE)));

		// Playhead intersection dot
		let play_val = curve.evaluate(current_tick as f64);
		let play_pos = transform.pos_for(current_tick as f64, play_val);
		graph_ui.painter().circle_filled(play_pos, 3.5, tokens::PLAYHEAD);
	}

	// Escape cancels any active drag on this curve
	if ui.input(|i| i.key_pressed(egui::Key::Escape))
		&& state
			.active_curve_drag
			.as_ref()
			.is_some_and(|drag| drag.clip_id == clip_id && drag.target == curve.target)
	{
		state.active_curve_drag = None;
		cx.commands.push(
			AnimationMessage::CurveEdit {
				message: CurveEditorMessage::CancelPreview { document_id },
			}
			.into(),
		);
	}

	// Cubic Bezier handles (drawn & interacted before keyframes so keyframes stay clickable when handles collapse)
	if curve.interpolation == Interpolation::CubicBezier {
		for (seg_idx, &pair) in curve.handles.iter().enumerate() {
			let (Some(&t0), Some(&t1), Some(&v0), Some(&v1)) = (
				curve.keys.get(seg_idx),
				curve.keys.get(seg_idx + 1),
				curve.values.get(seg_idx),
				curve.values.get(seg_idx + 1),
			) else {
				continue;
			};
			let dt = f64::from(t1.saturating_sub(t0)).max(1.);
			let dv = v1 - v0;
			let p0 = transform.pos_for(f64::from(t0), v0);
			let p3 = transform.pos_for(f64::from(t1), v1);
			let mut handles = CubicBezierHandles::from_sampler_pair(pair);

			for is_out in [true, false] {
				let tangent = if is_out { handles.out_tangent } else { handles.in_tangent };
				let handle_pos = transform.pos_for(f64::from(t0) + tangent[0] * dt, v0 + tangent[1] * dv);
				let anchor_pos = if is_out { p0 } else { p3 };
				let drag_kind = if is_out {
					CurveDragKind::OutHandle { segment_index: seg_idx }
				} else {
					CurveDragKind::InHandle { segment_index: seg_idx }
				};

				graph_ui
					.painter()
					.line_segment([anchor_pos, handle_pos], Stroke::new(1.2, tokens::CURVE_TANGENT_LINE));

				let hit_rect = Rect::from_center_size(handle_pos, vec2(HANDLE_HIT_RADIUS * 2., HANDLE_HIT_RADIUS * 2.));
				let resp = graph_ui.interact(hit_rect, id.with(("bez", seg_idx, is_out)), Sense::click_and_drag());
				let is_active = resp.hovered()
					|| resp.dragged()
					|| state
						.active_curve_drag
						.as_ref()
						.is_some_and(|d| d.clip_id == clip_id && d.target == curve.target && d.kind == drag_kind);
				let fill = if is_active { tokens::CURVE_HANDLE_ACTIVE } else { tokens::CURVE_HANDLE };
				graph_ui.painter().circle_filled(handle_pos, if is_active { 5. } else { 4. }, fill);
				graph_ui.painter().circle_stroke(handle_pos, if is_active { 5. } else { 4. }, Stroke::new(1., tokens::BORDER_STRONG));

				if resp.clicked() || resp.drag_started() {
					state.selected_curve_segment.insert(curve_key.clone(), seg_idx);
				}
				if resp.drag_started() {
					state.active_curve_drag = Some(CurveDragSession {
						clip_id,
						target: curve.target.clone(),
						kind: drag_kind,
						y_range: (transform.y_min, transform.y_max),
						last_operation: None,
					});
				}
				if resp.dragged()
					&& let Some(pointer) = resp.interact_pointer_pos()
				{
					let new_tick = transform.tick_for_x(pointer.x);
					let new_val = transform.value_for_y(pointer.y);
					let hx = ((new_tick - f64::from(t0)) / dt).clamp(0.0, 1.0);
					let hy = if dv.abs() > 1e-6 { (new_val - v0) / dv } else { 0.0 };
					if is_out {
						handles.out_tangent = [hx, hy];
					} else {
						handles.in_tangent = [hx, hy];
					}
					let op = CurveEditOperation::SetSegmentHandles {
						segment_index: seg_idx,
						handles,
					};
					if let Some(session) = state.active_curve_drag.as_mut() {
						session.last_operation = Some(op.clone());
					}
					cx.commands.push(make_preview(document_id, clip_id, &curve.target, op).into());
				}
				if resp.drag_stopped() {
					let op = state
						.active_curve_drag
						.take()
						.and_then(|session| session.last_operation);
					if let Some(op) = op {
						cx.commands.push(make_commit(document_id, document_revision, clip_id, &curve.target, vec![op]).into());
					}
				}
			}
		}
	}

	// Draggable keyframe diamonds
	let selected_key = state.selected_curve_key.get(&curve_key).copied();
	for (key_idx, (&tick, &val)) in curve.keys.iter().zip(curve.values.iter()).enumerate() {
		let pos = transform.pos_for(f64::from(tick), val);
		let hit_rect = Rect::from_center_size(pos, vec2(KEY_HIT_RADIUS * 2., KEY_HIT_RADIUS * 2.));
		let resp = graph_ui.interact(hit_rect, id.with(("key", key_idx)), Sense::click_and_drag());
		let is_selected = selected_key == Some(key_idx);
		let drag_kind = CurveDragKind::Keyframe { key_index: key_idx };
		let is_active = resp.hovered()
			|| resp.dragged()
			|| is_selected
			|| state
				.active_curve_drag
				.as_ref()
				.is_some_and(|d| d.clip_id == clip_id && d.target == curve.target && d.kind == drag_kind);

		let r = if is_active { 5. } else { 4. };
		let diamond = vec![pos2(pos.x, pos.y - r), pos2(pos.x + r, pos.y), pos2(pos.x, pos.y + r), pos2(pos.x - r, pos.y)];
		let fill = if is_selected { tokens::CURVE_KEY_SELECTED } else { tokens::CURVE_KEY };
		graph_ui
			.painter()
			.add(Shape::convex_polygon(diamond, fill, Stroke::new(1., tokens::BORDER_STRONG)));

		if resp.clicked() || resp.drag_started() {
			state.selected_curve_key.insert(curve_key.clone(), key_idx);
			if key_idx < curve.keys.len().saturating_sub(1) {
				state.selected_curve_segment.insert(curve_key.clone(), key_idx);
			}
		}
		if resp.drag_started() {
			state.active_curve_drag = Some(CurveDragSession {
				clip_id,
				target: curve.target.clone(),
				kind: drag_kind,
				y_range: (transform.y_min, transform.y_max),
				last_operation: None,
			});
		}
		if resp.dragged()
			&& let Some(pointer) = resp.interact_pointer_pos()
		{
			let min_tick = key_idx.checked_sub(1).map_or(0, |prev| curve.keys[prev].saturating_add(1));
			let max_tick = curve
				.keys
				.get(key_idx + 1)
				.map_or(layout.duration, |next| next.saturating_sub(1));
			let raw_tick = transform.tick_for_x(pointer.x).round() as u32;
			let snapped_tick = if !ui.input(|i| i.modifiers.shift) && layout.ticks_per_frame > 1 {
				let step = layout.ticks_per_frame;
				let frame_tick = ((raw_tick + step / 2) / step).saturating_mul(step);
				if frame_tick >= min_tick && frame_tick <= max_tick {
					frame_tick
				} else {
					raw_tick.clamp(min_tick, max_tick)
				}
			} else {
				raw_tick.clamp(min_tick, max_tick)
			};
			let new_val = transform.value_for_y(pointer.y);
			let op = CurveEditOperation::MoveKeyframe {
				key_index: key_idx,
				tick: snapped_tick,
				value: new_val,
			};
			if let Some(session) = state.active_curve_drag.as_mut() {
				session.last_operation = Some(op.clone());
			}
			cx.commands.push(make_preview(document_id, clip_id, &curve.target, op).into());
		}
		if resp.drag_stopped() {
			let op = state
				.active_curve_drag
				.take()
				.and_then(|session| session.last_operation);
			if let Some(op) = op {
				cx.commands.push(make_commit(document_id, document_revision, clip_id, &curve.target, vec![op]).into());
			}
		}
	}
}
