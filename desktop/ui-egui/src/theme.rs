use crate::components::floating_menus::{color_picker, dialog, eyedropper_preview, menu_list, tooltip};
use crate::components::layout::{floating_menu, scrollbar};
use crate::components::panels::{collaboration, data, document, history, inspector, layers, welcome};
use crate::components::views::{graph, remote_cursor};
use crate::components::widgets::buttons::{breadcrumb_trail_buttons, icon_button, image_button, parameter_chain_toggle, parameter_expose_button, popover_button, ribbon_button, text_button};
use crate::components::widgets::inputs::{
	checkbox_input, color_comparison_input, color_input, color_presets_input, corner_radius_input, dropdown_input, field_input, math_expression_input, number_input, radio_input,
	reference_point_input, ruler_input, scrollbar_input, slider_input, transfer_curve_input, visual_color_pickers_input, working_colors_input,
};
use crate::components::widgets::labels::{icon_label, image_label, progress_bar, separator, shortcut_label, text_label};
use crate::components::widgets::{node_section, widget_table};
use crate::components::window::{main_window, panel, panel_subdivision, status_bar, title_bar};
use egui::class::Classes;
use egui::theme::StyleProvider;
use egui::widget_style::{StyleArgs, WidgetState, WidgetStyle};
use egui::{Context, Id, Ui};
use epaint::{Color32, FontFamily, FontId};
use graphite_editor::messages::portfolio::document::node_graph::utility_types::FrontendGraphDataType;

#[cfg(any(test, debug_assertions))]
mod prototype;

pub(crate) const COLOR_0_BLACK: Color32 = Color32::from_gray(0x00);
pub(crate) const COLOR_1_NEARBLACK: Color32 = Color32::from_gray(0x11);
pub(crate) const COLOR_2_MILDBLACK: Color32 = Color32::from_gray(0x22);
pub(crate) const COLOR_3_DARKGRAY: Color32 = Color32::from_gray(0x33);
pub(crate) const COLOR_4_DIMGRAY: Color32 = Color32::from_gray(0x44);
pub(crate) const COLOR_5_DULLGRAY: Color32 = Color32::from_gray(0x55);
pub(crate) const COLOR_6_LOWERGRAY: Color32 = Color32::from_gray(0x66);
pub(crate) const COLOR_8_UPPERGRAY: Color32 = Color32::from_gray(0x88);
pub(crate) const COLOR_A_SOFTGRAY: Color32 = Color32::from_gray(0xaa);
pub(crate) const COLOR_B_LIGHTGRAY: Color32 = Color32::from_gray(0xbb);
pub(crate) const COLOR_C_BRIGHTGRAY: Color32 = Color32::from_gray(0xcc);
pub(crate) const COLOR_E_NEARWHITE: Color32 = Color32::from_gray(0xee);
pub(crate) const COLOR_F_WHITE: Color32 = Color32::from_gray(0xff);
pub(crate) const COLOR_ERROR_RED: Color32 = Color32::from_rgb(0xd6, 0x53, 0x6e);
pub(crate) const COLOR_WARNING_YELLOW: Color32 = Color32::from_rgb(0xd5, 0xaa, 0x43);
pub(crate) const COLOR_SESSION_GREEN: Color32 = Color32::from_rgb(0x4f, 0x9a, 0x60);
pub(crate) const COLOR_OVERLAY_BLUE: Color32 = Color32::from_rgb(0x00, 0xa8, 0xff);

/// Shared design tokens for desktop panels (Timeline, Curve Editor, Symbol Library, etc.).
#[allow(dead_code)]
pub(crate) mod tokens {
	use super::*;
	use egui::CornerRadius;

	// Spacing scale
	pub(crate) const SPACE_XS: f32 = 4.;
	pub(crate) const SPACE_SM: f32 = 6.;
	pub(crate) const SPACE_MD: f32 = 8.;
	pub(crate) const SPACE_LG: f32 = 12.;
	pub(crate) const SPACE_XL: f32 = 16.;
	pub(crate) const INDENT_STEP: f32 = 16.;
	pub(crate) const ICON_SIZE: f32 = 16.;
	pub(crate) const BUTTON_SIZE: f32 = 28.;

