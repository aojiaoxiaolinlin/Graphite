use crate::components::editor::Cx;
use crate::components::panels::workbench::authoring::guide;
use crate::components::{panels::symbols, workflow};
use crate::i18n::{Locale, context_locale, translate};
use crate::icons::WorkbenchIcon;
use crate::theme::{controls, tokens, with_alpha};
use egui::{Color32, FontId, Frame, Margin, Rect, Response, RichText, Role, ScrollArea, Sense, TextWrapMode, Ui, WidgetInfo, vec2};
use graphite_editor::messages::animation::AnimationMessage;
use graphite_editor::messages::animation::panel::{AnimationPanelState, DefinitionId, InstanceId, SymbolInstanceEntry};
use graphite_editor::messages::animation::view::SymbolEditPath;
use graphite_editor::messages::portfolio::workspace::DesktopWorkspace;
use graphite_editor::messages::prelude::{Message, WorkspaceMessage};

#[cfg(test)]
mod tests;

fn scene_count(panel: &AnimationPanelState, target: DefinitionId) -> usize {
	symbols::scene_counts(panel).get(&target).copied().unwrap_or(0)
}

fn instance(panel: &AnimationPanelState, id: InstanceId) -> Option<&SymbolInstanceEntry> {
	panel.instances.iter().find(|entry| entry.instance_id == id)
}

/// Offsets belong to the scene root and are keyed by the complete path below it.
fn instance_status(panel: &AnimationPanelState, path: &[InstanceId], locale: Locale) -> Option<(String, Color32)> {
	let (&root_id, relative_path) = path.split_first()?;
	let root = instance(panel, root_id)?;
	let label = translate(locale, "workbench.override");
	if let Some(binding) = root.offset_overrides.iter().find(|binding| binding.path == relative_path) {
		let frames = f64::from(binding.offset) / f64::from(panel.timebase.ticks_per_frame());
		let frames = format!("{frames:.2}");
		return Some((format!("{label} · F{}", frames.trim_end_matches('0').trim_end_matches('.')), tokens::INSTANCE_OVERRIDE));
	}
	let current = instance(panel, *path.last()?)?;
	if !current.parameter_overrides.is_empty() || current.opacity.is_some() {
		return Some((label.into(), tokens::INSTANCE_OVERRIDE));
	}
	Some((translate(locale, "workspace.inherited").into(), tokens::TEXT_SECONDARY))
}

pub(super) fn show(ui: &mut Ui, cx: &mut Cx) -> Rect {
	let locale = context_locale(ui.ctx());
	let portfolio = &cx.stores.portfolio;
	let document_id = portfolio.documents.get(portfolio.active_document_index).map(|doc| doc.id);
	let panel = document_id.and_then(|id| portfolio.animation_panels.get(&id));
	controls::style_controls(ui);
	ui.spacing_mut().interact_size.y = tokens::ROW_HEIGHT;
	ui.spacing_mut().item_spacing = vec2(tokens::SPACE_XS, tokens::SPACE_XS);
	ui.style_mut().wrap_mode = Some(TextWrapMode::Extend);
	Frame::new()
		.fill(tokens::SURFACE_TOOLBAR)
		.inner_margin(Margin::symmetric(8, 4))
		.show(ui, |ui| {
			ui.set_min_width(ui.available_width());
			// Keep the canvas reachable even with very deep paths or multi-line names.
			let current = portfolio.panel_layout.desktop_workspace();
			let bar_width = ui.available_width();
			ScrollArea::vertical().max_height(6. * tokens::TOOLBAR_HEIGHT).auto_shrink([false, true]).show(ui, |ui| {
				ui.horizontal_wrapped(|ui| {
					for (preset, key, shortcut) in workflow::PRESETS {
						let active = current == preset;
						let button = controls::compact_button(ui, translate(locale, key), active).on_hover_text(format!("{} · Shift+{}", translate(locale, key), shortcut.name()));
						workflow::preset_menu(&button, current, cx.commands);
						if button.clicked() && !active {
							cx.commands.push(WorkspaceMessage::SwitchDesktopWorkspace { preset }.into());
						}
					}
					let width = ui.max_rect().width() + 16.;
					let available = if cx.stores.ai_workbench.open {
						width - crate::components::panels::ai_workbench::drawer_width(width)
					} else {
						width
					};
					super::panel_subdivision::narrow_toggle(ui, &portfolio.panel_layout, available);
					guide::examples(ui, cx.commands);
					let Some(panel) = panel else { return };
					ui.separator();
					if let Some(view) = portfolio.animation_views.get(&panel.document_id)
						&& panel.active_clip.is_some()
					{
						let frame = view.tick / u64::from(view.timebase.ticks_per_frame().max(1));
						controls::readout(ui, &format!("F{frame}"), "F000", tokens::FONT_BASE, tokens::PLAYHEAD);
					}
					breadcrumb(ui, cx.commands, panel, locale);
				});
			});
			if matches!(current, DesktopWorkspace::Rigging | DesktopWorkspace::Animation) {
				ui.horizontal_wrapped(|ui| {
					ui.set_max_width(bar_width);
					guide::steps(ui, panel.map(Box::as_ref), &cx.stores.node_graph.selected, !portfolio.layer_structure.is_empty(), cx.commands);
				});
			}
		})
		.response
		.rect
}

