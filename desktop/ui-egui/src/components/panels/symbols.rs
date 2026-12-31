use crate::components::editor::Cx;
use crate::components::layout::scrollbar::{self, Look};
use crate::i18n;
use crate::theme::{self, *};
use egui::{Align2, Color32, CornerRadius, FontId, Id, Pos2, Rect, ScrollArea, Sense, Stroke, StrokeKind, Ui, UiBuilder, pos2, vec2};
use graphite_editor::messages::animation::AnimationMessage;
use graphite_editor::messages::animation::panel::{AnimationPanelState, DefinitionId, InstanceId, ParameterValue, SymbolDefinitionEntry, SymbolInstanceEntry};
use graphite_editor::messages::animation::view::SymbolEditPath;
use graphite_editor::messages::portfolio::document::utility_types::misc::DocumentId;

const HEADER_HEIGHT: f32 = 28.;
const SECTION_HEADER_HEIGHT: f32 = 22.;
const ROW_HEIGHT: f32 = 26.;
const OVERRIDE_BADGE_BG: Color32 = Color32::from_rgb(0x6b, 0x52, 0x24);
const EDITING_HIGHLIGHT: Color32 = Color32::from_rgb(0x28, 0x4b, 0x6b);
const SYNCED_INSTANCE_HIGHLIGHT: Color32 = Color32::from_rgb(0x26, 0x3b, 0x4d);

pub(crate) fn show(ui: &mut Ui, cx: &mut Cx, id: Id) {
	let body = ui.max_rect();
	let Some(document_id) = cx.stores.portfolio.documents.get(cx.stores.portfolio.active_document_index).map(|doc| doc.id) else {
		draw_empty(ui, body, i18n::tr_key(ui.ctx(), "symbols.empty_no_doc"));
		return;
	};
	let Some(panel) = cx.stores.portfolio.animation_panels.get(&document_id).cloned() else {
		draw_empty(ui, body, i18n::tr_key(ui.ctx(), "symbols.waiting"));
		return;
	};

	let header_rect = Rect::from_min_size(body.min, vec2(body.width(), HEADER_HEIGHT));
	show_header(ui, cx, id.with("header"), header_rect, document_id, &panel);

	let list_rect = Rect::from_min_max(pos2(body.min.x, header_rect.max.y), body.max);
	if panel.definitions.is_empty() && panel.instances.is_empty() {
		draw_empty(ui, list_rect, i18n::tr_key(ui.ctx(), "symbols.empty_no_defs"));
		return;
	}

	let editing_def = panel.editing.as_ref().map(|e| e.definition_id);

	let mut list_ui = ui.new_child(UiBuilder::new().id_salt(id.with("list")).max_rect(list_rect));
	list_ui.shrink_clip_rect(list_rect);
	scrollbar::show_area(
		&mut list_ui,
		id.with("scroll"),
		Look::SCROLLABLE,
		[false, true],
		|area: ScrollArea| area.auto_shrink(false),
		|ui| {
			let origin = ui.cursor().min;
			let width = ui.max_rect().width();
			let mut y = origin.y;

			// Section 1: Symbol Definitions
			draw_section_header(
				ui,
				pos2(origin.x, y),
				width,
				&format!(
					"{} ({}) · {}",
					i18n::tr_key(ui.ctx(), "symbols.definitions"),
					panel.definitions.len(),
					i18n::tr_key(ui.ctx(), "symbols.double_click_hint")
				),
			);
			y += SECTION_HEADER_HEIGHT;

			for def in &panel.definitions {
				let row_rect = Rect::from_min_size(pos2(origin.x, y), vec2(width, ROW_HEIGHT));
				let is_editing = editing_def == Some(def.definition_id);
				draw_definition_row(ui, cx, id.with(("def", def.definition_id.0)), row_rect, document_id, def, is_editing);
				y += ROW_HEIGHT;
			}

			// Section 2: Scene & Nested Instances
			y += 6.;
			draw_section_header(ui, pos2(origin.x, y), width, &format!("{} ({})", i18n::tr_key(ui.ctx(), "symbols.instances"), panel.instances.len()));
			y += SECTION_HEADER_HEIGHT;

			for inst in panel.instances.iter().filter(|i| i.parent_definition_id.is_none()) {
				let row_rect = Rect::from_min_size(pos2(origin.x, y), vec2(width, ROW_HEIGHT));
				let is_editing = panel
					.editing
					.as_ref()
					.is_some_and(|e| e.definition_id == inst.definition_id && e.instance_path.first() == Some(&inst.instance_id));
				let is_synced = !is_editing && editing_def == Some(inst.definition_id);
				draw_instance_row(ui, cx, id.with(("inst", inst.instance_id.0)), row_rect, document_id, inst, 0, is_editing, is_synced);
				y += ROW_HEIGHT;

				y = draw_nested_instances(ui, cx, id, origin.x, width, y, document_id, &panel, inst.definition_id, vec![inst.instance_id], 1);
			}

			ui.expand_to_include_rect(Rect::from_min_max(origin, pos2(origin.x + width, y)));
		},
	);
}

