use super::tokens;
use crate::icons::WorkbenchIcon;
use egui::class::HasClasses;
use egui::{Align2, Button, Color32, CornerRadius, FontId, Id, Rect, Response, RichText, Stroke, StrokeKind, Ui, UiBuilder, pos2, vec2};

pub(super) const WORKBENCH: &str = "animation-workbench";

/// Paint a standard panel toolbar background and run `add_contents` in a padded horizontal row.
pub(crate) fn panel_toolbar(ui: &mut Ui, id: Id, rect: Rect, border_top: bool, add_contents: impl FnOnce(&mut Ui)) {
	#[cfg(any(test, debug_assertions))]
	super::prototype::show_if_requested(ui.ctx());
	ui.painter().rect_filled(rect, CornerRadius::ZERO, tokens::SURFACE_TOOLBAR);
	let divider_y = if border_top { rect.min.y } else { rect.max.y };
	ui.painter()
		.line_segment([pos2(rect.min.x, divider_y), pos2(rect.max.x, divider_y)], Stroke::new(tokens::BORDER_WIDTH, tokens::BORDER_STRONG));
	let mut bar = ui.new_child(UiBuilder::new().with_class(WORKBENCH).id_salt(id).max_rect(rect.shrink2(vec2(tokens::SPACE_SM, 3.))));
	style_controls(&mut bar);
	bar.horizontal_centered(|ui| {
		ui.spacing_mut().item_spacing.x = tokens::SPACE_SM;
		add_contents(ui);
	});
}

/// Paint a unified section header bar with muted typography and a subtle bottom border.
pub(crate) fn section_header(ui: &mut Ui, rect: Rect, title: &str) {
	ui.painter().rect_filled(rect, CornerRadius::ZERO, tokens::SURFACE_HEADER);
	ui.painter()
		.line_segment([pos2(rect.min.x, rect.max.y), pos2(rect.max.x, rect.max.y)], Stroke::new(tokens::BORDER_WIDTH, tokens::BORDER_STRONG));
	ui.painter().text(
		pos2(rect.min.x + tokens::SPACE_MD, rect.center().y),
		Align2::LEFT_CENTER,
		title,
		FontId::proportional(tokens::FONT_SM),
		tokens::TEXT_MUTED,
	);
}

/// Paint a unified list row background (supporting selected, synced, hovered, and alternating states).
pub(crate) fn list_row_bg(ui: &mut Ui, rect: Rect, selected: bool, synced: bool, hovered: bool, alt: bool) {
	let bg = if selected {
		tokens::SURFACE_ROW_SELECTED
	} else if hovered {
		tokens::SURFACE_ROW_HOVER
	} else if synced {
		tokens::SURFACE_ROW_SYNCED
	} else if alt {
		tokens::SURFACE_ROW_ALT
	} else {
		tokens::SURFACE_ROW
	};
	ui.painter().rect_filled(rect, CornerRadius::ZERO, bg);
	if selected || synced {
		let accent = if selected { tokens::ACCENT_PRIMARY } else { tokens::SHARED };
		ui.painter().rect_filled(Rect::from_min_size(rect.min, vec2(2., rect.height())), CornerRadius::ZERO, accent);
	}
	ui.painter()
		.line_segment([pos2(rect.min.x, rect.max.y), pos2(rect.max.x, rect.max.y)], Stroke::new(tokens::BORDER_WIDTH, tokens::BORDER_SUBTLE));
}

/// Paint a compact rounded badge with border and centered XS label.
pub(crate) fn badge(ui: &mut Ui, rect: Rect, text: &str, fill: Color32, border: Color32, text_color: Color32) {
	ui.painter().rect_filled(rect, tokens::RADIUS_MD, fill);
	ui.painter().rect_stroke(rect, tokens::RADIUS_MD, Stroke::new(tokens::BORDER_WIDTH, border), StrokeKind::Inside);
	ui.painter().text(rect.center(), Align2::CENTER_CENTER, text, FontId::proportional(tokens::FONT_XS), text_color);
}