fn breadcrumb(ui: &mut Ui, commands: &mut Vec<Message>, panel: &AnimationPanelState, locale: Locale) {
	let scene = translate(locale, "workbench.scene");
	let Some(edit) = &panel.editing else {
		ui.label(RichText::new(scene).size(tokens::FONT_MD).color(tokens::TEXT_SECONDARY));
		return;
	};
	let document_id = panel.document_id;
	if crumb(ui, scene, Crumb::Ancestor).on_hover_text(translate(locale, "symbols.back_to_scene")).clicked() {
		commands.push(AnimationMessage::ExitSymbolEdit { document_id }.into());
	}
	let (rect, _) = ui.allocate_exact_size(vec2(tokens::ICON_SIZE, tokens::ICON_SIZE), Sense::hover());
	WorkbenchIcon::Symbol.paint(ui, rect.center(), tokens::SHARED);
	if edit.instance_path.is_empty() {
		let name = panel
			.definitions
			.iter()
			.find(|d| d.definition_id == edit.definition_id)
			.map_or(translate(locale, "symbols.symbol_fallback"), |d| d.name.as_str());
		let definition = crumb(ui, name, Crumb::Current).on_hover_text(format!("#{}", edit.definition_id.0));
		symbols::symbol_menu(&definition, commands, panel, edit);
	}
	for (index, &id) in edit.instance_path.iter().enumerate() {
		let Some(entry) = instance(panel, id) else { return };
		if index > 0 {
			ui.colored_label(tokens::TEXT_MUTED, "/");
		}
		let name = symbols::instance_name(panel, id);
		let current = index + 1 == edit.instance_path.len();
		let part = crumb(ui, &name, if current { Crumb::Current } else { Crumb::Ancestor }).on_hover_text(format!("#{}", id.0));
		let path = SymbolEditPath {
			definition_id: entry.definition_id,
			instance_path: edit.instance_path[..=index].to_vec(),
		};
		symbols::symbol_menu(&part, commands, panel, &path);
		if !current && part.clicked() {
			commands.push(AnimationMessage::EnterSymbolEdit { document_id, path }.into());
		}
	}

	if controls::compact_button(ui, translate(locale, "symbols.parent"), false)
		.on_hover_text(workflow::PARENT.name())
		.clicked()
	{
		commands.push(AnimationMessage::ReturnToParent { document_id }.into());
	}
	let total = scene_count(panel, edit.definition_id);
	let label = format!("{} × {total}", translate(locale, "workbench.shared"));
	let mut scope = |ui: &mut Ui, kind| {
		let badge = crumb(ui, &label, kind);
		if total > 1 {
			ui.painter().rect_stroke(badge.rect, tokens::RADIUS_MD, egui::Stroke::new(1., tokens::SHARED), egui::StrokeKind::Inside);
		}
		symbols::symbol_menu(&badge, commands, panel, edit);
		badge.on_hover_text(translate(locale, "symbols.edit_shared").replace("{count}", &total.to_string()))
	};
	if edit.instance_path.is_empty() {
		scope(ui, Crumb::Status(tokens::SHARED));
		return;
	}
	let Some((status, color)) = instance_status(panel, &edit.instance_path, locale) else { return };
	// Wrap the two scope indicators together whenever they fit on the next line.
	let badge_width = |label: &str| ui.painter().layout_no_wrap(label.into(), FontId::proportional(tokens::FONT_MD), tokens::TEXT_PRIMARY).size().x + 2. * tokens::SPACE_SM;
	let width = badge_width(&label) + ui.spacing().item_spacing.x + badge_width(&status);
	if width > ui.available_size_before_wrap().x && width <= ui.max_rect().width() {
		ui.end_row();
	}
	if scope(ui, Crumb::Shared).clicked() {
		let path = SymbolEditPath {
			definition_id: edit.definition_id,
			instance_path: Vec::new(),
		};
		commands.push(AnimationMessage::EnterSymbolEdit { document_id, path }.into());
	}
	let indicator = crumb(ui, &status, Crumb::Status(color));
	symbols::symbol_menu(&indicator, commands, panel, edit);
	if let Some((&root, path)) = edit.instance_path.split_first()
		&& let Some(binding) = instance(panel, root).and_then(|entry| entry.offset_overrides.iter().find(|binding| binding.path == path))
	{
		indicator.on_hover_text(format!("{} tick", binding.offset));
	}
	symbols::restore_button(ui, commands, panel, edit);
}

enum Crumb {
	Ancestor,
	Current,
	Shared,
	Status(Color32),
}

fn crumb(ui: &mut Ui, name: &str, kind: Crumb) -> Response {
	let clickable = matches!(kind, Crumb::Ancestor | Crumb::Shared);
	let badge = matches!(kind, Crumb::Shared | Crumb::Status(_));
	let color = match kind {
		Crumb::Ancestor => tokens::ACCENT_PRIMARY,
		Crumb::Current => tokens::TEXT_PRIMARY,
		Crumb::Shared => tokens::SHARED,
		Crumb::Status(color) => color,
	};
	let size = if badge { tokens::FONT_MD } else { tokens::FONT_BASE };
	let text = ui
		.painter()
		.layout(name.into(), FontId::proportional(size), color, (ui.max_rect().width() - 2. * tokens::SPACE_SM).max(1.));
	let role = if clickable { Role::Button } else { Role::Label };
	let sense = Sense::click();
	let size = vec2(text.size().x + 2. * tokens::SPACE_SM, (text.size().y + tokens::SPACE_XS).max(tokens::ROW_HEIGHT));
	let (rect, response) = ui.allocate_exact_size(size, sense);
	response.widget_info(|| WidgetInfo::labeled(role, ui.is_enabled(), name));
	if clickable && (response.hovered() || response.has_focus()) {
		ui.painter().rect_filled(rect, tokens::RADIUS_MD, tokens::SURFACE_ROW_HOVER);
	} else if badge {
		ui.painter().rect_filled(rect, tokens::RADIUS_MD, with_alpha(color, 0.12));
	}
	ui.painter().galley(rect.center() - text.size() * 0.5, text, color);
	response
}
