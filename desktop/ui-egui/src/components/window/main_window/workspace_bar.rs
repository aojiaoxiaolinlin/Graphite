use crate::components::editor::Cx;
use crate::i18n::{Locale, context_locale, translate};
use crate::icons::WorkbenchIcon;
use crate::theme::{controls, tokens, with_alpha};
use egui::{Color32, FontId, Frame, Margin, Rect, Response, RichText, Role, ScrollArea, Sense, TextWrapMode, Ui, WidgetInfo, vec2};
use graphite_editor::messages::animation::AnimationMessage;
use graphite_editor::messages::animation::panel::{AnimationPanelState, DefinitionId, InstanceId, SymbolInstanceEntry};
use graphite_editor::messages::animation::view::SymbolEditPath;
use graphite_editor::messages::portfolio::workspace::DesktopWorkspace;
use graphite_editor::messages::prelude::{Message, WorkspaceMessage};
use std::collections::BTreeMap;

#[cfg(test)]
mod tests;

/// Each placement occurs once for every occurrence of its parent. Memoize counts up the
/// definition DAG to avoid expanding every path through a shared subtree.
fn scene_count(panel: &AnimationPanelState, target: DefinitionId) -> usize {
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
	count(target, &parents, &mut BTreeMap::new())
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
		return Some((format!("{label} · {} tick", binding.offset), tokens::INSTANCE_OVERRIDE));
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
			ScrollArea::vertical().max_height(4. * tokens::TOOLBAR_HEIGHT).auto_shrink([false, true]).show(ui, |ui| {
				ui.horizontal_wrapped(|ui| {
					let current = portfolio.panel_layout.desktop_workspace();
					for (preset, key) in [
						(DesktopWorkspace::Drawing, "workspace.drawing"),
						(DesktopWorkspace::Animation, "workspace.animation"),
						(DesktopWorkspace::Rigging, "workspace.rigging"),
						(DesktopWorkspace::Export, "workspace.export"),
					] {
						let active = current == preset;
						if controls::compact_button(ui, translate(locale, key), active).clicked() && !active {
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
		crumb(ui, name, Crumb::Current);
	}
	for (index, &id) in edit.instance_path.iter().enumerate() {
		let Some(entry) = instance(panel, id) else { return };
		if index > 0 {
			ui.colored_label(tokens::TEXT_MUTED, "/");
		}
		// Root placements and identically named siblings need a stable discriminator.
		let repeated = panel
			.instances
			.iter()
			.any(|other| other.instance_id != id && other.parent_definition_id == entry.parent_definition_id && other.definition_name == entry.definition_name);
		let name = if index == 0 || repeated {
			format!("{} #{}", entry.definition_name, id.0)
		} else {
			entry.definition_name.clone()
		};
		let current = index + 1 == edit.instance_path.len();
		if crumb(ui, &name, if current { Crumb::Current } else { Crumb::Ancestor }).clicked() {
			let path = SymbolEditPath {
				definition_id: entry.definition_id,
				instance_path: edit.instance_path[..=index].to_vec(),
			};
			commands.push(AnimationMessage::EnterSymbolEdit { document_id, path }.into());
		}
	}

	let total = scene_count(panel, edit.definition_id);
	let label = format!("{} × {total}", translate(locale, "workbench.shared"));
	if edit.instance_path.is_empty() {
		crumb(ui, &label, Crumb::Status(tokens::SHARED));
		return;
	}
	let Some((status, color)) = instance_status(panel, &edit.instance_path, locale) else { return };
	// Wrap the two scope indicators together whenever they fit on the next line.
	let badge_width = |label: &str| ui.painter().layout_no_wrap(label.into(), FontId::proportional(tokens::FONT_MD), tokens::TEXT_PRIMARY).size().x + 2. * tokens::SPACE_SM;
	let width = badge_width(&label) + ui.spacing().item_spacing.x + badge_width(&status);
	if width > ui.available_size_before_wrap().x && width <= ui.max_rect().width() {
		ui.end_row();
	}
	if crumb(ui, &label, Crumb::Shared).on_hover_text(translate(locale, "workspace.edit_definition")).clicked() {
		let path = SymbolEditPath {
			definition_id: edit.definition_id,
			instance_path: Vec::new(),
		};
		commands.push(AnimationMessage::EnterSymbolEdit { document_id, path }.into());
	}
	crumb(ui, &status, Crumb::Status(color));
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
	let (role, sense) = if clickable { (Role::Button, Sense::click()) } else { (Role::Label, Sense::hover()) };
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
