use crate::components::editor::{Cx, TooltipExt};
use crate::components::layout::atoms;
use crate::components::panels::ai_workbench;
use crate::components::widgets::widget_layout::{self, SpanClass, SpanStyle};
use crate::i18n;
use crate::stores::tooltip::TooltipContent;
use crate::theme::{self, *};
use egui::class::Classes;
use egui::widget_style::{AtomLayoutStyle, StyleArgs, WidgetState, WidgetStyle};
use egui::{Align2, Atom, AtomExt, AtomKind, Color32, ContainerAtom, CornerRadius, FontId, Frame, IdSalt, IntoSizedResult, Margin, Mesh, Rect, Sense, Shape, SizedAtomKind, TextWrapMode, Ui, UiBuilder, Vec2, pos2, vec2};
use graphite_editor::messages::layout::utility_types::layout_widget::LayoutTarget;

pub(crate) const HEIGHT: f32 = 24.;
const MARGIN: f32 = 4.;
const FADE_WIDTH: f32 = 40.;
const AI_BUTTON_WIDTH: f32 = 76.;
const LOCALE_BUTTON_WIDTH: f32 = 42.;

const HINTS: &str = "hints";
const INFO: &str = "info";
const AI_WORKBENCH: &str = "ai-workbench";
const LOCALE: &str = "locale";

#[derive(Clone, Debug)]
pub(crate) struct StatusBarStyle {
	pub layout: AtomLayoutStyle,
	pub fade_width: f32,
	pub fade: Color32,
}

impl WidgetStyle for StatusBarStyle {}

pub(crate) fn style(_: &StyleArgs<'_>) -> StatusBarStyle {
	StatusBarStyle {
		layout: AtomLayoutStyle {
			min_size: vec2(0., HEIGHT),
			frame: Frame::new().inner_margin(Margin::symmetric(MARGIN as i8, 0)),
			..Default::default()
		},
		fade_width: FADE_WIDTH,
		fade: tokens::SURFACE_WINDOW,
	}
}

fn themed(ui: &Ui) -> StatusBarStyle {
	theme::style(ui, &Classes::default(), WidgetState::Noninteractive)
}

pub(crate) fn height(ui: &Ui) -> f32 {
	themed(ui).layout.min_size.y
}

fn rest<'a>(id: IdSalt) -> Atom<'a> {
	AtomKind::closure(|_, args| IntoSizedResult {
		intrinsic_size: Vec2::ZERO,
		sized: SizedAtomKind::Empty { size: Some(args.available_size) },
	})
	.atom_shrink(true)
	.atom_align(Align2::LEFT_TOP)
	.atom_id(id)
}

fn slot<'a>(name: &str, size: Vec2) -> Atom<'a> {
	Atom::custom(IdSalt::new(name), size).atom_align(Align2::LEFT_TOP)
}

fn container<'a>(style: &AtomLayoutStyle, align2: Align2) -> ContainerAtom<'a> {
	ContainerAtom::new(()).frame(style.frame).min_size(style.min_size).align2(align2).wrap_mode(TextWrapMode::Extend)
}

pub(crate) fn show(ui: &mut Ui, cx: &mut Cx) {
	let rect = ui.max_rect();
	let span = |class| SpanStyle {
		row_height: rect.height(),
		widget_height: rect.height(),
		class,
	};
	let style = themed(ui);

	let info_width = widget_layout::natural_row_width(ui, &cx.stores.status_bar_info_layout, span(SpanClass::StatusBarInfo));
	let mut info_group = container(&style.layout, Align2::RIGHT_TOP);
	info_group.push_right(slot(INFO, vec2(info_width, rect.height())));
	info_group.push_right(slot(AI_WORKBENCH, vec2(AI_BUTTON_WIDTH, rect.height())));
	info_group.push_right(slot(LOCALE, vec2(LOCALE_BUTTON_WIDTH, rect.height())));
	let custom = info_group.measure(ui, rect.size()).paint_at(ui, rect);
	let Some(info) = atoms::custom_rect(&custom, IdSalt::new(INFO)) else {
		return;
	};
	let ai_rect = atoms::custom_rect(&custom, IdSalt::new(AI_WORKBENCH));
	let locale_rect = atoms::custom_rect(&custom, IdSalt::new(LOCALE));

	let mut hints_layout = style.layout.clone();
	hints_layout.frame.inner_margin.right = 0;
	let mut hints_row = container(&hints_layout, Align2::LEFT_TOP);
	hints_row.push_right(rest(IdSalt::new(HINTS)));
	let row = rect.with_max_x(info.min.x);
	let custom = hints_row.measure(ui, row.size()).paint_at(ui, row);
	let Some(hints) = atoms::custom_rect(&custom, IdSalt::new(HINTS)) else {
		return;
	};

	if hints.is_positive() {
		let mut clipped = ui.new_child(UiBuilder::new().max_rect(hints));
		clipped.shrink_clip_rect(hints);
		cx.with_layout(
			|stores| &mut stores.status_bar_hints_layout,
			|cx, layout| widget_layout::show_row_of_natural_width(&mut clipped, cx, hints.left_top(), layout, LayoutTarget::StatusBarHints, span(SpanClass::StatusBarHints)),
		);

		let fade = Rect::from_min_max(pos2(hints.max.x - style.fade_width, hints.min.y), hints.right_bottom());
		let mut mesh = Mesh::default();
		let (left, right) = (Color32::TRANSPARENT, style.fade);
		mesh.colored_vertex(fade.left_top(), left);
		mesh.colored_vertex(fade.right_top(), right);
		mesh.colored_vertex(fade.right_bottom(), right);
		mesh.colored_vertex(fade.left_bottom(), left);
		mesh.add_triangle(0, 1, 2);
		mesh.add_triangle(0, 2, 3);
		ui.painter().add(Shape::mesh(mesh));
	}

	cx.with_layout(
		|stores| &mut stores.status_bar_info_layout,
		|cx, layout| widget_layout::show_row_of_natural_width(ui, cx, info.left_top(), layout, LayoutTarget::StatusBarInfo, span(SpanClass::StatusBarInfo)),
	);

	if let Some(ai_rect) = ai_rect {
		ai_workbench::show_status_bar_toggle(ui, cx, ai_rect);
	}

	if let Some(locale_rect) = locale_rect {
		let button_rect = locale_rect.shrink2(vec2(3., 3.));
		let label = i18n::tr_key(ui.ctx(), "locale.switch_tooltip");
		let response = ui
			.interact(button_rect, ui.scope_id().with("locale-switcher"), Sense::click())
			.on_hover_tooltip(|| TooltipContent::new(label, "", &None));
		response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), label));
		let fill = if response.hovered() { tokens::SURFACE_ROW_HOVER } else { tokens::SURFACE_TOOLBAR };
		ui.painter().rect_filled(button_rect, CornerRadius::same(2), fill);
		ui.painter().text(
			button_rect.center(),
			Align2::CENTER_CENTER,
			cx.stores.i18n.locale().short_label(),
			FontId::proportional(tokens::FONT_SM),
			if response.hovered() { tokens::TEXT_PRIMARY } else { tokens::TEXT_SECONDARY },
		);
		if response.clicked() {
			let next = cx.stores.i18n.toggle();
			i18n::set_context_locale(ui.ctx(), next);
			ui.ctx().request_repaint();
		}
	}
}