	// Standard panel bar & row heights
	pub(crate) const TOOLBAR_HEIGHT: f32 = 28.;
	pub(crate) const SECTION_HEADER_HEIGHT: f32 = 22.;
	pub(crate) const RULER_HEIGHT: f32 = 30.;
	pub(crate) const ROW_HEIGHT: f32 = 24.;
	pub(crate) const LIST_ROW_HEIGHT: f32 = 26.;
	pub(crate) const SUB_RULER_HEIGHT: f32 = 18.;
	pub(crate) const CURVE_CONTROL_HEIGHT: f32 = 26.;
	pub(crate) const CURVE_GRAPH_HEIGHT: f32 = 116.;

	// Typography scale
	pub(crate) const FONT_XS: f32 = 10.;
	pub(crate) const FONT_SM: f32 = 11.;
	pub(crate) const FONT_MD: f32 = 12.;
	pub(crate) const FONT_BASE: f32 = FONT_SIZE;
	pub(crate) const FONT_EMPHASIS: f32 = 16.;

	/// Frames, ticks, percentages and scalar values. Source Code Pro shares the system CJK fallback.
	pub(crate) const fn numerals(size: f32) -> FontId {
		FontId::monospace(size)
	}

	// Radii & borders
	pub(crate) const RADIUS_SM: CornerRadius = CornerRadius::same(3);
	pub(crate) const RADIUS_MD: CornerRadius = CornerRadius::same(4);
	pub(crate) const RADIUS_LG: CornerRadius = CornerRadius::same(6);
	pub(crate) const BORDER_WIDTH: f32 = 1.;

	// Surface hierarchy, from window gutters to floating menus.
	pub(crate) const SURFACE_WINDOW: Color32 = Color32::from_rgb(17, 19, 24);
	pub(crate) const SURFACE_INPUT: Color32 = Color32::from_rgb(22, 25, 32);
	pub(crate) const SURFACE_CANVAS: Color32 = Color32::from_rgb(26, 29, 36);
	pub(crate) const SURFACE_PANEL: Color32 = Color32::from_rgb(31, 35, 43);
	pub(crate) const SURFACE_TOOLBAR: Color32 = Color32::from_rgb(38, 43, 53);
	pub(crate) const SURFACE_HEADER: Color32 = Color32::from_rgb(35, 40, 49);
	pub(crate) const SURFACE_FLOATING: Color32 = Color32::from_rgb(46, 52, 64);
	pub(crate) const SURFACE_ROW: Color32 = SURFACE_PANEL;
	pub(crate) const SURFACE_ROW_ALT: Color32 = Color32::from_rgb(34, 38, 47);
	pub(crate) const SURFACE_ROW_HOVER: Color32 = Color32::from_rgb(52, 60, 74);
	pub(crate) const SURFACE_ROW_PRESSED: Color32 = Color32::from_rgb(23, 48, 74);
	pub(crate) const SURFACE_ROW_SELECTED: Color32 = Color32::from_rgb(35, 66, 98);
	pub(crate) const SURFACE_ROW_SYNCED: Color32 = Color32::from_rgb(51, 46, 73);

	pub(crate) const BORDER_SUBTLE: Color32 = Color32::from_rgb(50, 56, 67);
	pub(crate) const BORDER_STRONG: Color32 = SURFACE_WINDOW;
	pub(crate) const GRID_LINE: Color32 = Color32::from_rgb(43, 48, 59);
	pub(crate) const GRID_AXIS: Color32 = Color32::from_rgb(74, 83, 99);

	pub(crate) const TEXT_PRIMARY: Color32 = Color32::from_rgb(243, 246, 252);
	pub(crate) const TEXT_SECONDARY: Color32 = Color32::from_rgb(209, 216, 229);
	pub(crate) const TEXT_MUTED: Color32 = Color32::from_rgb(166, 177, 196);
	pub(crate) const TEXT_DISABLED: Color32 = Color32::from_rgb(124, 135, 152);

