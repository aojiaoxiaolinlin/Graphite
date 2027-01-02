//! Context-sensitive, dockable inspectors for the rigging and export workspaces.
pub(crate) mod authoring;
mod export;
mod preview;
mod rig;
mod scene;

use crate::components::editor::Cx;
use crate::i18n::{Locale, context_locale, translate};
use crate::icons::WorkbenchIcon;
use crate::theme::{controls, tokens};
use egui::{Id, RichText, ScrollArea, TextWrapMode, Ui, vec2};
use graphite_editor::messages::animation::AnimationMessage;
use graphite_editor::messages::animation::panel::{AnimationPanelState, ClipPanelDetail, InstanceId, ParameterValue};
use graphite_editor::messages::animation::view::AnimationView;
use graphite_editor::messages::portfolio::workspace::DesktopWorkspace;
use graphite_editor::messages::prelude::Message;
use std::collections::BTreeMap;

type Parameters = BTreeMap<String, ParameterValue>;

struct Inspector<'a> {
	id: Id,
	locale: Locale,
	panel: &'a AnimationPanelState,
	player: Option<Result<&'a animation_player::Player, &'a str>>,
	view: &'a AnimationView,
	clip: &'a ClipPanelDetail,
	path: Vec<InstanceId>,
}

impl Inspector<'_> {
	fn tr(&self, key: &'static str) -> &'static str {
		translate(self.locale, key)
	}

	fn parameters(&self) -> Parameters {
		let mut params: Parameters = self.clip.rig.parameters.iter().map(|(key, param)| (key.clone(), param.default_value())).collect();
		if let Some(placement) = self.panel.instances.iter().find(|i| Some(&i.instance_id) == self.path.last()) {
			params.extend(placement.parameter_overrides.clone());
		}
		params
	}
}

fn heading(ui: &mut Ui, icon: WorkbenchIcon, label: &str) {
	ui.horizontal(|ui| {
		let (rect, _) = ui.allocate_exact_size(vec2(tokens::ICON_SIZE, tokens::ROW_HEIGHT), egui::Sense::hover());
		icon.paint(ui, rect.center(), tokens::ACCENT_PRIMARY);
		ui.label(RichText::new(label).strong().color(tokens::TEXT_PRIMARY));
	});
}

fn clip_picker(ui: &mut Ui, panel: &AnimationPanelState, view: &AnimationView, commands: &mut Vec<Message>) {
	let document_id = panel.document_id;
	let locale = context_locale(ui.ctx());
	let tr = |key| translate(locale, key);
	heading(ui, WorkbenchIcon::Symbol, tr("export.clip"));
	egui::ComboBox::from_id_salt(("workbench-clip", document_id))
		.width(ui.available_width())
		.truncate()
		.selected_text(panel.active_clip.as_ref().map_or(tr("export.clip"), |clip| &clip.name))
		.show_ui(ui, |ui| {
			for entry in &panel.clips {
				let active = panel.active_clip.as_ref().is_some_and(|clip| entry.clip_id == clip.clip_id);
				let option = ui
					.selectable_label(active, format!("{} · {}", entry.name, entry.definition_name))
					.on_hover_text(format!("#{}", entry.clip_id.0));
				if option.clicked() && !active {
					let mut options = view.options.clone();
					options.clip_id = Some(entry.clip_id);
					options.editing = options.editing.filter(|path| path.definition_id == entry.definition_id);
					commands.push(AnimationMessage::SetView { document_id, options }.into());
				}
			}
		})
		.response
		.accessible_name(tr("export.clip"));
}

