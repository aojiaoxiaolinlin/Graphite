mod actions;
mod authoring;
use crate::components::editor::Cx;
use crate::components::layout::scrollbar::{self, Look};
use crate::i18n::{self, Locale, translate};
use crate::icons::WorkbenchIcon;
use crate::theme::{controls, tokens, with_alpha};
pub(crate) use actions::{override_dialog, restore_button, scope_badge, symbol_menu};
pub(crate) use authoring::selection_button;
use egui::{Color32, FontId, Id, Rect, Response, RichText, ScrollArea, Sense, Ui, UiBuilder, pos2, vec2};
use graphite_editor::messages::animation::AnimationMessage;
use graphite_editor::messages::animation::panel::{AnimationPanelState, DefinitionId, InstanceId, ParameterValue, SymbolInstanceEntry};
use graphite_editor::messages::animation::view::SymbolEditPath;
use graphite_editor::messages::prelude::Message;
use std::collections::BTreeMap;

/// Number placements in document ID order, independent of expansion, sorting, and the current edit path.
pub(crate) fn instance_name(panel: &AnimationPanelState, id: InstanceId) -> String {
	let Some(entry) = panel.instances.iter().find(|entry| entry.instance_id == id) else {
		return "–".into();
	};
	let alias = entry.alias.trim();
	if !alias.is_empty() && alias != "Untitled Layer" && alias != entry.definition_name && !alias.contains(&format!("#{}", id.0)) && alias.parse::<u64>().is_err() {
		return alias.into();
	}
	let ordinal = 1 + panel.instances.iter().filter(|other| other.definition_name == entry.definition_name && other.instance_id < id).count();
	format!("{} {ordinal}", entry.definition_name)
}

const HEADER_HEIGHT: f32 = tokens::TOOLBAR_HEIGHT;
const SECTION_HEADER_HEIGHT: f32 = tokens::SECTION_HEADER_HEIGHT;
const ROW_HEIGHT: f32 = tokens::LIST_ROW_HEIGHT;

/// Each placement occurs once for every occurrence of its parent. Memoize counts up the
/// definition DAG to avoid expanding every path through a shared subtree.
pub(crate) fn scene_counts(panel: &AnimationPanelState) -> BTreeMap<DefinitionId, usize> {
	fn count(definition: DefinitionId, parents: &BTreeMap<DefinitionId, Vec<Option<DefinitionId>>>, counts: &mut BTreeMap<DefinitionId, usize>) -> usize {
		if let Some(&total) = counts.get(&definition) {
			return total;
		}
		counts.insert(definition, 0);
		let total = parents
			.get(&definition)
			.into_iter()
			.flatten()
			.map(|parent| parent.map_or(1, |id| count(id, parents, counts)))
			.fold(0, usize::saturating_add);
		counts.insert(definition, total);
		total
	}

	let mut parents = BTreeMap::new();
	for instance in &panel.instances {
		parents.entry(instance.definition_id).or_insert_with(Vec::new).push(instance.parent_definition_id);
	}
	let mut totals = BTreeMap::new();
	for def in &panel.definitions {
		count(def.definition_id, &parents, &mut totals);
	}
	totals
}