/// Compact pill-style toggle/action button using design tokens.
pub(crate) fn compact_button(ui: &mut Ui, label: &str, active: bool) -> Response {
	ui.add(
		Button::new(RichText::new(label).size(tokens::FONT_MD))
			.with_class(WORKBENCH)
			.selected(active)
			.corner_radius(tokens::RADIUS_MD),
	)
}

/// Unified centered empty-state message for panels.
pub(crate) fn empty_state(ui: &mut Ui, rect: Rect, text: &str) {
	let width = (rect.width() - 2. * tokens::SPACE_MD).max(1.);
	let galley = ui.painter().layout(text.into(), FontId::proportional(tokens::FONT_BASE), tokens::TEXT_MUTED, width);
	ui.painter().with_clip_rect(rect).galley(rect.center() - galley.size() * 0.5, galley, tokens::TEXT_MUTED);
}

/// Scope native buttons, text and number fields, drag values and combo boxes to this panel.
pub(crate) fn style_controls(ui: &mut Ui) {
	let style = ui.style_mut();
	style.text_styles.insert(egui::TextStyle::Monospace, tokens::numerals(tokens::FONT_MD));
	style.spacing.button_padding = vec2(tokens::SPACE_SM, 2.);
	style.animation_time = 0.1;
	let visuals = &mut style.visuals;
	visuals.panel_fill = tokens::SURFACE_PANEL;
	visuals.window_fill = tokens::SURFACE_FLOATING;
	visuals.menu_corner_radius = tokens::RADIUS_LG;
	visuals.text_edit_bg_color = Some(tokens::SURFACE_INPUT);
	visuals.extreme_bg_color = tokens::SURFACE_INPUT;
	visuals.selection.bg_fill = tokens::SURFACE_ROW_SELECTED;
	visuals.selection.stroke = Stroke::new(tokens::BORDER_WIDTH, tokens::FOCUS);
	visuals.error_fg_color = tokens::ERROR;
	visuals.warn_fg_color = tokens::WARNING;
	let widgets = &mut visuals.widgets;
	widgets.noninteractive.fg_stroke.color = tokens::TEXT_SECONDARY;
	widgets.noninteractive.bg_stroke.color = tokens::BORDER_SUBTLE;
	for (state, fill, border) in [
		(&mut widgets.inactive, tokens::SURFACE_PANEL, tokens::GRID_AXIS),
		(&mut widgets.hovered, tokens::SURFACE_ROW_HOVER, tokens::TEXT_MUTED),
		(&mut widgets.active, tokens::SURFACE_ROW_PRESSED, tokens::FOCUS),
		(&mut widgets.open, tokens::SURFACE_ROW_SELECTED, tokens::FOCUS),
	] {
		state.corner_radius = tokens::RADIUS_MD;
		state.bg_fill = fill;
		state.weak_bg_fill = fill;
		state.fg_stroke.color = tokens::TEXT_PRIMARY;
		state.bg_stroke = Stroke::new(tokens::BORDER_WIDTH, border);
		state.expansion = 0.;
	}
}

/// Right-align in a field sized for the largest formatted value, including signs and units.
/// Values wider than the reservation still expand instead of losing significant digits.
pub(crate) fn readout(ui: &mut Ui, value: &str, capacity: &str, size: f32, color: Color32) -> Response {
	let font = tokens::numerals(size);
	let reserve = ui.painter().layout_no_wrap(capacity.into(), font.clone(), color).size();
	let galley = ui.painter().layout_no_wrap(value.into(), font, color);
	let (rect, response) = ui.allocate_exact_size(reserve.max(galley.size()), egui::Sense::hover());
	let origin = Align2::RIGHT_CENTER.anchor_size(rect.right_center(), galley.size()).min;
	ui.painter().galley(origin, galley, color);
	response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, ui.is_enabled(), value));
	response
}

