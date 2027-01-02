use super::containers::{control_bar, control_bar_row, slot};
use super::style::DocumentStyle;
use super::{DOCUMENT_BAR, ROW, TOOL_OPTIONS};
use crate::components::editor::{Cx, keep_state, take_state};
use crate::components::layout::atoms;
use crate::components::layout::scrollbar;
use crate::components::widgets::widget_layout::{self, SpanClass, SpanStyle};
use egui::{Id, Rect, Ui, UiBuilder, pos2, vec2};
use graphite_desktop_ui_types::CanvasBackground;
use graphite_editor::messages::layout::utility_types::layout_widget::{Layout, LayoutTarget};

const BACKGROUNDS: [(CanvasBackground, &str); 4] = [
	(CanvasBackground::DarkChecker, "canvas.checker"),
	(CanvasBackground::DarkStage, "canvas.stage"),
	(CanvasBackground::MidGray, "canvas.gray"),
	(CanvasBackground::Paper, "canvas.paper"),
];

fn background_switch(ui: &mut Ui, rect: Rect, background: &mut CanvasBackground) {
	let locale = crate::i18n::context_locale(ui.ctx());
	let tr = |key| crate::i18n::translate(locale, key);
	let index = BACKGROUNDS.iter().position(|(preset, _)| preset == background).unwrap_or_default();
	let button = ui.put(rect, egui::Button::new(tr(BACKGROUNDS[index].1))).on_hover_text(tr("canvas.switch"));
	if button.clicked() {
		*background = BACKGROUNDS[(index + 1) % BACKGROUNDS.len()].0;
	}
	button.context_menu(|ui| {
		for (preset, key) in BACKGROUNDS {
			if ui.selectable_value(background, preset, tr(key)).clicked() {
				ui.close();
			}
		}
	});
}

pub(super) fn show_control_bar(ui: &mut Ui, cx: &mut Cx, id: Id, style: &DocumentStyle, control_bar: Rect, graph_open: bool) {
	let mut control_bar = control_bar;
	if !graph_open {
		let button = control_bar.with_max_x((control_bar.left() + 100.).min(control_bar.right())).shrink(3.);
		background_switch(ui, button, &mut cx.stores.canvas_background);
		control_bar.min.x = button.right() + 3.;
	}
	let span = SpanStyle {
		class: SpanClass::ControlBar,
		..SpanStyle::default()
	};
	let natural_width = |layout: &Layout| widget_layout::natural_row_width(ui, layout, span);
	let (natural, tool_options_width, document_bar_width) = if graph_open {
		(natural_width(&cx.stores.document.node_graph_control_bar_layout), 0., 0.)
	} else {
		let document_bar_width = natural_width(&cx.stores.document.document_bar_layout);
		let tool_options_width = natural_width(&cx.stores.document.tool_options_layout);
		let natural = atoms::natural_size(ui, control_bar_row(style, tool_options_width, document_bar_width, 0.)).x;
		(natural, tool_options_width, document_bar_width)
	};

	let id = id.with("control-bar");
	let mut offset: f32 = take_state(ui, id).unwrap_or_default();
	scrollbar::scroll_sideways(ui, control_bar, natural + style.control_bar.total_margin().sum().x, &mut offset);
	keep_state(ui, id, offset);
	let inner = slot(&self::control_bar(style).measure(ui, control_bar.size()).paint_at(ui, control_bar), ROW);
	let row = Rect::from_min_size(pos2(inner.min.x - offset, inner.min.y), vec2(natural.max(inner.width()), inner.height()));

	let mut bar = ui.new_child(UiBuilder::new().id_salt(id).max_rect(control_bar));
	bar.shrink_clip_rect(control_bar);
	if graph_open {
		cx.with_layout(
			|stores| &mut stores.document.node_graph_control_bar_layout,
			|cx, layout| widget_layout::show_rows_spaced_between(&mut bar, cx, row, layout, LayoutTarget::NodeGraphControlBar, span),
		);
	} else {
		let parts = control_bar_row(style, tool_options_width, document_bar_width, row.height())
			.measure(&bar, row.size())
			.paint_at(&bar, row);
		cx.with_layout(
			|stores| &mut stores.document.tool_options_layout,
			|cx, layout| widget_layout::show_row_of_natural_width(&mut bar, cx, slot(&parts, TOOL_OPTIONS).min, layout, LayoutTarget::ToolOptions, span),
		);
		cx.with_layout(
			|stores| &mut stores.document.document_bar_layout,
			|cx, layout| widget_layout::show_row_of_natural_width(&mut bar, cx, slot(&parts, DOCUMENT_BAR).min, layout, LayoutTarget::DocumentBar, span),
		);
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use egui_kittest::{Harness, kittest::Queryable};

	#[test]
	fn canvas_switch_cycles_only_the_viewport_palette() {
		let mut h = Harness::builder()
			.with_context_setup(|ctx| {
				ctx.set_fonts(crate::theme::font_definitions());
				crate::theme::register(ctx);
			})
			.build_ui_state(
				|ui, background| background_switch(ui, Rect::from_min_size(ui.min_rect().min, vec2(110., 26.)), background),
				CanvasBackground::default(),
			);
		assert_eq!(h.state().colors(), [[44, 48, 54], [52, 57, 64]]);
		for (preset, key) in BACKGROUNDS {
			assert_eq!(*h.state(), preset);
			let [a, b] = preset.colors();
			assert_eq!(a == b, preset != CanvasBackground::DarkChecker);
			h.get_by_label(crate::i18n::translate(crate::i18n::Locale::EnUs, key)).click();
			h.run();
		}
		assert_eq!(*h.state(), CanvasBackground::DarkChecker);
	}
}