pub(crate) fn show(ui: &mut Ui, cx: &mut Cx, id: Id) {
	let body = ui.max_rect();
	ui.painter().rect_filled(body, 0., tokens::SURFACE_PANEL);
	let Some(document_id) = cx.stores.portfolio.documents.get(cx.stores.portfolio.active_document_index).map(|doc| doc.id) else {
		controls::empty_state(ui, body, i18n::tr_key(ui.ctx(), "symbols.empty_no_doc"));
		return;
	};
	let Some(panel) = cx.stores.portfolio.animation_panels.get(&document_id) else {
		controls::empty_state(ui, body, i18n::tr_key(ui.ctx(), "symbols.waiting"));
		return;
	};

	let locale = i18n::context_locale(ui.ctx());
	let tr = |key| translate(locale, key);
	let editing_def = panel.editing.as_ref().map(|e| e.definition_id);
	let header = Rect::from_min_size(body.min, vec2(body.width(), HEADER_HEIGHT));
	controls::panel_toolbar(ui, id.with("header"), header, false, |ui| {
		if let Some(current) = editing_def {
			if controls::compact_button(ui, tr("symbols.back_to_scene"), false).clicked() {
				cx.commands.push(AnimationMessage::ExitSymbolEdit { document_id }.into());
			}
			if let Some(def) = panel.definitions.iter().find(|d| d.definition_id == current) {
				let text = format!("{} · {}", tr("timeline.editing_prefix"), def.name);
				ui.add(egui::Label::new(RichText::new(text).size(tokens::FONT_MD).color(tokens::SHARED)).truncate());
			}
		} else {
			selection_button(ui, cx.stores, cx.commands, false);
			if ui.available_width() > 135. {
				ui.label(RichText::new(tr("symbols.double_click_hint")).size(tokens::FONT_MD).color(tokens::TEXT_SECONDARY));
			}
		}
	});
	if panel.definitions.is_empty() && panel.instances.is_empty() {
		controls::empty_state(ui, body.with_min_y(header.bottom()), tr("symbols.empty_no_defs"));
		return;
	}
	let counts = scene_counts(panel);
	let list_rect = Rect::from_min_max(pos2(body.min.x, header.max.y), body.max);
	let mut list_ui = ui.new_child(UiBuilder::new().id_salt(id.with("list")).max_rect(list_rect).layout(egui::Layout::top_down(egui::Align::Min)));
	list_ui.shrink_clip_rect(list_rect);
	let mut enter = None;
	scrollbar::show_area(
		&mut list_ui,
		id.with("scroll"),
		Look::SCROLLABLE,
		[false, true],
		|area: ScrollArea| area.auto_shrink(false),
		|ui| {
			ui.spacing_mut().item_spacing.y = 0.;
			section(ui, tr("symbols.definitions"), panel.definitions.len());
			for def in &panel.definitions {
				let badge = format!("{} × {}", tr("workbench.shared"), counts[&def.definition_id]);
				let selected = editing_def == Some(def.definition_id);
				let response = row(ui, id.with(("def", def.definition_id, &panel.document_revision)), &def.name, 0, &badge, tokens::SHARED, selected, false);
				symbol_menu(
					&response,
					cx.commands,
					panel,
					&SymbolEditPath {
						definition_id: def.definition_id,
						instance_path: Vec::new(),
					},
				);
				if response.double_clicked() {
					enter = Some(SymbolEditPath {
						definition_id: def.definition_id,
						instance_path: Vec::new(),
					});
				}
				response.on_hover_text(format!(
					"{} #{} · {} {} · {} {}",
					def.name,
					def.definition_id.0,
					def.clip_count,
					tr("symbols.clips"),
					def.slot_count,
					tr("symbols.slots")
				));
			}
			ui.add_space(tokens::SPACE_SM);
			section(ui, tr("symbols.instances"), counts.values().copied().fold(0, usize::saturating_add));
			for root in panel.instances.iter().filter(|i| i.parent_definition_id.is_none()) {
				if let Some(path) = instance_tree(ui, cx.commands, id, panel, root, root, &mut vec![root.instance_id], locale) {
					enter = Some(path);
				}
			}
		},
	);
	if let Some(path) = enter {
		cx.commands.push(AnimationMessage::EnterSymbolEdit { document_id, path }.into());
	}
}

fn section(ui: &mut Ui, title: &str, count: usize) {
	let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), SECTION_HEADER_HEIGHT), Sense::hover());
	controls::section_header(ui, rect, &format!("{title} ({count})"));
}