/// State is read from the same response used for activation (including keyboard focus).
pub(crate) fn icon_button(ui: &mut Ui, icon: WorkbenchIcon, label: &str, selected: bool) -> Response {
	let (rect, response) = ui.allocate_exact_size(egui::Vec2::splat(tokens::BUTTON_SIZE), egui::Sense::click());
	response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), selected, label));
	let (fill, foreground) = if !ui.is_enabled() {
		(Color32::TRANSPARENT, tokens::TEXT_DISABLED)
	} else if response.is_pointer_button_down_on() {
		(tokens::SURFACE_ROW_PRESSED, tokens::TEXT_PRIMARY)
	} else if response.hovered() {
		(tokens::SURFACE_ROW_HOVER, tokens::TEXT_PRIMARY)
	} else if selected {
		(tokens::SURFACE_ROW_SELECTED, tokens::ACCENT_PRIMARY)
	} else {
		(Color32::TRANSPARENT, tokens::TEXT_SECONDARY)
	};
	ui.painter().rect_filled(rect, tokens::RADIUS_MD, fill);
	if response.has_focus() || selected {
		let width = if response.has_focus() { 2. } else { tokens::BORDER_WIDTH };
		ui.painter().rect_stroke(rect, tokens::RADIUS_MD, Stroke::new(width, tokens::FOCUS), StrokeKind::Inside);
	}
	icon.paint(ui, rect.center(), foreground);
	response.on_hover_text(label)
}

/// A softly tinted, text-sized badge for semantic states. Wrap long names in the containing row.
pub(crate) fn status(ui: &mut Ui, label: &str, color: Color32) {
	egui::Frame::new()
		.fill(super::with_alpha(color, 0.12))
		.corner_radius(tokens::RADIUS_MD)
		.inner_margin(egui::Margin::symmetric(6, 2))
		.show(ui, |ui| {
			ui.label(RichText::new(label).size(tokens::FONT_MD).color(color));
		});
}

pub(crate) fn group(ui: &mut Ui, surface: Color32, contents: impl FnOnce(&mut Ui)) {
	egui::Frame::new().inner_margin(tokens::SPACE_MD).fill(surface).show(ui, |ui| {
		ui.set_min_width(ui.available_width());
		ui.spacing_mut().item_spacing = vec2(tokens::SPACE_MD, tokens::SPACE_XS);
		contents(ui);
	});
}

/// Grow a selectable row to fit the name, reserving the trailing status before wrapping.
pub(crate) fn list_row(ui: &mut Ui, icon: WorkbenchIcon, name: &str, badge: &str, selected: bool, color: Color32) -> Response {
	let text = ui.painter().layout_no_wrap(badge.into(), FontId::proportional(tokens::FONT_MD), color);
	let width = ui.available_width();
	let label = ui
		.painter()
		.layout(name.into(), FontId::proportional(tokens::FONT_BASE), tokens::TEXT_PRIMARY, (width - 48. - text.size().x).max(1.));
	let height = (label.size().y + tokens::SPACE_MD).max(tokens::BUTTON_SIZE);
	let (rect, response) = ui.allocate_exact_size(vec2(width, height), egui::Sense::click());
	response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), selected, name));
	list_row_bg(ui, rect, selected, false, response.hovered(), false);
	if response.has_focus() {
		ui.painter().rect_stroke(rect, tokens::RADIUS_MD, Stroke::new(1., tokens::FOCUS), egui::StrokeKind::Inside);
	}
	icon.paint(ui, rect.left_center() + vec2(tokens::SPACE_XL, 0.), color);
	ui.painter().galley(rect.left_center() + vec2(30., -label.size().y / 2.), label, tokens::TEXT_PRIMARY);
	ui.painter().galley(rect.right_center() - vec2(text.size().x + tokens::SPACE_MD, text.size().y / 2.), text, color);
	response
}