	// Pair hue with an outline, icon or explicit label.
	pub(crate) const ACCENT_PRIMARY: Color32 = Color32::from_rgb(123, 195, 255);
	pub(crate) const FOCUS: Color32 = ACCENT_PRIMARY;
	pub(crate) const SHARED: Color32 = Color32::from_rgb(197, 173, 255);
	pub(crate) const INSTANCE_OVERRIDE: Color32 = Color32::from_rgb(255, 190, 123);
	pub(crate) const ERROR: Color32 = Color32::from_rgb(255, 132, 148);
	pub(crate) const SUCCESS: Color32 = Color32::from_rgb(119, 225, 183);
	pub(crate) const WARNING: Color32 = Color32::from_rgb(255, 211, 113);
	pub(crate) const KEYFRAME: Color32 = Color32::from_rgb(255, 209, 102);
	pub(crate) const ONION_BEFORE: Color32 = Color32::from_rgb(99, 207, 218);
	pub(crate) const ONION_AFTER: Color32 = Color32::from_rgb(247, 145, 194);
	pub(crate) const PLAYHEAD: Color32 = Color32::from_rgb(255, 128, 104);
	pub(crate) const CHILD_PLAYHEAD: Color32 = Color32::from_rgb(0x70, 0xc9, 0x9b);
	pub(crate) const EXPOSURE_FILL: Color32 = Color32::from_rgb(0x3a, 0x6b, 0x8c);
	pub(crate) const EXPOSURE_ACTIVE: Color32 = Color32::from_rgb(0x4d, 0x8d, 0xb8);
	pub(crate) const CHILD_BAR_FILL: Color32 = Color32::from_rgb(0x4c, 0x6c, 0x54);
	pub(crate) const MARKER: Color32 = WARNING;
	pub(crate) const BADGE_WARNING_BG: Color32 = Color32::from_rgb(0x6b, 0x52, 0x24);
	pub(crate) const BADGE_CURVE_BG: Color32 = Color32::from_rgb(0x24, 0x43, 0x59);

	// Curve editor palette
	pub(crate) const CURVE_STROKE: Color32 = Color32::from_rgb(0x52, 0xc4, 0xff);
	pub(crate) const CURVE_KEY: Color32 = KEYFRAME;
	pub(crate) const CURVE_KEY_SELECTED: Color32 = COLOR_F_WHITE;
	pub(crate) const CURVE_HANDLE: Color32 = Color32::from_rgb(0x88, 0xe0, 0xa8);
	pub(crate) const CURVE_HANDLE_ACTIVE: Color32 = Color32::from_rgb(0xff, 0x9f, 0x68);
	pub(crate) const CURVE_TANGENT_LINE: Color32 = Color32::from_rgb(0x6a, 0x9b, 0x7e);
}

/// Reusable panel primitives styled with [`tokens`] to keep Timeline, Curve Editor, and Symbol Library cohesive.
pub(crate) mod controls;

pub(crate) fn data_colors(data_type: FrontendGraphDataType) -> (Color32, Color32) {
	match data_type {
		FrontendGraphDataType::General => (Color32::from_rgb(0xcf, 0xcf, 0xcf), Color32::from_rgb(0x8a, 0x8a, 0x8a)),
		FrontendGraphDataType::Number => (Color32::from_rgb(0xc9, 0xa6, 0x99), Color32::from_rgb(0x88, 0x6b, 0x60)),
		FrontendGraphDataType::Artboard => (Color32::from_rgb(0xfb, 0xf9, 0xeb), Color32::from_rgb(0xb9, 0xb9, 0xa9)),
		FrontendGraphDataType::Graphic => (Color32::from_rgb(0xe4, 0xbb, 0x72), Color32::from_rgb(0x9a, 0x7b, 0x43)),
		FrontendGraphDataType::Vector => (Color32::from_rgb(0x65, 0xbb, 0xe5), Color32::from_rgb(0x41, 0x78, 0x92)),
		FrontendGraphDataType::Sampler => (Color32::from_rgb(0xaf, 0x81, 0xeb), Color32::from_rgb(0x6c, 0x48, 0x9b)),
		FrontendGraphDataType::Typography => (Color32::from_rgb(0xee, 0xa7, 0xa7), Color32::from_rgb(0x95, 0x52, 0x52)),
		FrontendGraphDataType::Invalid => (Color32::from_rgb(0xd6, 0x53, 0x6e), Color32::from_rgb(0xa7, 0x32, 0x4a)),
	}
}