fn show_header(ui: &mut Ui, cx: &mut Cx, id: Id, rect: Rect, document_id: DocumentId, panel: &AnimationPanelState) {
	ui.painter().rect_filled(rect, CornerRadius::ZERO, COLOR_2_MILDBLACK);
	ui.painter()
		.line_segment([pos2(rect.min.x, rect.max.y), pos2(rect.max.x, rect.max.y)], Stroke::new(1., COLOR_1_NEARBLACK));

	let mut bar = ui.new_child(UiBuilder::new().id_salt(id).max_rect(rect.shrink2(vec2(6., 3.))));
	bar.horizontal_centered(|ui| {
		ui.spacing_mut().item_spacing.x = 6.;
		if let Some(editing) = &panel.editing {
			let def_name = panel
				.definitions
				.iter()
				.find(|d| d.definition_id == editing.definition_id)
				.map_or(i18n::tr_key(ui.ctx(), "symbols.symbol_fallback"), |d| d.name.as_str());
			ui.colored_label(
				COLOR_OVERLAY_BLUE,
				format!("{}: {def_name} (#{})", i18n::tr_key(ui.ctx(), "timeline.editing_prefix"), editing.definition_id.0),
			);
			if ui.button(i18n::tr_key(ui.ctx(), "symbols.back_to_scene")).clicked() {
				cx.commands.push(AnimationMessage::ExitSymbolEdit { document_id }.into());
			}
		} else {
			ui.label(format!(
				"{} {} · {} {}",
				panel.definitions.len(),
				i18n::tr_key(ui.ctx(), "symbols.definitions"),
				panel.instances.len(),
				i18n::tr_key(ui.ctx(), "symbols.instances")
			));
		}
	});
}

fn draw_section_header(ui: &mut Ui, origin: Pos2, width: f32, title: &str) {
	let rect = Rect::from_min_size(origin, vec2(width, SECTION_HEADER_HEIGHT));
	ui.painter().rect_filled(rect, CornerRadius::ZERO, COLOR_2_MILDBLACK);
	ui.painter().text(
		pos2(rect.min.x + 8., rect.center().y),
		Align2::LEFT_CENTER,
		title,
		FontId::proportional(11.),
		COLOR_A_SOFTGRAY,
	);
}

fn draw_definition_row(ui: &mut Ui, cx: &mut Cx, id: Id, rect: Rect, document_id: DocumentId, def: &SymbolDefinitionEntry, is_editing: bool) {
	let resp = ui.interact(rect, id, Sense::click());
	let bg = if is_editing {
		EDITING_HIGHLIGHT
	} else if resp.hovered() {
		COLOR_4_DIMGRAY
	} else {
		COLOR_3_DARKGRAY
	};
	ui.painter().rect_filled(rect, CornerRadius::ZERO, bg);
	ui.painter()
		.line_segment([pos2(rect.min.x, rect.max.y), pos2(rect.max.x, rect.max.y)], Stroke::new(1., COLOR_2_MILDBLACK));

	let shared_hint = if def.instance_count > 1 {
		format!(" · {} x{}", i18n::tr_key(ui.ctx(), "symbols.shared"), def.instance_count)
	} else {
		format!(" · {} {}", def.instance_count, i18n::tr_key(ui.ctx(), "symbols.inst"))
	};
	ui.painter().text(
		pos2(rect.min.x + 10., rect.center().y),
		Align2::LEFT_CENTER,
		format!("{} (#{}){shared_hint}", def.name, def.definition_id.0),
		FontId::proportional(12.),
		COLOR_F_WHITE,
	);

	let meta = format!(
		"{} {} · {} {}",
		def.clip_count,
		i18n::tr_key(ui.ctx(), "symbols.clips"),
		def.slot_count,
		i18n::tr_key(ui.ctx(), "symbols.slots")
	);
	ui.painter().text(
		pos2(rect.max.x - 10., rect.center().y),
		Align2::RIGHT_CENTER,
		meta,
		FontId::proportional(10.),
		COLOR_A_SOFTGRAY,
	);

	if resp.double_clicked() {
		cx.commands.push(
			AnimationMessage::EnterSymbolEdit {
				document_id,
				path: SymbolEditPath {
					definition_id: def.definition_id,
					instance_path: Vec::new(),
				},
			}
			.into(),
		);
	}
}

