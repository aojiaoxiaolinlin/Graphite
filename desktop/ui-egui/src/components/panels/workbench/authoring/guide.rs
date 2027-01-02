use super::*;
use graph_craft::document::NodeId;
use graphite_editor::messages::portfolio::workspace::DesktopWorkspace;
use graphite_editor::messages::prelude::{PortfolioMessage, WorkspaceMessage};
use std::collections::HashSet;

pub(super) fn recording(ui: &Ui, panel: &AnimationPanelState) -> bool {
	ui.data(|d| d.get_temp(Id::unique(("auto-key", panel.document_id)))).unwrap_or(false)
}

pub(crate) fn auto_button(ui: &mut Ui, panel: &AnimationPanelState, compact: bool) {
	let active = recording(ui, panel);
	let label = tr_key(ui.ctx(), "guide.auto");
	let text = egui::RichText::new(if compact { "" } else { label })
		.strong()
		.color(if active { egui::Color32::WHITE } else { tokens::TEXT_PRIMARY });
	let mut button = egui::Button::new(text).selected(active);
	if active {
		button = button.fill(egui::Color32::from_rgb(173, 48, 74));
	}
	let response = if compact {
		let (rect, response) = ui.allocate_exact_size(egui::Vec2::splat(22.), egui::Sense::click());
		response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
		let color = if active { egui::Color32::from_rgb(255, 85, 103) } else { tokens::TEXT_SECONDARY };
		ui.painter().circle_stroke(rect.center(), 8., egui::Stroke::new(1.5, color));
		if active || response.hovered() {
			ui.painter().circle_filled(rect.center(), 5., color);
		}
		response.on_hover_text(label)
	} else {
		ui.add(button)
	};
	let button_rect = response.rect;
	let clicked = response.on_hover_text(tr_key(ui.ctx(), "guide.pose_hint")).clicked();
	let next_active = if clicked { !active } else { active };
	if clicked {
		ui.data_mut(|d| d.insert_temp(Id::unique(("auto-key", panel.document_id)), next_active));
	}
	pose::update_snapshot(|snap| {
		snap.auto_key = next_active;
		snap.auto_key_button_rect = Some(pose::rect_array(button_rect));
	});
}

fn switch(commands: &mut Vec<Message>, preset: DesktopWorkspace) {
	commands.push(WorkspaceMessage::SwitchDesktopWorkspace { preset }.into());
}

fn demo(ui: &mut Ui, commands: &mut Vec<Message>) -> bool {
	if !button(ui, "guide.demo") {
		return false;
	}
	commands.push(
		PortfolioMessage::OpenLegacyDocumentFile {
			document_name: Some(tr_key(ui.ctx(), "guide.title").into()),
			document_path: None,
			document_serialized_content: include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../tools/graphite-animation-export/examples/knight-swing.graphite")).to_owned(),
		}
		.into(),
	);
	switch(commands, DesktopWorkspace::Animation);
	true
}

pub(crate) fn examples(ui: &mut Ui, commands: &mut Vec<Message>) {
	demo(ui, commands);
	ui.menu_button(tr_key(ui.ctx(), "guide.examples"), |ui| {
		if demo(ui, commands) {
			ui.close();
		}
	});
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Step {
	Draw,
	Build,
	Bind,
	Pose,
	Keyed,
}

fn next(panel: &AnimationPanelState, artwork: bool) -> Step {
	if !artwork && panel.definitions.iter().all(|d| d.layer_id.is_none() && d.slot_count == 0) {
		return Step::Draw;
	}
	let Some((_, rig)) = panel.authoring_rig().filter(|(_, r)| !r.joints.is_empty()) else {
		return Step::Build;
	};
	if rig.meshes.is_empty() {
		return Step::Bind;
	}
	if panel.active_clip.as_ref().is_some_and(|c| !c.curves.is_empty()) {
		Step::Keyed
	} else {
		Step::Pose
	}
}

pub(crate) struct Selection<'a> {
	layers: &'a HashSet<NodeId>,
	reason: Option<&'static str>,
}

impl<'a> Selection<'a> {
	pub(crate) fn new(panel: &AnimationPanelState, layers: &'a HashSet<NodeId>, artwork: bool) -> Self {
		let reason = match next(panel, artwork) {
			Step::Draw => Some("guide.empty"),
			Step::Build => Some("guide.no_bones"),
			_ if layers.is_empty() => Some("guide.select"),
			_ if panel.authoring_rig().is_some_and(|(owner, rig)| {
				layers.iter().all(|node| {
					let whole = panel.instances.iter().any(|i| i.definition_id == owner && i.layer_id == Some(node.0))
						|| panel.definitions.iter().any(|d| d.definition_id == owner && d.layer_id == Some(node.0));
					let mut found = false;
					for slot in &rig.slots {
						for (name, layer) in &slot.attachments {
							if layer.is_some() && (whole || *layer == Some(node.0)) {
								found = true;
								if !rig.meshes.iter().any(|m| m.slot == slot.slot && &m.attachment == name) {
									return false;
								}
							}
						}
					}
					found
				})
			}) =>
			{
				Some("guide.bound")
			}
			_ => None,
		};
		Self { layers, reason }
	}

	fn bind(&self, ui: &Ui, panel: &AnimationPanelState, commands: &mut Vec<Message>) {
		if self.reason.is_some() || panel.playing {
			return;
		}
		let Some((definition_id, _)) = panel.authoring_rig() else { return };
		let Some(transaction) = panel.authoring_header() else { return };
		let layer_ids = self.layers.iter().map(|id| id.0).collect();
		commands.push(
			AnimationMessage::QuickBind {
				transaction,
				definition_id,
				layer_ids,
				name: tr_key(ui.ctx(), "guide.rig").into(),
			}
			.into(),
		);
		if let Some((id, _, _)) = target(panel) {
			editor::keep_state(ui, id, Tool { mode: Mode::Rest, selected: None });
		}
	}