#[allow(clippy::too_many_arguments)]
fn row(ui: &mut Ui, id: Id, name: &str, depth: usize, status: &str, color: Color32, selected: bool, synced: bool) -> Response {
	let width = ui.available_width();
	let indent = (depth as f32 * tokens::INDENT_STEP).min(width * 0.25);
	let badge_width = ui.painter().layout_no_wrap(status.into(), FontId::proportional(tokens::FONT_XS), color).size().x + 2. * tokens::SPACE_SM;
	let text_start = indent + tokens::ICON_SIZE + 2. * tokens::SPACE_MD;
	let stacked = width < text_start + badge_width + 76.;
	let text_width = width - text_start - if stacked { tokens::SPACE_MD } else { badge_width + 2. * tokens::SPACE_MD };
	let text = ui.painter().layout(name.into(), FontId::proportional(tokens::FONT_MD), tokens::TEXT_PRIMARY, text_width.max(1.));
	let height = (text.size().y + tokens::SPACE_MD).max(ROW_HEIGHT);
	let (_, rect) = ui.allocate_space(vec2(width, height + if stacked { SECTION_HEADER_HEIGHT } else { 0. }));
	let response = ui.interact(rect, id, Sense::click());
	response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), selected, format!("{name} · {status}")));
	if !ui.is_rect_visible(rect) {
		return response;
	}
	controls::list_row_bg(ui, rect, selected, synced, response.hovered(), false);
	let center = rect.top() + height * 0.5;
	let icon = if color == tokens::INSTANCE_OVERRIDE { WorkbenchIcon::Override } else { WorkbenchIcon::Symbol };
	icon.paint(ui, pos2(rect.left() + indent + tokens::SPACE_XL, center), color);
	ui.painter().galley(pos2(rect.left() + text_start, center - text.size().y * 0.5), text, tokens::TEXT_PRIMARY);
	let badge_pos = if stacked {
		pos2(rect.left() + text_start, rect.top() + height)
	} else {
		pos2(rect.right() - tokens::SPACE_MD - badge_width, center - 9.)
	};
	let badge = Rect::from_min_size(badge_pos, vec2(badge_width, 18.));
	controls::badge(ui, badge, status, with_alpha(color, 0.12), with_alpha(color, 0.45), color);
	response
}

/// Offset bindings on a scene root affect their addressed descendants only.
pub(super) fn has_local_override(instance: &SymbolInstanceEntry) -> bool {
	!instance.parameter_overrides.is_empty() || instance.opacity.is_some()
}

#[allow(clippy::too_many_arguments)]
fn instance_tree(
	ui: &mut Ui,
	commands: &mut Vec<Message>,
	id: Id,
	panel: &AnimationPanelState,
	root: &SymbolInstanceEntry,
	inst: &SymbolInstanceEntry,
	path: &mut Vec<InstanceId>,
	locale: Locale,
) -> Option<SymbolEditPath> {
	let selected = panel.editing.as_ref().is_some_and(|e| e.instance_path == *path && e.definition_id == inst.definition_id);
	let synced = !selected && panel.editing.as_ref().is_some_and(|e| e.definition_id == inst.definition_id);
	// A root offset addresses the complete relative path, including explicit zero offsets.
	let offset = root.offset_overrides.iter().find(|binding| binding.path == path[1..]);
	let (label, color) = if offset.is_some() || has_local_override(inst) {
		("workbench.override", tokens::INSTANCE_OVERRIDE)
	} else if synced {
		("symbols.synced", tokens::SHARED)
	} else {
		("workspace.inherited", tokens::TEXT_MUTED)
	};
	let name = instance_name(panel, inst.instance_id);
	let response = row(
		ui,
		id.with(("instance", &path, &panel.document_revision)),
		&name,
		path.len() - 1,
		translate(locale, label),
		color,
		selected,
		synced,
	);
	let target = SymbolEditPath {
		definition_id: inst.definition_id,
		instance_path: path.clone(),
	};
	symbol_menu(&response, commands, panel, &target);
	let mut enter = response.double_clicked().then_some(target);
	response.on_hover_ui(|ui| {
		ui.label(format!("#{}", inst.instance_id.0));
		ui.label(inst.clip_name.as_ref().map_or(name.clone(), |clip| format!("{name} · {clip}")));
		if let Some(binding) = offset {
			ui.label(format!("{} = {} ticks", translate(locale, "symbols.offset"), binding.offset));
		}
		if inst.has_overrides() {
			ui.label(format_override_details(inst, locale));
		}
	});
	for child in panel.instances.iter().filter(|i| i.parent_definition_id == Some(inst.definition_id)) {
		if path.contains(&child.instance_id) {
			continue;
		}
		path.push(child.instance_id);
		if let Some(edit) = instance_tree(ui, commands, id, panel, root, child, path, locale) {
			enter = Some(edit);
		}
		path.pop();
	}
	enter
}