#[allow(clippy::too_many_arguments)]
fn draw_nested_instances(
	ui: &mut Ui,
	cx: &mut Cx,
	id: Id,
	origin_x: f32,
	width: f32,
	mut y: f32,
	document_id: DocumentId,
	panel: &AnimationPanelState,
	parent_def: DefinitionId,
	path: Vec<InstanceId>,
	depth: usize,
) -> f32 {
	if depth >= 6 {
		return y;
	}
	let editing_def = panel.editing.as_ref().map(|e| e.definition_id);
	for inst in panel.instances.iter().filter(|i| i.parent_definition_id == Some(parent_def)) {
		let mut child_path = path.clone();
		child_path.push(inst.instance_id);
		let row_rect = Rect::from_min_size(pos2(origin_x, y), vec2(width, ROW_HEIGHT));
		let is_editing = panel
			.editing
			.as_ref()
			.is_some_and(|e| e.definition_id == inst.definition_id && e.instance_path == child_path);
		let is_synced = !is_editing && editing_def == Some(inst.definition_id);
		let double_clicked = draw_instance_row(ui, cx, id.with(("nested", &child_path)), row_rect, document_id, inst, depth, is_editing, is_synced);
		if double_clicked {
			cx.commands.push(
				AnimationMessage::EnterSymbolEdit {
					document_id,
					path: SymbolEditPath {
						definition_id: inst.definition_id,
						instance_path: child_path.clone(),
					},
				}
				.into(),
			);
		}
		y += ROW_HEIGHT;
		y = draw_nested_instances(ui, cx, id, origin_x, width, y, document_id, panel, inst.definition_id, child_path, depth + 1);
	}
	y
}

#[allow(clippy::too_many_arguments)]
fn draw_instance_row(
	ui: &mut Ui,
	cx: &mut Cx,
	id: Id,
	rect: Rect,
	document_id: DocumentId,
	inst: &SymbolInstanceEntry,
	depth: usize,
	is_editing: bool,
	is_synced: bool,
) -> bool {
	let resp = ui.interact(rect, id, Sense::click());
	let bg = if is_editing {
		EDITING_HIGHLIGHT
	} else if is_synced {
		SYNCED_INSTANCE_HIGHLIGHT
	} else if resp.hovered() {
		COLOR_4_DIMGRAY
	} else {
		COLOR_3_DARKGRAY
	};
	ui.painter().rect_filled(rect, CornerRadius::ZERO, bg);
	ui.painter()
		.line_segment([pos2(rect.min.x, rect.max.y), pos2(rect.max.x, rect.max.y)], Stroke::new(1., COLOR_2_MILDBLACK));

	let indent = 10. + (depth as f32 * 14.);
	let clip_tag = inst.clip_name.as_deref().map_or(String::new(), |name| format!(" [{name}]"));
	let sync_tag = if is_synced { " (synced)" } else { "" };
	let label = format!("{} #{}{clip_tag}{sync_tag}", inst.definition_name, inst.instance_id.0);
	ui.painter().text(
		pos2(rect.min.x + indent, rect.center().y),
		Align2::LEFT_CENTER,
		label,
		FontId::proportional(11.),
		COLOR_E_NEARWHITE,
	);

	if inst.has_overrides() {
		let mut parts = Vec::new();
		if !inst.parameter_overrides.is_empty() {
			parts.push(format!("{} param", inst.parameter_overrides.len()));
		}
		if !inst.offset_overrides.is_empty() {
			parts.push(format!("{} offset", inst.offset_overrides.len()));
		}
		if let Some(opacity) = inst.opacity {
			parts.push(format!("{}% op", (opacity * 100.).round() as u32));
		}
		let badge_text = format!("Override: {}", parts.join(", "));
		let badge_rect = Rect::from_min_max(pos2((rect.max.x - 154.).max(rect.min.x + indent + 80.), rect.min.y + 4.), pos2(rect.max.x - 6., rect.max.y - 4.));
		ui.painter().rect_filled(badge_rect, CornerRadius::same(3), OVERRIDE_BADGE_BG);
		ui.painter()
			.rect_stroke(badge_rect, CornerRadius::same(3), Stroke::new(1., COLOR_WARNING_YELLOW), StrokeKind::Inside);
		ui.painter().text(
			badge_rect.center(),
			Align2::CENTER_CENTER,
			badge_text,
			FontId::proportional(10.),
			COLOR_WARNING_YELLOW,
		);
	}

	let double_clicked = resp.double_clicked();
	if inst.has_overrides() {
		let details = format_override_details(inst);
		resp.on_hover_text(details);
	}

	if double_clicked && depth == 0 {
		cx.commands.push(
			AnimationMessage::EnterSymbolEdit {
				document_id,
				path: SymbolEditPath {
					definition_id: inst.definition_id,
					instance_path: vec![inst.instance_id],
				},
			}
			.into(),
		);
	}
	double_clicked
}

