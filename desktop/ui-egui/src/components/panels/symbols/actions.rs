use super::*;
use crate::components::{editor, workflow};
use graphite_editor::messages::animation::view::InstanceEdit;
use graphite_editor::messages::portfolio::workspace::DesktopWorkspace;
use graphite_editor::messages::prelude::{Message, WorkspaceMessage};

#[derive(Clone)]
struct OverrideDialog {
	path: SymbolEditPath,
	revision: String,
	edit: InstanceEdit,
}

fn override_value(panel: &AnimationPanelState, path: &SymbolEditPath) -> Option<(InstanceEdit, bool)> {
	let (root, relative) = path.instance_path.split_first()?;
	let root = panel.instances.iter().find(|entry| entry.instance_id == *root && entry.parent_definition_id.is_none())?;
	if relative.is_empty() {
		Some((InstanceEdit::Opacity(root.opacity.unwrap_or(1.)), has_local_override(root)))
	} else {
		root.clip_id?;
		let binding = root.offset_overrides.iter().find(|binding| binding.path == relative);
		Some((InstanceEdit::Offset(binding.map_or(0, |binding| binding.offset)), binding.is_some()))
	}
}

fn commit(panel: &AnimationPanelState, path: SymbolEditPath, edit: InstanceEdit) -> Message {
	AnimationMessage::EditInstance {
		document_id: panel.document_id,
		revision: panel.document_revision.clone(),
		path,
		edit,
	}
	.into()
}

pub(crate) fn restore_button(ui: &mut Ui, commands: &mut Vec<Message>, panel: &AnimationPanelState, path: &SymbolEditPath) {
	if override_value(panel, path).is_some_and(|(_, present)| present) && controls::compact_button(ui, i18n::tr_key(ui.ctx(), "symbols.restore"), false).clicked() {
		commands.push(commit(panel, path.clone(), InstanceEdit::Restore));
	}
}

pub(crate) fn symbol_menu(response: &Response, commands: &mut Vec<Message>, panel: &AnimationPanelState, path: &SymbolEditPath) {
	workflow::context_menu(response, |ui| {
		let locale = i18n::context_locale(ui.ctx());
		let tr = |key| translate(locale, key);
		let document_id = panel.document_id;
		let total = scene_counts(panel).get(&path.definition_id).copied().unwrap_or_default();
		let shared = tr("symbols.edit_shared").replace("{count}", &total.to_string());
		if ui.button(shared).clicked() {
			let definition = SymbolEditPath {
				definition_id: path.definition_id,
				instance_path: Vec::new(),
			};
			commands.push(AnimationMessage::EnterSymbolEdit { document_id, path: definition }.into());
			ui.close();
		}
		if let Some((edit, present)) = override_value(panel, path) {
			if ui.button(tr("symbols.only_instance")).clicked() {
				let draft = OverrideDialog {
					path: path.clone(),
					revision: panel.document_revision.clone(),
					edit,
				};
				ui.data_mut(|data| data.insert_temp(Id::unique("instance-override").with(document_id), Some(draft)));
				ui.close();
			}
			if ui.add_enabled(present, egui::Button::new(tr("symbols.restore"))).clicked() {
				commands.push(commit(panel, path.clone(), InstanceEdit::Restore));
				ui.close();
			}
		}
		ui.separator();
		authoring::placement_menu(ui, commands, panel, path);
		if ui
			.add_enabled(panel.clips.iter().any(|clip| clip.definition_id == path.definition_id), egui::Button::new(tr("symbols.locate")))
			.clicked()
		{
			// Start at the specific scene root so nested overrides use its clock.
			let mut owner = path.clone();
			if let Some(root) = path.instance_path.first().and_then(|root| panel.instances.iter().find(|entry| entry.instance_id == *root)) {
				owner.instance_path.truncate(1);
				owner.definition_id = root.definition_id;
			}
			super::super::timeline::locate(ui.ctx(), document_id, &owner, path);
			commands.push(AnimationMessage::EnterSymbolEdit { document_id, path: owner }.into());
			commands.push(WorkspaceMessage::SwitchDesktopWorkspace { preset: DesktopWorkspace::Animation }.into());
			ui.close();
		}
		if panel.editing.is_some() && ui.add(egui::Button::new(tr("symbols.parent")).shortcut_text(workflow::PARENT.name())).clicked() {
			commands.push(AnimationMessage::ReturnToParent { document_id }.into());
			ui.close();
		}
	});
}