fn format_override_details(inst: &SymbolInstanceEntry, locale: Locale) -> String {
	let mut lines = Vec::new();
	for (key, value) in &inst.parameter_overrides {
		let rendered = match value {
			ParameterValue::Scalar(v) => format!("{v:.3}"),
			ParameterValue::Bool(b) => b.to_string(),
		};
		lines.push(format!("{} {key} = {rendered}", translate(locale, "symbols.param")));
	}
	for offset in &inst.offset_overrides {
		let path: Vec<String> = offset.path.iter().map(|id| id.0.to_string()).collect();
		lines.push(format!("{} [{}] = {} ticks", translate(locale, "symbols.offset"), path.join("/"), offset.offset));
	}
	if let Some(opacity) = inst.opacity {
		lines.push(format!("{} = {}%", translate(locale, "symbols.opacity"), (opacity * 100.).round() as u32));
	}
	lines.join("\n")
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::stores::Stores;
	use crate::theme;
	use egui::Pos2;
	use egui_kittest::Harness;
	use egui_kittest::kittest::Queryable;
	use graphite_editor::messages::animation::panel::{ClipId, LocalTransform, OffsetOverride, SymbolDefinitionEntry, Timebase};
	use graphite_editor::messages::frontend::utility_types::DocumentInfo;
	use graphite_editor::messages::portfolio::document::utility_types::misc::DocumentId;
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
				document_revision: "rev-1".into(),
				playing: false,
				looping: true,
				timebase: Timebase::default(),
				active_clip: None,
				unclipped_rig: None,
				rig_canvas: None,
				skin_canvas: None,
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
						alias: String::new(),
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
						alias: String::new(),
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
						alias: String::new(),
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
					let rect = ui.ctx().content_rect();
					let mut panel = ui.new_child(UiBuilder::new().max_rect(rect));
					panel.shrink_clip_rect(rect);
					show(&mut panel, &mut cx, Id::unique("symbols"));
				},
				host_with_overrides(editing),
			)
	}

	#[test]
	fn convert_even_with_empty_library_then_place_and_duplicate_in_both_locales() {
		use graph_craft::document::NodeId;
		use graphite_editor::messages::animation::contract::authoring::{AuthoringEdit, SymbolEdit};
		for &locale in Locale::ALL {
			let mut h = build_harness(None);
			let tr = |key| translate(locale, key);
			i18n::set_context_locale(&h.ctx, locale);
			let stores = &mut h.state_mut().stores;
			let panel = stores.portfolio.animation_panels.get_mut(&DocumentId(1)).unwrap();
			panel.instances.clear();
			panel.definitions.clear();
			stores.node_graph.selected.extend([NodeId(3), NodeId(5)]);
			h.run();
			h.get_by_label(tr("symbols.convert")).click();
			h.run();
			let [Message::Animation(AnimationMessage::CommitAuthoring { commit })] = &h.state().commands[..] else {
				panic!("expected one conversion")
			};
			assert_eq!(commit.transaction.revision, "rev-1");
			assert!(
				matches!(&commit.edit, AuthoringEdit::Symbol { operation: SymbolEdit::ConvertToSymbol { layer_ids, .. } } if layer_ids.len() == 2 && layer_ids.contains(&3) && layer_ids.contains(&5))
			);
			*h.state_mut() = host_with_overrides(None);
			let panel = h.state_mut().stores.portfolio.animation_panels.get_mut(&DocumentId(1)).unwrap();
			panel.definitions[0].layer_id = Some(50);
			panel.instances[1].layer_id = Some(51);
			h.run();
			h.get_by_label(&format!("character · {} × 2", tr("workbench.shared"))).click_secondary();
			h.run();
			h.get_by_label(tr("symbols.place")).click();
			h.run();
			let [Message::Animation(AnimationMessage::CommitAuthoring { commit })] = &h.state().commands[..] else {
				panic!("expected one placement")
			};
			assert!(matches!(
				&commit.edit,
				AuthoringEdit::Symbol {
					operation: SymbolEdit::PlaceInstance {
						definition_id: DefinitionId(1),
						parent_layer_id: None,
						..
					}
				}
			));
			h.state_mut().commands.clear();
			h.get_by_label(&format!("character 2 · {}", tr("workbench.override"))).click_secondary();
			h.run();
			h.get_by_label(tr("symbols.duplicate")).click();
			h.run();
			let [Message::Animation(AnimationMessage::CommitAuthoring { commit })] = &h.state().commands[..] else {
				panic!("expected one copy")
			};
			assert!(matches!(&commit.edit, AuthoringEdit::Symbol { operation: SymbolEdit::DuplicateInstance { instance_id: InstanceId(11), transform } } if transform.translation == [124.,24.]));
		}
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
		assert!(
			h.state().commands.contains(
				&AnimationMessage::EnterSymbolEdit {
					document_id: DocumentId(1),
					path: SymbolEditPath {
						definition_id: DefinitionId(1),
						instance_path: Vec::new(),
					},
				}
				.into()
			)
		);

		// Nested sword instance under instance #10:
		// Defs section: 28 + 22 + 2*26 = 102; gap +6 = 108; Instances header +22 = 130;
		// Instance #10: 130..156; Nested sword #30: 156..182 -> center y = 169
		h.state_mut().commands.clear();
		let nested_pos = pos2(80., 169.);
		double_click_at(&mut h, nested_pos);
		assert!(
			h.state().commands.contains(
				&AnimationMessage::EnterSymbolEdit {
					document_id: DocumentId(1),
					path: SymbolEditPath {
						definition_id: DefinitionId(3),
						instance_path: vec![InstanceId(10), InstanceId(30)],
					},
				}
				.into()
			)
		);

		// Back to Scene exits symbol edit mode
		let mut editing_harness = build_harness(Some(SymbolEditPath {
			definition_id: DefinitionId(3),
			instance_path: vec![InstanceId(10), InstanceId(30)],
		}));
		editing_harness.step();
		editing_harness.get_by_label("Back to Scene").click();
		editing_harness.step();
		assert!(editing_harness.state().commands.contains(&AnimationMessage::ExitSymbolEdit { document_id: DocumentId(1) }.into()));
	}

	#[test]
	fn override_details_report_parameter_and_offset_overrides() {
		let host = host_with_overrides(None);
		let panel = &host.stores.portfolio.animation_panels[&DocumentId(1)];
		assert!(format_override_details(&panel.instances[0], Locale::EnUs).contains("offset [20/30/40] = 0 ticks"));
		assert!(format_override_details(&panel.instances[1], Locale::EnUs).contains("param wind = 2.000"));
		assert!(!panel.instances[2].has_overrides());
	}

	#[test]
	fn swing_counts_scene_paths_and_only_marks_the_exact_override_in_both_languages() {
		let mut h = build_harness(None);
		let mut panel = super::super::timeline::swing_panel();
		assert_eq!(panel.definitions[2].instance_count, 1);
		assert_eq!(scene_counts(&panel)[&DefinitionId(3)], 2);
		panel.instances[0].offset_overrides.push(OffsetOverride {
			path: vec![InstanceId(20), InstanceId(30), InstanceId(40)],
			offset: 0,
		});
		panel.definitions[2].name = "Sword / 长剑 · Blade highlight".into();
		h.state_mut().stores.portfolio.animation_panels.insert(DocumentId(1), Box::new(panel));
		for &locale in Locale::ALL {
			i18n::set_context_locale(&h.ctx, locale);
			let shared = translate(locale, "workbench.shared");
			let inherited = translate(locale, "workspace.inherited");
			let overridden = translate(locale, "workbench.override");
			for scale in [1., 1.25, 1.5, 2.] {
				h.set_pixels_per_point(scale);
				h.step();
				for width in [240., 320., 420.] {
					h.set_size(vec2(width, 720.));
					h.run();
					h.get_by_label(&format!("Sword / 长剑 · Blade highlight · {shared} × 2"));
					h.get_by_label(&format!("character 1 · {inherited}"));
					h.get_by_label(&format!("character 2 · {overridden}"));
					h.get_by_label(&format!("glow 1 · {overridden}"));
					h.get_by_label(&format!("glow 1 · {inherited}"));
					let mut bounds = Vec::new();
					for clipped in &h.output().shapes {
						if let egui::Shape::Text(text) = &clipped.shape {
							let rect = text.visual_bounding_rect();
							let label = text.galley.text();
							assert!(!text.galley.elided && rect.right() <= width + 1., "{label} {rect:?}");
							for (prev, other) in &bounds {
								assert!(!rect.shrink(0.5).intersects(*other), "{label} overlaps {prev}");
							}
							bounds.push((label, rect));
						}
					}
				}
			}
		}
	}

	#[test]
	fn symbols_panel_renders_zh_cn_labels_without_truncation() {
		let mut editing_harness = build_harness(Some(SymbolEditPath {
			definition_id: DefinitionId(3),
			instance_path: vec![InstanceId(10), InstanceId(30)],
		}));
		i18n::set_context_locale(&editing_harness.ctx, i18n::Locale::ZhCn);
		editing_harness.step();
		editing_harness.get_by_label("返回场景").click();
		editing_harness.step();
		assert!(editing_harness.state().commands.contains(&AnimationMessage::ExitSymbolEdit { document_id: DocumentId(1) }.into()));
	}

	#[test]
	fn artist_workflow_library_names_the_shared_count_and_restores_only_one_root() {
		use graphite_editor::messages::animation::view::InstanceEdit;
		let mut h = build_harness(None);
		h.set_size(vec2(320., 720.));
		h.state_mut().stores.portfolio.animation_panels.insert(DocumentId(1), Box::new(super::super::timeline::swing_panel()));
		h.step();
		h.run();
		h.get_by_label("sword · Shared definition × 2").click_secondary();
		h.run();
		h.get_by_label("Edit shared definition · Affects 2 instances").click();
		h.run();
		assert!(matches!(&h.state().commands[..], [Message::Animation(AnimationMessage::EnterSymbolEdit { path, .. })] if path.definition_id == DefinitionId(3) && path.instance_path.is_empty()));
		h.state_mut().commands.clear();
		h.get_by_label("character 2 · Instance override").click_secondary();
		h.run();
		h.get_by_label("Restore inheritance").click();
		h.run();
		assert!(matches!(&h.state().commands[..], [Message::Animation(AnimationMessage::EditInstance { path, edit: InstanceEdit::Restore, .. })] if path.instance_path == [InstanceId(11)]));
	}
}