fn format_override_details(inst: &SymbolInstanceEntry) -> String {
	let mut lines = Vec::new();
	for (key, value) in &inst.parameter_overrides {
		let rendered = match value {
			ParameterValue::Scalar(v) => format!("{v:.3}"),
			ParameterValue::Bool(b) => b.to_string(),
		};
		lines.push(format!("param {key} = {rendered}"));
	}
	for offset in &inst.offset_overrides {
		let path: Vec<String> = offset.path.iter().map(|id| id.0.to_string()).collect();
		lines.push(format!("offset [{}] = {} ticks", path.join("/"), offset.offset));
	}
	if let Some(opacity) = inst.opacity {
		lines.push(format!("opacity = {}%", (opacity * 100.).round() as u32));
	}
	lines.join("\n")
}

fn draw_empty(ui: &mut Ui, rect: Rect, text: &str) {
	ui.painter().text(rect.center(), Align2::CENTER_CENTER, text, theme::FONT, COLOR_8_UPPERGRAY);
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::stores::Stores;
	use egui_kittest::Harness;
	use egui_kittest::kittest::Queryable;
	use graphite_editor::messages::animation::panel::{ClipId, LocalTransform, OffsetOverride, Timebase};
	use graphite_editor::messages::frontend::utility_types::DocumentInfo;
	use graphite_editor::messages::prelude::Message;
	use std::collections::BTreeMap;

	const PANEL: Rect = Rect::from_min_max(pos2(0., 0.), pos2(400., 300.));

	#[derive(Default)]
	struct SymbolsHost {
		stores: Stores,
		commands: Vec<Message>,
	}

	fn host_with_overrides(editing: Option<SymbolEditPath>) -> SymbolsHost {
		let doc_id = DocumentId(1);
		let mut host = SymbolsHost::default();
		host.stores.portfolio.documents.push(DocumentInfo {
			id: doc_id,
			name: "swing.graphite".into(),
			path: None,
			is_saved: true,
			session: None,
			session_token: None,
		});
		let mut params = BTreeMap::new();
		params.insert("wind".into(), ParameterValue::Scalar(2.0));
		host.stores.portfolio.animation_panels.insert(
			doc_id,
			Box::new(AnimationPanelState {
				document_id: doc_id,
				playing: false,
				timebase: Timebase::default(),
				active_clip: None,
				clips: Vec::new(),
				definitions: vec![
					SymbolDefinitionEntry {
						definition_id: DefinitionId(1),
						name: "character".into(),
						origin: [0., 0.],
						layer_id: None,
						instance_count: 2,
						clip_count: 1,
						slot_count: 1,
						joint_count: 1,
					},
					SymbolDefinitionEntry {
						definition_id: DefinitionId(3),
						name: "sword".into(),
						origin: [0., 0.],
						layer_id: None,
						instance_count: 1,
						clip_count: 1,
						slot_count: 1,
						joint_count: 3,
					},
				],
				instances: vec![
					SymbolInstanceEntry {
						instance_id: InstanceId(10),
						definition_id: DefinitionId(1),
						definition_name: "character".into(),
						parent_definition_id: None,
						clip_id: Some(ClipId(101)),
						clip_name: Some("swing".into()),
						layer_id: None,
						transform: LocalTransform::default(),
						opacity: None,
						parameter_overrides: BTreeMap::new(),
						offset_overrides: vec![OffsetOverride {
							path: vec![InstanceId(20), InstanceId(30), InstanceId(40)],
							offset: 0,
						}],
					},
					SymbolInstanceEntry {
						instance_id: InstanceId(11),
						definition_id: DefinitionId(1),
						definition_name: "character".into(),
						parent_definition_id: None,
						clip_id: Some(ClipId(101)),
						clip_name: Some("swing".into()),
						layer_id: None,
						transform: LocalTransform {
							translation: [100., 0.],
							..Default::default()
						},
						opacity: None,
						parameter_overrides: params,
						offset_overrides: Vec::new(),
					},
					SymbolInstanceEntry {
						instance_id: InstanceId(30),
						definition_id: DefinitionId(3),
						definition_name: "sword".into(),
						parent_definition_id: Some(DefinitionId(1)),
						clip_id: None,
						clip_name: None,
						layer_id: None,
						transform: LocalTransform::default(),
						opacity: None,
						parameter_overrides: BTreeMap::new(),
						offset_overrides: Vec::new(),
					},
				],
				editing,
			}),
		);
		host
	}

	fn build_harness<'a>(editing: Option<SymbolEditPath>) -> Harness<'a, SymbolsHost> {
		Harness::builder()
			.with_size(PANEL.max.to_vec2())
			.with_accessibility_check(false)
			.with_context_setup(|ctx| {
				ctx.set_fonts(theme::font_definitions());
				theme::register(ctx);
			})
			.build_ui_state(
				|ui, host: &mut SymbolsHost| {
					let mut cx = Cx {
						stores: &mut host.stores,
						commands: &mut host.commands,
					};
					let mut panel = ui.new_child(UiBuilder::new().max_rect(PANEL));
					panel.shrink_clip_rect(PANEL);
					show(&mut panel, &mut cx, Id::unique("symbols"));
				},
				host_with_overrides(editing),
			)
	}

	fn double_click_at(harness: &mut Harness<'_, SymbolsHost>, position: Pos2) {
		harness.ctx.input_mut(|input| input.pointer = egui::PointerState::default());
		harness.ctx.options_mut(|options| options.input_options.max_double_click_delay = 1.);
		for pressed in [true, false, true, false] {
			harness.input_mut().events.extend([
				egui::Event::PointerMoved(position),
				egui::Event::PointerButton {
					pos: position,
					button: egui::PointerButton::Primary,
					pressed,
					modifiers: egui::Modifiers::NONE,
				},
			]);
			harness.step();
		}
	}

	#[test]
	fn double_clicking_definition_and_nested_instance_enters_and_exits_symbol_edit() {
		let mut h = build_harness(None);
		h.step();

		// First definition row: y = HEADER_HEIGHT (28) + SECTION_HEADER_HEIGHT (22) = 50..76
		let def_pos = pos2(80., 63.);
		double_click_at(&mut h, def_pos);
		assert!(h.state().commands.contains(
			&AnimationMessage::EnterSymbolEdit {
				document_id: DocumentId(1),
				path: SymbolEditPath {
					definition_id: DefinitionId(1),
					instance_path: Vec::new(),
				},
			}
			.into()
		));

		// Nested sword instance under instance #10:
		// Defs section: 28 + 22 + 2*26 = 102; gap +6 = 108; Instances header +22 = 130;
		// Instance #10: 130..156; Nested sword #30: 156..182 -> center y = 169
		h.state_mut().commands.clear();
		let nested_pos = pos2(80., 169.);
		double_click_at(&mut h, nested_pos);
		assert!(h.state().commands.contains(
			&AnimationMessage::EnterSymbolEdit {
				document_id: DocumentId(1),
				path: SymbolEditPath {
					definition_id: DefinitionId(3),
					instance_path: vec![InstanceId(10), InstanceId(30)],
				},
			}
			.into()
		));

		// Back to Scene exits symbol edit mode
		let mut editing_harness = build_harness(Some(SymbolEditPath {
			definition_id: DefinitionId(3),
			instance_path: vec![InstanceId(10), InstanceId(30)],
		}));
		editing_harness.step();
		editing_harness.get_by_label("Back to Scene").click();
		editing_harness.step();
		assert!(
			editing_harness
				.state()
				.commands
				.contains(&AnimationMessage::ExitSymbolEdit { document_id: DocumentId(1) }.into())
		);
	}

	#[test]
	fn override_details_report_parameter_and_offset_overrides() {
		let host = host_with_overrides(None);
		let panel = &host.stores.portfolio.animation_panels[&DocumentId(1)];
		assert!(format_override_details(&panel.instances[0]).contains("offset [20/30/40] = 0 ticks"));
		assert!(format_override_details(&panel.instances[1]).contains("param wind = 2.000"));
		assert!(!panel.instances[2].has_overrides());
	}
}
