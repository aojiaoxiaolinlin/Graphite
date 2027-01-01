use super::*;
use crate::components::workflow;
use graphite_editor::messages::animation::contract::authoring::{AuthoringCommit, AuthoringEdit, SymbolEdit};

fn submit(commands: &mut Vec<Message>, panel: &AnimationPanelState, operation: SymbolEdit) {
	if let Some(transaction) = panel.authoring_header().filter(|_| !panel.playing) {
		let commit = AuthoringCommit {
			transaction,
			edit: AuthoringEdit::Symbol { operation },
		};
		commands.push(AnimationMessage::CommitAuthoring { commit: Box::new(commit) }.into());
	}
}

fn duplicate(commands: &mut Vec<Message>, panel: &AnimationPanelState, instance: &SymbolInstanceEntry) {
	let mut transform = instance.transform;
	transform.translation[0] += 24.;
	transform.translation[1] += 24.;
	submit(
		commands,
		panel,
		SymbolEdit::DuplicateInstance {
			instance_id: instance.instance_id,
			transform,
		},
	);
}

pub(super) fn placement_menu(ui: &mut Ui, commands: &mut Vec<Message>, panel: &AnimationPanelState, path: &SymbolEditPath) {
	let definition_id = path.definition_id;
	let Some(def) = panel.definitions.iter().find(|d| d.definition_id == definition_id) else { return };
	ui.add_enabled_ui(!panel.playing && panel.authoring_header().is_some(), |ui| {
		if let Some(instance) = path.instance_path.last().and_then(|id| panel.instances.iter().find(|i| i.instance_id == *id && i.layer_id.is_some())) {
			if ui.button(i18n::tr_key(ui.ctx(), "symbols.duplicate")).clicked() {
				duplicate(commands, panel, instance);
				ui.close();
			}
		} else if def.layer_id.is_some() && ui.button(i18n::tr_key(ui.ctx(), "symbols.place")).clicked() {
			submit(
				commands,
				panel,
				SymbolEdit::PlaceInstance {
					definition_id,
					parent_layer_id: None,
					transform: Default::default(),
				},
			);
			ui.close();
		}
		if ui.button(i18n::tr_key(ui.ctx(), "timeline.new_clip")).clicked() {
			super::super::timeline::new_clip(ui, panel, definition_id);
			ui.close();
		}
	});
}

/// The layer strip and empty library both work before there is a definition.
/// Use the active selection even when a parent is collapsed in the layer tree.
pub(crate) fn selection_button(ui: &mut Ui, stores: &crate::stores::Stores, commands: &mut Vec<Message>, compact: bool) {
	let portfolio = &stores.portfolio;
	let Some(panel) = portfolio.documents.get(portfolio.active_document_index).and_then(|doc| portfolio.animation_panels.get(&doc.id)) else {
		return;
	};
	let selected = &stores.node_graph.selected;
	let single = selected.iter().next().filter(|_| selected.len() == 1);
	let entry = single.and_then(|id| portfolio.layer_cache.get(id));
	let instance = single.and_then(|id| panel.instances.iter().find(|i| i.layer_id == Some(id.0)));
	let can_edit = !panel.playing && panel.authoring_header().is_some();
	let enabled = can_edit && !selected.is_empty() && entry.is_none_or(|l| l.unlocked && l.in_selected_network);
	let label = i18n::tr_key(ui.ctx(), if instance.is_some() { "symbols.duplicate" } else { "symbols.convert" });
	let button = ui
		.add_enabled_ui(enabled, |ui| {
			if compact {
				controls::icon_button(ui, WorkbenchIcon::Symbol, label, false)
			} else {
				controls::compact_button(ui, label, false)
			}
		})
		.inner
		.on_disabled_hover_text(i18n::tr_key(ui.ctx(), "symbols.select_art"));
	let mut convert = button.clicked();
	workflow::context_menu(&button, |ui| {
		if ui.button(label).clicked() {
			convert = true;
			ui.close();
		}
		if let Some(parent) = entry.filter(|l| l.children_allowed) {
			for def in panel.definitions.iter().filter(|d| d.layer_id.is_some() && d.layer_id != Some(parent.id.0)) {
				if ui.button(format!("{} · {}", i18n::tr_key(ui.ctx(), "symbols.place_inside"), def.name)).clicked() {
					submit(
						commands,
						panel,
						SymbolEdit::PlaceInstance {
							definition_id: def.definition_id,
							parent_layer_id: Some(parent.id.0),
							transform: Default::default(),
						},
					);
					ui.close();
				}
			}
		}
	});
	if convert && enabled {
		if let Some(instance) = instance {
			duplicate(commands, panel, instance);
		} else {
			let name = entry
				.map(|l| l.alias.trim())
				.filter(|name| !name.is_empty())
				.map(str::to_owned)
				.unwrap_or_else(|| format!("{} {}", i18n::tr_key(ui.ctx(), "symbols.symbol_fallback"), panel.definitions.len() + 1));
			let layer_ids = selected.iter().map(|node| node.0).collect();
			submit(commands, panel, SymbolEdit::ConvertToSymbol { layer_ids, name, origin: [0., 0.] });
		}
	}
}
