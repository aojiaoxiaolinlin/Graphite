//! Workbench actions shared by the main window, transport and contextual menus.
use super::editor::{self, Cx};
use crate::i18n::{self, translate};
use crate::theme::controls;
use egui::{Button, Event, Id, ImeEvent, Key, Modifiers, Response, Ui};
use graphite_editor::messages::animation::AnimationMessage;
use graphite_editor::messages::animation::panel::AnimationPanelState;
use graphite_editor::messages::animation::view::AnimationView;
use graphite_editor::messages::portfolio::workspace::DesktopWorkspace;
use graphite_editor::messages::prelude::{Message, WorkspaceMessage};

pub(crate) const PRESETS: [(DesktopWorkspace, &str, Key); 4] = [
	(DesktopWorkspace::Drawing, "workspace.drawing", Key::F5),
	(DesktopWorkspace::Animation, "workspace.animation", Key::F6),
	(DesktopWorkspace::Rigging, "workspace.rigging", Key::F7),
	(DesktopWorkspace::Export, "workspace.export", Key::F8),
];

pub(crate) const PLAY: Key = Key::F5;
pub(crate) const PREVIOUS: Key = Key::F6;
pub(crate) const NEXT: Key = Key::F7;
pub(crate) const ONION: Key = Key::F8;
pub(crate) const PARENT: Key = Key::F9;

pub(crate) fn transport(key: Key, panel: &AnimationPanelState, view: &AnimationView) -> AnimationMessage {
	let document_id = panel.document_id;
	let step = u64::from(view.timebase.ticks_per_frame().max(1));
	let end = panel.active_clip.as_ref().map_or(u64::MAX, |clip| u64::from(clip.duration));
	match key {
		PLAY => AnimationMessage::ToggleLivePreview,
		PREVIOUS => AnimationMessage::SetTick { tick: view.tick.saturating_sub(step) },
		NEXT => AnimationMessage::SetTick {
			tick: view.tick.saturating_add(step).min(end.max(view.tick)),
		},
		ONION => {
			let mut options = view.options.clone();
			options.onion_skin.enabled = !options.onion_skin.enabled;
			AnimationMessage::SetView { document_id, options }
		}
		PARENT => AnimationMessage::ReturnToParent { document_id },
		_ => unreachable!(),
	}
}

// Sample before widgets can consume the IME event or surrender focus. Check focus
// again after drawing so a text field activated this pass also owns its keys.
pub(crate) fn input_blocked(ui: &Ui) -> bool {
	let id = Id::unique("workbench-preedit");
	let mut composing = ui.data(|data| data.get_temp::<bool>(id)).unwrap_or_default();
	let mut blocked = composing || ui.ctx().text_edit_focused() || editor::last_frame(ui.ctx(), |frame| frame.text_field_focused || frame.menu_takes_keys);
	ui.input(|input| {
		blocked |= !input.focused || input.pointer.any_down();
		for event in &input.events {
			match event {
				Event::Ime(ImeEvent::Preedit { text, .. }) => {
					composing = !text.is_empty();
					blocked = true;
				}
				Event::Ime(ImeEvent::Commit(_)) | Event::WindowFocused(false) => {
					composing = false;
					blocked = true;
				}
				Event::Ime(_) => blocked = true,
				_ => {}
			}
		}
	});
	ui.data_mut(|data| data.insert_temp(id, composing));
	blocked
}

pub(crate) fn shortcuts(ui: &Ui, cx: &mut Cx) {
	let ctx = ui.ctx();
	if cx.stores.dialog.visible
		|| cx.stores.context_menu.open
		|| ctx.text_edit_focused()
		|| egui::Popup::is_any_open(ctx)
		|| ctx.memory(|memory| memory.top_modal_layer().is_some())
		|| editor::frame(ctx, |frame| frame.text_field_focused || frame.menu_takes_keys || frame.open_floating_menus > 0 || frame.pointer_locked)
	{
		return;
	}
	let portfolio = &cx.stores.portfolio;
	let mut play_requests: Vec<u64> = Vec::new();
	ui.input(|input| {
		for event in &input.events {
			let Event::Key {
				key,
				pressed: true,
				repeat: false,
				modifiers,
				..
			} = *event
			else {
				continue;
			};
			if modifiers == Modifiers::SHIFT {
				if let Some((preset, _, _)) = PRESETS.into_iter().find(|&(_, _, k)| k == key)
					&& preset != portfolio.panel_layout.desktop_workspace()
				{
					cx.commands.push(WorkspaceMessage::SwitchDesktopWorkspace { preset }.into());
				}
			} else if modifiers == Modifiers::NONE
				&& matches!(key, PLAY | PREVIOUS | NEXT | ONION | PARENT)
				&& let Some(doc) = portfolio.documents.get(portfolio.active_document_index)
				&& let (Some(panel), Some(view)) = (portfolio.animation_panels.get(&doc.id), portfolio.animation_views.get(&doc.id))
				&& if key == PARENT { panel.editing.is_some() } else { panel.active_clip.is_some() }
			{
				if key == PLAY {
					play_requests.push(view.tick);
				} else {
					cx.commands.push(transport(key, panel, view).into());
				}
			}
		}
	});
	if !play_requests.is_empty()
		&& let Some(doc) = portfolio.documents.get(portfolio.active_document_index)
		&& let Some(panel) = portfolio.animation_panels.get(&doc.id)
	{
		for tick in play_requests {
			super::panels::workbench::authoring::pose::request_play(ui.ctx(), panel, tick, cx.commands);
		}
	}
}

/// Register the popup with the native canvas hit-test as well as egui.
pub(crate) fn context_menu(response: &Response, contents: impl FnOnce(&mut Ui)) {
	if !response.secondary_clicked() && !response.context_menu_opened() {
		return;
	}
	if let Some(menu) = response.context_menu(|ui| {
		controls::style_controls(ui);
		ui.set_max_width(260.);
		contents(ui);
	}) {
		editor::frame(&response.ctx, |frame| {
			frame.floating_menus.push(menu.response.rect);
			frame.open_floating_menus += 1;
		});
	}
}

pub(crate) fn preset_menu(response: &Response, current: DesktopWorkspace, commands: &mut Vec<Message>) {
	context_menu(response, |ui| {
		let locale = i18n::context_locale(ui.ctx());
		for (preset, label, key) in PRESETS {
			if ui
				.add(Button::new(translate(locale, label)).shortcut_text(format!("Shift+{}", key.name())).selected(current == preset))
				.clicked()
			{
				if current != preset {
					commands.push(WorkspaceMessage::SwitchDesktopWorkspace { preset }.into());
				}
				ui.close();
			}
		}
	});
}