struct Css<S>(fn(&StyleArgs<'_>) -> S);

impl<S> StyleProvider<S> for Css<S> {
	fn style(&mut self, args: &StyleArgs<'_>) -> S {
		(self.0)(args)
	}
}

pub(crate) fn register(ctx: &Context) {
	#[cfg(debug_assertions)]
	if std::env::var_os("GRAPHITE_DESIGN_REVIEW").is_some() {
		prototype::install(ctx);
	}
	ctx.replace_widget_theme(Css(|args| {
		if args.has_class(controls::WORKBENCH) {
			egui::theme::DefaultStyle.style(args)
		} else {
			text_button::style(args)
		}
	}));
	ctx.add_widget_theme(Css(ruler_input::style));
	ctx.add_widget_theme(Css(slider_input::style));
	ctx.add_widget_theme(Css(transfer_curve_input::style));
	ctx.add_widget_theme(Css(math_expression_input::style));
	ctx.add_widget_theme(Css(floating_menu::style));
	ctx.add_widget_theme(Css(menu_list::style));
	ctx.add_widget_theme(Css(color_input::style));
	ctx.add_widget_theme(Css(color_presets_input::style));
	ctx.add_widget_theme(Css(corner_radius_input::style));
	ctx.add_widget_theme(Css(color_comparison_input::style));
	ctx.add_widget_theme(Css(working_colors_input::style));
	ctx.add_widget_theme(Css(visual_color_pickers_input::style));
	ctx.add_widget_theme(Css(icon_button::style));
	ctx.add_widget_theme(Css(popover_button::style));
	ctx.add_widget_theme(Css(ribbon_button::style));
	ctx.add_widget_theme(Css(parameter_expose_button::style));
	ctx.add_widget_theme(Css(parameter_chain_toggle::style));
	ctx.add_widget_theme(Css(image_button::style));
	ctx.add_widget_theme(Css(breadcrumb_trail_buttons::style));
	ctx.add_widget_theme(Css(separator::style));
	ctx.add_widget_theme(Css(icon_label::style));
	ctx.add_widget_theme(Css(image_label::style));
	ctx.add_widget_theme(Css(progress_bar::style));
	ctx.add_widget_theme(Css(shortcut_label::style));
	ctx.add_widget_theme(Css(text_label::style));
	ctx.add_widget_theme(Css(field_input::style));
	ctx.add_widget_theme(Css(tooltip::style));
	ctx.add_widget_theme(Css(dialog::style));
	ctx.add_widget_theme(Css(color_picker::style));
	ctx.add_widget_theme(Css(eyedropper_preview::style));
	ctx.add_widget_theme(Css(status_bar::style));
	ctx.add_widget_theme(Css(title_bar::style));
	ctx.add_widget_theme(Css(title_bar::window_button_style));
	ctx.add_widget_theme(Css(main_window::style));
	ctx.add_widget_theme(Css(main_window::release_candidate_expiry::style));
	ctx.add_widget_theme(Css(welcome::style));
	ctx.add_widget_theme(Css(scrollbar::style));
	ctx.add_widget_theme(Css(layers::style));
	ctx.add_widget_theme(Css(layers::row_style));
	ctx.add_widget_theme(Css(layers::button_style));
	ctx.add_widget_theme(Css(number_input::style));
	ctx.add_widget_theme(Css(scrollbar_input::style));
	ctx.add_widget_theme(Css(node_section::style));
	ctx.add_widget_theme(Css(widget_table::style));
	ctx.add_widget_theme(Css(checkbox_input::style));
	ctx.add_widget_theme(Css(radio_input::style));
	ctx.add_widget_theme(Css(dropdown_input::style));
	ctx.add_widget_theme(Css(reference_point_input::style));
	ctx.add_widget_theme(Css(panel::style));
	ctx.add_widget_theme(Css(panel::tab_bar_style));
	ctx.add_widget_theme(Css(panel::tab_style));
	ctx.add_widget_theme(Css(panel::session_button_style));
	ctx.add_widget_theme(Css(panel_subdivision::style));
	ctx.add_widget_theme(Css(document::style));
	ctx.add_widget_theme(Css(document::loading_overlay_style));
	ctx.add_widget_theme(Css(document::render_status_style));
	ctx.add_widget_theme(Css(graph::style));
	ctx.add_widget_theme(Css(graph::name_input_style));
	ctx.add_widget_theme(Css(remote_cursor::style));
	ctx.add_widget_theme(Css(inspector::style));
	ctx.add_widget_theme(Css(history::style));
	ctx.add_widget_theme(Css(history::row_style));
	ctx.add_widget_theme(Css(history::expand_style));
	ctx.add_widget_theme(Css(history::chip_style));
	ctx.add_widget_theme(Css(data::style));
	ctx.add_widget_theme(Css(collaboration::style));
}

pub(crate) fn style<S: WidgetStyle>(ui: &Ui, classes: &Classes, state: WidgetState) -> S {
	ui.ctx().get_widget_style(&StyleArgs {
		classes,
		state,
		stack: ui.stack(),
		style: ui.style(),
		ctx: ui.ctx(),
	})
}

pub(crate) fn with_alpha(color: Color32, alpha: f32) -> Color32 {
	let [r, g, b, _] = color.to_srgba_unmultiplied();
	Color32::from_rgba_unmultiplied(r, g, b, (alpha * 255.).round() as u8)
}

pub(crate) fn ease(progress: f32) -> f32 {
	let bezier = |t: f32, first: f32, second: f32| 3. * (1. - t) * (1. - t) * t * first + 3. * (1. - t) * t * t * second + t * t * t;
	let (mut low, mut high) = (0_f32, 1_f32);
	for _ in 0..f32::MANTISSA_DIGITS {
		let middle = (low + high) / 2.;
		if bezier(middle, 0.25, 0.25) < progress {
			low = middle;
		} else {
			high = middle;
		}
	}
	bezier((low + high) / 2., 0.1, 1.)
}

pub(crate) fn disabled_hover_opacity(ctx: &Context, id: Id, hovered: bool) -> f32 {
	const OPACITY: f32 = 0.5;
	const TRANSITION: f32 = 0.1;
	egui::lerp(1.0..=OPACITY, ctx.animate_bool_with_time_and_easing(id, hovered, TRANSITION, ease))
}

pub(crate) const FONT_SIZE: f32 = 14.;
pub(crate) const FONT: FontId = FontId::proportional(FONT_SIZE);

const FAMILY_BOLD: &str = "SourceSansPro-Bold";
const FAMILY_ITALIC: &str = "SourceSansPro-Italic";
const FAMILY_BOLD_ITALIC: &str = "SourceSansPro-BoldItalic";
pub(crate) const FAMILY_MATH: &str = "STIXTwoMath-Regular";
const FAMILY_CJK: &str = "SystemCJK-Regular";
const REGULAR: &str = "SourceSansPro-Regular";
const CODE: &str = "SourceCodePro-Regular";

/// Candidate system CJK font files in priority order (Regular / Simplified Chinese preferred).
fn system_cjk_font_candidates() -> Vec<std::path::PathBuf> {
	let mut candidates = Vec::new();
	if let Ok(custom) = std::env::var("GRAPHITE_CJK_FONT_PATH") {
		let trimmed = custom.trim();
		if !trimmed.is_empty() {
			candidates.push(std::path::PathBuf::from(trimmed));
		}
	}

	#[cfg(target_os = "linux")]
	{
		for path in [
			"/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
			"/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
			"/usr/share/fonts/google-noto-cjk/NotoSansCJK-Regular.ttc",
			"/usr/share/fonts/opentype/noto/NotoSansCJKsc-Regular.otf",
			"/usr/share/fonts/opentype/source-han-sans/SourceHanSansCN-Regular.otf",
			"/usr/share/fonts/truetype/wqy/wqy-microhei.ttc",
			"/usr/share/fonts/truetype/wqy/wqy-zenhei.ttc",
			"/usr/share/fonts/truetype/droid/DroidSansFallbackFull.ttf",
			"/usr/share/fonts/truetype/arphic/uming.ttc",
			"/mnt/c/Windows/Fonts/msyh.ttc",
			"/mnt/c/Windows/Fonts/simhei.ttf",
			"/mnt/c/Windows/Fonts/simsun.ttc",
		] {
			candidates.push(std::path::PathBuf::from(path));
		}
	}

	#[cfg(target_os = "macos")]
	{
		for path in [
			"/System/Library/Fonts/PingFang.ttc",
			"/System/Library/Fonts/Hiragino Sans GB.ttc",
			"/System/Library/Fonts/STHeiti Medium.ttc",
			"/System/Library/Fonts/Supplemental/Songti.ttc",
		] {
			candidates.push(std::path::PathBuf::from(path));
		}
	}

	#[cfg(target_os = "windows")]
	{
		for path in [
			r"C:\Windows\Fonts\msyh.ttc",
			r"C:\Windows\Fonts\simhei.ttf",
			r"C:\Windows\Fonts\simsun.ttc",
			r"C:\Windows\Fonts\Deng.ttf",
		] {
			candidates.push(std::path::PathBuf::from(path));
		}
	}

	candidates
}

/// Probe and load the first available system CJK font for the fallback chain.
pub(crate) fn probe_system_cjk_font() -> Option<(std::path::PathBuf, Vec<u8>)> {
	for path in system_cjk_font_candidates() {
		if let Ok(bytes) = std::fs::read(&path)
			&& !bytes.is_empty()
		{
			return Some((path, bytes));
		}
	}

	#[cfg(target_os = "linux")]
	if let Ok(output) = std::process::Command::new("fc-match").args([":lang=zh-cn", "-f", "%{file}"]).output()
		&& output.status.success()
		&& let Ok(matched) = String::from_utf8(output.stdout)
	{
		let path = std::path::PathBuf::from(matched.trim());
		if let Ok(bytes) = std::fs::read(&path)
			&& !bytes.is_empty()
		{
			return Some((path, bytes));
		}
	}

	None
}

pub(crate) fn family(bold: bool, italic: bool) -> FontFamily {
	match (bold, italic) {
		(true, true) => FontFamily::Name(FAMILY_BOLD_ITALIC.into()),
		(true, false) => FontFamily::Name(FAMILY_BOLD.into()),
		(false, true) => FontFamily::Name(FAMILY_ITALIC.into()),
		(false, false) => FontFamily::Proportional,
	}
}

macro_rules! font {
	($path:literal) => {
		include_bytes!(concat!("../assets/", $path))
	};
}

/// The font of plain text, for a family to fall back on.
pub(crate) fn regular_font() -> epaint::text::FontInsert {
	let data = epaint::text::FontData::from_static(font!("TTF/SourceSansPro-Regular.ttf"));
	epaint::text::FontInsert::new(REGULAR, data, Vec::new())
}

pub(crate) fn font_definitions() -> epaint::text::FontDefinitions {
	use crate::utility_functions::woff;
	use epaint::text::{FontData, FontDefinitions};
	use std::sync::Arc;

	let math = woff::decode(font!("files/stix-two-math-latin-400-normal.woff")).expect("the STIX Two Math package holds a WOFF font");
	let mut definitions = FontDefinitions::empty();
	for (name, data) in [
		(REGULAR, regular_font().data),
		(FAMILY_ITALIC, FontData::from_static(font!("TTF/SourceSansPro-It.ttf"))),
		(FAMILY_BOLD, FontData::from_static(font!("TTF/SourceSansPro-Bold.ttf"))),
		(FAMILY_BOLD_ITALIC, FontData::from_static(font!("TTF/SourceSansPro-BoldIt.ttf"))),
		(CODE, FontData::from_static(font!("TTF/SourceCodePro-Regular.ttf"))),
		(FAMILY_MATH, FontData::from_owned(math)),
	] {
		definitions.font_data.insert(name.into(), Arc::new(data));
	}

	let has_cjk = if let Some((path, bytes)) = probe_system_cjk_font() {
		tracing::debug!("Loaded system CJK fallback font from {}", path.display());
		definitions.font_data.insert(FAMILY_CJK.into(), Arc::new(FontData::from_owned(bytes)));
		true
	} else {
		false
	};

	let families: [(FontFamily, &[&str]); 6] = [
		// The math font has symbols the others lack, such as the History panel's "↳"
		(FontFamily::Proportional, &[REGULAR, CODE, FAMILY_MATH]),
		(FontFamily::Monospace, &[CODE]),
		(FontFamily::Name(FAMILY_BOLD.into()), &[FAMILY_BOLD, REGULAR]),
		(FontFamily::Name(FAMILY_ITALIC.into()), &[FAMILY_ITALIC, REGULAR]),
		(FontFamily::Name(FAMILY_BOLD_ITALIC.into()), &[FAMILY_BOLD_ITALIC, FAMILY_BOLD, REGULAR]),
		(FontFamily::Name(FAMILY_MATH.into()), &[FAMILY_MATH, REGULAR]),
	];
	for (family, names) in families {
		let mut list: Vec<String> = names.iter().map(|&name| name.into()).collect();
		if has_cjk {
			list.push(FAMILY_CJK.into());
		}
		definitions.families.insert(family, list);
	}
	definitions
}

#[cfg(test)]
mod tests {
	use super::*;
	use egui::epaint::text::{Fonts, TextOptions};

	#[test]
	fn the_interfaces_own_symbols_have_glyphs() {
		let mut fonts = Fonts::new(TextOptions::default(), font_definitions());
		let mut fonts = fonts.with_pixels_per_point(1.);
		for symbol in ['↳', '×', '…', '→', '∞', '°'] {
			assert!(fonts.has_glyph(&egui::FontId::proportional(14.), symbol), "{symbol}");
		}
	}

	#[test]
	fn system_cjk_fallback_provides_chinese_glyphs_across_families() {
		if probe_system_cjk_font().is_none() {
			return;
		}
		let definitions = font_definitions();
		assert!(definitions.font_data.contains_key(FAMILY_CJK));

		let mut fonts = Fonts::new(TextOptions::default(), definitions);
		let mut fonts = fonts.with_pixels_per_point(1.);
		let sample = ['中', '文', '图', '层', '元', '件', '时', '间', '轴', '标', '记', '导', '出'];
		let families = [
			FontFamily::Proportional,
			FontFamily::Monospace,
			family(true, false),
			family(false, true),
			family(true, true),
			FontFamily::Name(FAMILY_MATH.into()),
		];
		for font_family in families {
			let font_id = egui::FontId::new(14., font_family.clone());
			for ch in sample {
				assert!(fonts.has_glyph(&font_id, ch), "missing CJK glyph '{ch}' in family {font_family:?}");
			}
		}
	}

	#[test]
	fn ease_is_the_css_curve() {
		for (progress, eased) in [(0., 0.), (0.1, 0.094_796), (0.25, 0.408_511), (0.5, 0.802_403), (0.75, 0.960_459), (1., 1.)] {
			assert!((ease(progress) - eased).abs() < 1e-5, "ease({progress}) = {}", ease(progress));
		}
	}
}