/// A separate modal keeps the shared curve, exposure and canvas controls out of
/// the instance-only edit. Discard a draft on a document/revision change.
pub(crate) fn override_dialog(ui: &mut Ui, cx: &mut Cx) {
	let portfolio = &cx.stores.portfolio;
	let Some(panel) = portfolio.documents.get(portfolio.active_document_index).and_then(|doc| portfolio.animation_panels.get(&doc.id)) else {
		return;
	};
	// Both the library and timeline can launch this modal, including when the other dock is hidden.
	super::super::timeline::authoring_dialog(ui, panel, cx.commands);
	let id = Id::unique("instance-override").with(panel.document_id);
	let Some(mut draft) = ui.data_mut(|data| data.remove_temp::<Option<OverrideDialog>>(id)).flatten() else {
		return;
	};
	if draft.revision != panel.document_revision {
		return;
	}
	let locale = i18n::context_locale(ui.ctx());
	let tr = |key| translate(locale, key);
	let modal = egui::Modal::new(id).show(ui.ctx(), |ui| {
		controls::style_controls(ui);
		ui.set_max_width(260.);
		ui.strong(tr("symbols.only_instance"));
		let names = draft.path.instance_path.iter().map(|&id| super::instance_name(panel, id)).collect::<Vec<_>>().join(" / ");
		ui.colored_label(tokens::INSTANCE_OVERRIDE, names)
			.on_hover_text(draft.path.instance_path.iter().map(|id| format!("#{}", id.0)).collect::<Vec<_>>().join(" / "));
		ui.horizontal(|ui| match &mut draft.edit {
			InstanceEdit::Opacity(value) => {
				let label = ui.label(tr("symbols.opacity"));
				ui.add(egui::DragValue::new(value).speed(0.01).range(0.0..=1.0)).labelled_by(label.id);
			}
			InstanceEdit::Offset(value) => {
				let label = ui.label(tr("symbols.offset"));
				ui.add(egui::DragValue::new(value).suffix(" tick")).labelled_by(label.id);
			}
			InstanceEdit::Restore => unreachable!(),
		});
		ui.horizontal(|ui| {
			if ui.button(tr("symbols.apply")).clicked() {
				cx.commands.push(commit(panel, draft.path.clone(), draft.edit));
				ui.close();
			}
			if ui.button(tr("timeline.seq_cancel")).clicked() {
				ui.close();
			}
		});
	});
	editor::frame(ui.ctx(), |frame| {
		frame.floating_menus.push(modal.backdrop_response.rect);
		frame.menu_takes_keys = true;
		frame.text_field_focused |= ui.ctx().text_edit_focused();
	});
	if !modal.should_close() {
		ui.data_mut(|data| data.insert_temp(id, Some(draft)));
	}
}

pub(crate) fn scope_badge(ui: &mut Ui, panel: &AnimationPanelState, body: Rect) -> Rect {
	let Some(edit) = &panel.editing else { return body };
	let count = scene_counts(panel).get(&edit.definition_id).copied().unwrap_or_default();
	if count < 2 {
		return body;
	}
	let label = format!("{} × {count}", i18n::tr_key(ui.ctx(), "workbench.shared"));
	let rect = body.with_max_y((body.top() + tokens::ROW_HEIGHT).min(body.bottom()));
	ui.painter().rect_filled(rect, tokens::RADIUS_SM, with_alpha(tokens::SHARED, 0.12));
	WorkbenchIcon::Symbol.paint(ui, rect.left_center() + vec2(tokens::SPACE_XL, 0.), tokens::SHARED);
	ui.painter().text(
		rect.left_center() + vec2(tokens::SPACE_XL * 2., 0.),
		egui::Align2::LEFT_CENTER,
		&label,
		FontId::proportional(tokens::FONT_MD),
		tokens::SHARED,
	);
	ui.interact(rect, ui.scope_id().with("scope"), Sense::hover()).on_hover_text(label);
	body.with_min_y(rect.bottom())
}