	pub(crate) fn inspector(&self, ui: &mut Ui, panel: &AnimationPanelState, commands: &mut Vec<Message>) {
		if let Some(reason) = self.reason {
			ui.label(tr_key(ui.ctx(), reason));
		} else if ui.add_enabled(!panel.playing, egui::Button::new(tr_key(ui.ctx(), "guide.quick")).selected(true)).clicked() {
			self.bind(ui, panel, commands);
		}
	}
}

fn build(ui: &Ui, panel: &AnimationPanelState, commands: &mut Vec<Message>) {
	switch(commands, DesktopWorkspace::Rigging);
	if panel.playing {
		commands.push(AnimationMessage::DisableLivePreview.into());
	}
	let id = if let Some((id, _, _)) = target(panel) {
		id
	} else if let Some(d) = panel.definitions.first() {
		commands.push(
			AnimationMessage::EnterSymbolEdit {
				document_id: panel.document_id,
				path: SymbolEditPath {
					definition_id: d.definition_id,
					instance_path: vec![],
				},
			}
			.into(),
		);
		Id::unique(("rig-tool", panel.document_id, d.definition_id))
	} else {
		return;
	};
	editor::keep_state(ui, id, Tool { mode: Mode::Build, selected: None });
}

pub(crate) fn steps(ui: &mut Ui, panel: Option<&AnimationPanelState>, layers: &HashSet<NodeId>, artwork: bool, commands: &mut Vec<Message>) {
	let id = Id::unique("animation-guide-collapsed");
	let folded = ui.data(|data| data.get_temp::<bool>(id)).unwrap_or_default();
	if button(ui, if folded { "guide.open" } else { "guide.hide" }) {
		ui.data_mut(|data| data.insert_temp(id, !folded));
	}
	if folded {
		return;
	}
	let Some(panel) = panel else {
		ui.label(tr_key(ui.ctx(), "guide.empty"));
		return;
	};
	let selection = Selection::new(panel, layers, artwork);
	let current = if selection.reason.is_none() { Step::Bind } else { next(panel, artwork) };
	let reserve = |ui: &mut Ui, key| {
		let text = ui
			.painter()
			.layout_no_wrap(tr_key(ui.ctx(), key).into(), egui::FontId::proportional(tokens::FONT_MD), tokens::TEXT_PRIMARY);
		if ui.cursor().min.x + text.size().x + 22. > ui.max_rect().right().min(ui.clip_rect().right()) {
			ui.end_row();
		}
	};
	let step = |ui: &mut Ui, key, active| {
		reserve(ui, key);
		controls::compact_button(ui, tr_key(ui.ctx(), key), active)
	};
	if step(ui, "guide.draw", current == Step::Draw).clicked() {
		switch(commands, DesktopWorkspace::Drawing);
	}
	if step(ui, "guide.build", current == Step::Build).on_hover_text(tr_key(ui.ctx(), "guide.build_hint")).clicked() {
		build(ui, panel, commands);
	}
	if step(ui, "guide.bind", current == Step::Bind)
		.on_hover_text(tr_key(ui.ctx(), selection.reason.unwrap_or("guide.quick")))
		.clicked()
	{
		if selection.reason.is_none() {
			selection.bind(ui, panel, commands);
		} else if current == Step::Build {
			build(ui, panel, commands);
		} else {
			switch(commands, DesktopWorkspace::Rigging);
		}
	}
	if step(ui, if current == Step::Keyed { "guide.done" } else { "guide.pose" }, matches!(current, Step::Pose | Step::Keyed)).clicked() {
		switch(commands, DesktopWorkspace::Animation);
	}
	reserve(ui, "guide.auto");
	auto_button(ui, panel, false);
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::i18n::{DEFAULT_CATALOG, Locale, TextCatalog};
	use graphite_editor::messages::animation::panel::ClipId;
	use graphite_editor::messages::prelude::DocumentId;

	#[test]
	fn guide_tracks_artwork_bones_skins_then_curve_keys_in_both_locales() {
		let doc = DocumentId(1);
		let empty = AnimationPanelState::new(doc, "a".into(), &Default::default(), false, None, None);
		assert_eq!(next(&empty, false), Step::Draw);
		assert_eq!(next(&empty, true), Step::Build);
		let project: serde_json::Value = serde_json::from_str(include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/../../tools/graphite-animation-export/examples/knight-swing.graphite"
		)))
		.unwrap();
		let animation = serde_json::from_value(project["animation"].clone()).unwrap();
		let mut panel = AnimationPanelState::new(doc, "b".into(), &animation, false, Some(ClipId(101)), None);
		assert!(panel.looping);
		assert_eq!(next(&panel, true), Step::Keyed);
		panel.active_clip.as_mut().unwrap().curves.clear();
		assert_eq!(next(&panel, true), Step::Pose);
		std::sync::Arc::make_mut(&mut panel.active_clip.as_mut().unwrap().rig).meshes.clear();
		assert_eq!(next(&panel, true), Step::Bind);
		let entries = DEFAULT_CATALOG.entries().iter().filter(|e| e.key.starts_with("guide."));
		assert!(entries.clone().count() >= 20);
		for entry in entries {
			for &language in Locale::ALL {
				assert!(DEFAULT_CATALOG.lookup(language, entry.key).is_some_and(|v| !v.is_empty()));
			}
		}
	}
}