pub(crate) fn show(ui: &mut Ui, cx: &mut Cx) {
	let body = ui.max_rect();
	ui.painter().rect_filled(body, 0., tokens::SURFACE_PANEL);
	let locale = context_locale(ui.ctx());
	let portfolio = &mut cx.stores.portfolio;
	let Some(doc) = portfolio.documents.get(portfolio.active_document_index).map(|d| d.id) else {
		controls::empty_state(ui, body, translate(locale, "timeline.empty_no_doc"));
		return;
	};
	let (Some(panel), Some(view)) = (portfolio.animation_panels.get(&doc), portfolio.animation_views.get(&doc)) else {
		controls::empty_state(ui, body, translate(locale, "timeline.waiting"));
		return;
	};
	let workspace = portfolio.panel_layout.desktop_workspace();
	let selected = &cx.stores.node_graph.selected;
	let quick = authoring::guide::Selection::new(panel, selected, !portfolio.layer_structure.is_empty());
	let layer = selected.iter().next().filter(|_| selected.len() == 1).map(|node| {
		let name = portfolio.layer_cache.get(node).map(|entry| entry.alias.as_str()).unwrap_or_default();
		(node.0, name)
	});
	let Some(clip) = panel.active_clip.as_ref() else {
		if workspace == DesktopWorkspace::Rigging {
			controls::style_controls(ui);
			ui.style_mut().wrap_mode = Some(TextWrapMode::Wrap);
			ScrollArea::vertical().id_salt(("rig-empty", doc)).show(ui, |ui| {
				quick.inspector(ui, panel, cx.commands);
				authoring::show(ui, panel, layer, cx.commands);
				if !panel.clips.is_empty() {
					clip_picker(ui, panel, view, cx.commands);
				}
			});
		} else if panel.clips.is_empty() {
			controls::empty_state(ui, body, translate(locale, "timeline.empty_no_clip"));
		} else {
			controls::style_controls(ui);
			controls::group(ui, tokens::SURFACE_PANEL, |ui| clip_picker(ui, panel, view, cx.commands));
		}
		return;
	};
	let exporting = portfolio.exporting();
	let player = portfolio.scene_preview.player(doc, &panel.document_revision);
	let id = Id::unique(("animation-inspector", workspace, doc, clip.clip_id));
	controls::style_controls(ui);
	ui.style_mut().wrap_mode = Some(TextWrapMode::Wrap);
	ui.spacing_mut().interact_size.y = tokens::ROW_HEIGHT;
	ui.spacing_mut().item_spacing = vec2(tokens::SPACE_XS, tokens::SPACE_XS);
	ScrollArea::vertical().id_salt(id).auto_shrink([false, false]).show(ui, |ui| {
		let mut path = panel.editing.as_ref().map(|edit| edit.instance_path.clone()).unwrap_or_default();
		if panel.editing.is_none() || (workspace == DesktopWorkspace::Export && path.is_empty()) {
			let roots = panel
				.instances
				.iter()
				.filter(|i| i.parent_definition_id.is_none() && i.clip_id == Some(clip.clip_id))
				.collect::<Vec<_>>();
			let key = Id::unique(("animation-placement", doc, clip.clip_id));
			let saved = ui.data(|data| data.get_temp::<InstanceId>(key));
			if let Some(mut selected) = roots.iter().find(|i| Some(i.instance_id) == saved).or(roots.first()).map(|i| i.instance_id) {
				if roots.len() > 1 {
					controls::group(ui, tokens::SURFACE_HEADER, |ui| {
						ui.horizontal_wrapped(|ui| {
							ui.label(translate(locale, "rig.instance"));
							for root in roots {
								let name = super::symbols::instance_name(panel, root.instance_id);
								if controls::compact_button(ui, &name, selected == root.instance_id)
									.on_hover_text(format!("#{}", root.instance_id.0))
									.clicked()
								{
									selected = root.instance_id;
									ui.data_mut(|data| data.insert_temp(key, selected));
								}
							}
						});
					});
				}
				path.push(selected);
			}
		}
		let inspector = Inspector {
			id: id.with(&path),
			locale,
			panel,
			player,
			view,
			clip,
			path,
		};
		if workspace == DesktopWorkspace::Rigging {
			quick.inspector(ui, panel, cx.commands);
			if !authoring::show(ui, panel, layer, cx.commands) {
				rig::show(ui, &inspector, cx.commands);
			}
		} else if let Some(request) = export::show(ui, &inspector, cx.commands, exporting) {
			match request {
				export::Request::Asset => portfolio.export_g2da = Some(doc),
				export::Request::Sequence(request) => portfolio.export_sequence = Some(request),
			}
		}
	});
}

#[cfg(test)]
mod tests;
