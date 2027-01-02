use super::*;
use crate::components::editor::{self, Editor};
use crate::{i18n, theme};
use egui::{Event, Modifiers, PointerButton, Shape};
use egui_kittest::{Harness, kittest::Queryable};
use graphite_editor::messages::animation::panel::{ClipId, OffsetOverride};
use graphite_editor::messages::animation::view::{AnimationView, AnimationViewOptions};
use graphite_editor::messages::app_window::app_window_message_handler::AppWindowPlatform;
use graphite_editor::messages::frontend::utility_types::DocumentInfo;
use graphite_editor::messages::layout::utility_types::layout_widget::{Layout, LayoutGroup};
use graphite_editor::messages::layout::utility_types::widgets::button_widgets::TextButton;
use graphite_editor::messages::portfolio::utility_types::PanelType;
use graphite_editor::messages::prelude::DocumentId;
use graphite_wasm_wrapper::EditorCommand;

const DOC: DocumentId = DocumentId(1);

fn path(definition: u64, ids: &[u64]) -> SymbolEditPath {
	SymbolEditPath {
		definition_id: DefinitionId(definition),
		instance_path: ids.iter().copied().map(InstanceId).collect(),
	}
}

fn swing() -> AnimationPanelState {
	let project: serde_json::Value = serde_json::from_str(include_str!("../../../../../../../editor/src/messages/portfolio/document/storage_tests/fixtures/swing.graphite")).unwrap();
	let animation = serde_json::from_value(project["animation"].clone()).unwrap();
	let editing = Some(path(4, &[10, 20, 30, 40]));
	let mut panel = AnimationPanelState::new(DOC, String::new(), &animation, false, Some(ClipId(104)), editing);
	let actor = panel.instances.iter_mut().find(|entry| entry.instance_id == InstanceId(10)).unwrap();
	actor.offset_overrides.push(OffsetOverride {
		path: vec![InstanceId(20), InstanceId(30), InstanceId(40)],
		offset: 0,
	});
	panel
}

#[test]
fn scene_counts_include_repeated_nested_placements_and_offsets_are_path_specific() {
	let mut panel = swing();
	assert_eq!(panel.definitions.iter().find(|d| d.definition_id == DefinitionId(3)).unwrap().instance_count, 1);
	assert_eq!(scene_count(&panel, DefinitionId(3)), 2);
	let mut hand = instance(&panel, InstanceId(20)).unwrap().clone();
	hand.instance_id = InstanceId(21);
	panel.instances.push(hand);
	assert_eq!(scene_count(&panel, DefinitionId(4)), 4);
	let status = |ids: &[u64]| instance_status(&panel, &path(4, ids).instance_path, Locale::EnUs).unwrap().0;
	assert_eq!(status(&[10, 20, 30, 40]), "Instance override · F0");
	assert_eq!(status(&[10, 20, 30]), "Inherited");
	assert_eq!(status(&[10, 21, 30, 40]), "Inherited");
	assert_eq!(status(&[11]), "Instance override");
	assert_eq!(status(&[11, 20, 30, 40]), "Inherited", "wind belongs to the root");
}

fn window(include_timeline: bool) -> Harness<'static, Editor> {
	let mut editor = Editor::default();
	editor.stores.app_window.platform = AppWindowPlatform::Windows;
	let menus = ["File", "Edit", "Layer", "Select", "View", "Window", "Help"].map(|name| TextButton::new(name).widget_instance());
	editor.stores.menu_bar_layout = Layout(vec![LayoutGroup::row(menus.to_vec())]);
	let portfolio = &mut editor.stores.portfolio;
	portfolio.documents.push(DocumentInfo {
		id: DOC,
		name: "swing".into(),
		path: None,
		is_saved: true,
		session: None,
		session_token: None,
	});
	let panel = swing();
	let view = AnimationView {
		document_id: DOC,
		timebase: panel.timebase,
		tick: 12_000,
		options: AnimationViewOptions {
			editing: panel.editing.clone(),
			..Default::default()
		},
		total_tracks: 0,
		tracks: Vec::new(),
	};
	portfolio.animation_panels.insert(DOC, Box::new(panel));
	portfolio.animation_views.insert(DOC, Box::new(view));
	Harness::builder()
		.with_size(vec2(1160., 800.))
		// The existing timeline contains unnamed combo boxes and spin buttons.
		.with_accessibility_check(!include_timeline)
		.with_context_setup(|ctx| {
			ctx.set_fonts(theme::font_definitions());
			theme::register(ctx);
			i18n::set_context_locale(ctx, Locale::EnUs);
		})
		.build_ui_state(|ui, editor: &mut Editor| editor.ui(ui), editor)
}

#[test]
fn top_bar_navigates_the_active_path_and_switches_only_the_dock_tree() {
	let mut h = window(true);
	h.run();
	h.check_accessibility();
	for label in ["F12", "character 1", "glow 1", "Instance override · F0"] {
		h.get_by_label(label);
	}
	let enter = |path| Message::from(AnimationMessage::EnterSymbolEdit { document_id: DOC, path });
	for (label, command) in [
		("sword 1", enter(path(3, &[10, 20, 30]))),
		("hand 1", enter(path(2, &[10, 20]))),
		("Shared definition × 2", enter(path(4, &[]))),
		("Scene", AnimationMessage::ExitSymbolEdit { document_id: DOC }.into()),
	] {
		h.state_mut().commands.clear();
		h.get_by_label(label).click();
		h.run();
		assert_eq!(h.state().commands, [command]);
	}
	for (label, preset) in [("Animation", DesktopWorkspace::Animation), ("Drawing", DesktopWorkspace::Drawing)] {
		h.state_mut().commands.clear();
		h.get_by_label(label).click();
		h.run();
		assert_eq!(h.state().commands, [Message::from(WorkspaceMessage::SwitchDesktopWorkspace { preset })]);
		h.state_mut().stores.portfolio.panel_layout.switch_desktop_workspace(preset).unwrap();
		h.step();
		h.run();
		editor::frame(&h.ctx, |frame| {
			let panel = |kind| frame.panels.iter().find(|p| p.active == Some(kind)).map(|p| p.body);
			let canvas = panel(PanelType::Document).unwrap();
			if preset == DesktopWorkspace::Animation {
				let library = panel(PanelType::Symbols).unwrap();
				let timeline = panel(PanelType::Timeline).unwrap();
				assert!(timeline.top() > canvas.bottom() && library.left() > canvas.right());
				assert_eq!(timeline.x_range(), canvas.union(library).x_range());
			} else {
				assert!(panel(PanelType::Timeline).is_none());
				assert!(panel(PanelType::Inspector).is_some());
			}
		});
	}
}

#[test]
fn mixed_names_and_window_drag_survive_locale_size_and_scale_changes() {
	let mut h = window(false);
	let panel = h.state_mut().stores.portfolio.animation_panels.get_mut(&DOC).unwrap();
	let long_name = "右手长剑 / Sword · Blade highlight";
	panel.instances.iter_mut().find(|i| i.instance_id == InstanceId(30)).unwrap().alias = long_name.into();
	for scale in [1., 1.25, 1.5, 2.] {
		h.set_pixels_per_point(scale);
		h.step();
		for &locale in Locale::ALL {
			let previous = context_locale(&h.ctx);
			if previous != locale {
				h.get_by_label(translate(previous, "locale.switch_tooltip")).click();
				h.run();
			}
			assert_eq!(context_locale(&h.ctx), locale);
			for width in [320., 480., 800., 1280.] {
				h.set_size(vec2(width, 800.));
				h.step();
				h.run();
				assert!((h.output().pixels_per_point - scale).abs() < 0.001);
				h.get_by_label(translate(locale, "workspace.animation"));
				h.get_by_label(long_name);
				h.get_by_label("F12");
				let (drag, top) = editor::frame(&h.ctx, |frame| (frame.window_frame.unwrap(), frame.panels[0].body.top()));
				let mut labels = Vec::new();
				for clipped in &h.output().shapes {
					let Shape::Text(text) = &clipped.shape else { continue };
					let bounds = text.visual_bounding_rect();
					if bounds.top() < drag.bottom() || bounds.top() >= top {
						continue;
					}
					let label = text.galley.text();
					assert!(
						!text.galley.elided && clipped.clip_rect.expand(1.).contains_rect(bounds) && bounds.bottom() <= top,
						"{label} at {bounds:?} clipped by {:?} ({width}, {scale})",
						clipped.clip_rect
					);
					for (other, area) in &labels {
						assert!(!bounds.shrink(0.5).intersects(*area), "{label} overlaps {other}");
					}
					labels.push((label, bounds));
				}
				assert!(labels.len() >= 10);
				let pos = drag.left_center() + vec2(12., 0.);
				h.state_mut().commands.clear();
				for pressed in [true, false] {
					h.input_mut().events.extend([
						Event::PointerMoved(pos),
						Event::PointerButton {
							pos,
							button: PointerButton::Primary,
							pressed,
							modifiers: Modifiers::NONE,
						},
					]);
					h.step();
				}
				assert!(h.state().commands.contains(&Message::from(EditorCommand::AppWindowDrag {})));
			}
		}
	}
}

#[test]
fn four_workspaces_keep_the_path_and_fold_the_inspector_without_changing_docks() {
	let mut h = window(true);
	for &locale in Locale::ALL {
		i18n::set_context_locale(&h.ctx, locale);
		for scale in [1., 1.25, 1.5, 2.] {
			h.set_pixels_per_point(scale);
			h.step();
			for width in [320., 480., 800., 1280.] {
				h.set_size(vec2(width, 850.));
				h.step();
				h.run();
				for (preset, key) in [
					(DesktopWorkspace::Animation, "workspace.animation"),
					(DesktopWorkspace::Rigging, "workspace.rigging"),
					(DesktopWorkspace::Export, "workspace.export"),
					(DesktopWorkspace::Drawing, "workspace.drawing"),
				] {
					h.state_mut().commands.clear();
					let button = h.get_by_role_and_label(egui::Role::Button, translate(locale, key));
					assert!(button.rect().right() <= width);
					button.click();
					h.run();
					assert_eq!(h.state().commands, [Message::from(WorkspaceMessage::SwitchDesktopWorkspace { preset })]);
					h.state_mut().stores.portfolio.panel_layout.switch_desktop_workspace(preset).unwrap();
					h.step();
					h.run();
					assert!((h.output().pixels_per_point - scale).abs() < 0.001);
					let store = &h.state().stores.portfolio;
					assert_eq!(store.animation_views[&DOC].tick, 12000);
					assert_eq!(store.animation_panels[&DOC].editing, Some(path(4, &[10, 20, 30, 40])));
					h.get_by_label("glow 1");
					let narrow = width < 720.;
					let docks = store.panel_layout.clone();
					let inspector = || {
						editor::frame(&h.ctx, |frame| {
							let panel = |kind| frame.panels.iter().find(|p| p.active == Some(kind)).map(|p| p.body);
							let canvas = panel(PanelType::Document).unwrap();
							assert!(canvas.width() >= width * 0.5 && canvas.is_positive());
							if preset != DesktopWorkspace::Drawing {
								assert!(panel(PanelType::Timeline).unwrap().top() > canvas.bottom());
							}
							panel(PanelType::Inspector)
						})
					};
					let area = inspector();
					if narrow {
						assert!(area.is_none());
						for open in [true, false] {
							h.get_by_role_and_label(egui::Role::Button, translate(locale, "workspace.panels")).click();
							h.run();
							assert_eq!(h.state().stores.portfolio.panel_layout, docks);
							let visible = editor::frame(&h.ctx, |frame| frame.panels.iter().any(|p| matches!(p.active, Some(PanelType::Inspector | PanelType::Symbols))));
							assert_eq!(visible, open);
						}
					} else if matches!(preset, DesktopWorkspace::Rigging | DesktopWorkspace::Export) {
						let label = if preset == DesktopWorkspace::Rigging { "rig.hierarchy" } else { "export.diagnostics" };
						let rect = h.get_by_label(translate(locale, label)).rect();
						assert!(area.unwrap().expand(1.).contains_rect(rect), "{preset:?} {width} {scale} {locale:?} {rect:?} {area:?}");
					}
				}
			}
		}
	}
}

#[test]
fn folded_docks_still_allow_access_to_the_layers_group() {
	let mut h = window(true);
	h.set_size(vec2(480., 800.));
	h.step();
	h.run();
	let original = h.state().stores.portfolio.panel_layout.clone();
	h.get_by_role_and_label(egui::Role::Button, "Panels").click();
	h.run();
	h.get_by_role_and_label(egui::Role::ComboBox, "Panels").click();
	h.run();
	h.get_by_label("Layers").click();
	h.run();
	editor::frame(&h.ctx, |frame| assert!(frame.panels.iter().any(|p| p.active == Some(PanelType::Layers))));
	assert_eq!(h.state().stores.portfolio.panel_layout, original);
}

#[test]
fn timeline_curve_selection_survives_unmount_and_redocking() {
	let mut h = window(true);
	h.set_size(vec2(1280., 1240.));
	let store = &mut h.state_mut().stores.portfolio;
	store.animation_panels.insert(DOC, Box::new(crate::components::panels::timeline::swing_panel()));
	store.animation_views.get_mut(&DOC).unwrap().options = AnimationViewOptions {
		clip_id: Some(ClipId(101)),
		..Default::default()
	};
	store.panel_layout.switch_desktop_workspace(DesktopWorkspace::Animation).unwrap();
	h.step();
	h.run();
	h.get_by_role_and_label(egui::Role::Button, "arm.rotation").click();
	h.run();
	for preset in [DesktopWorkspace::Drawing, DesktopWorkspace::Rigging, DesktopWorkspace::Export, DesktopWorkspace::Animation] {
		h.state_mut().stores.portfolio.panel_layout.switch_desktop_workspace(preset).unwrap();
		h.step();
		h.run();
		if preset != DesktopWorkspace::Drawing {
			// The footer echoes the selected curve even if the tracks are scrolled.
			h.get_by_role_and_label(egui::Role::Label, "arm.rotation");
		}
	}
}

#[test]
fn artist_workflow_shortcuts_and_breadcrumb_menus_at_each_scale() {
	use egui::Key;
	let mut h = window(true);
	h.set_size(vec2(480., 840.));
	h.state_mut().stores.portfolio.animation_views.get_mut(&DOC).unwrap().tick = 4000;
	h.state_mut().stores.portfolio.panel_layout.switch_desktop_workspace(DesktopWorkspace::Export).unwrap();
	for &locale in Locale::ALL {
		i18n::set_context_locale(&h.ctx, locale);
		for scale in [1., 1.25, 1.5, 2.] {
			h.set_pixels_per_point(scale);
			h.step();
			h.run();
			for (preset, _, key) in workflow::PRESETS {
				h.state_mut().commands.clear();
				h.key_press_modifiers(Modifiers::SHIFT, key);
				h.run();
				assert_eq!(h.state().commands, [Message::from(WorkspaceMessage::SwitchDesktopWorkspace { preset })]);
				h.state_mut().stores.portfolio.panel_layout.switch_desktop_workspace(preset).unwrap();
				h.step();
				h.run();
			}
			let mut options = h.state().stores.portfolio.animation_views[&DOC].options.clone();
			options.onion_skin.enabled = true;
			for (key, command) in [
				(Key::F5, AnimationMessage::ToggleLivePreview),
				(Key::F6, AnimationMessage::SetTick { tick: 3000 }),
				(Key::F7, AnimationMessage::SetTick { tick: 5000 }),
				(Key::F8, AnimationMessage::SetView { document_id: DOC, options }),
				(Key::F9, AnimationMessage::ReturnToParent { document_id: DOC }),
			] {
				h.state_mut().commands.clear();
				h.key_press(key);
				h.run();
				assert_eq!(h.state().commands, [Message::from(command)], "{key:?} {locale:?} {scale}");
			}
			h.state_mut().commands.clear();
			h.get_by_label("glow 1").click_secondary();
			h.run();
			let locate = h.get_by_label(translate(locale, "symbols.locate"));
			assert!(locate.rect().right() <= 480.);
			locate.click();
			h.run();
			assert_eq!(
				h.state().commands,
				[
					AnimationMessage::EnterSymbolEdit {
						document_id: DOC,
						path: path(1, &[10])
					}
					.into(),
					WorkspaceMessage::SwitchDesktopWorkspace { preset: DesktopWorkspace::Animation }.into(),
				]
			);
		}
	}
}

#[test]
fn artist_workflow_blocks_every_key_in_text_and_preedit_including_commit_pass() {
	use egui::{ImeEvent, Key};
	let mut editor = window(true);
	let state = std::mem::take(editor.state_mut());
	let mut h = Harness::builder()
		.with_size(vec2(420., 200.))
		.with_context_setup(|ctx| ctx.set_fonts(theme::font_definitions()))
		.build_ui_state(
			|ui, (editor, text, focus): &mut (Editor, String, bool)| {
				let blocked = workflow::input_blocked(ui);
				let label = ui.label("Marker");
				let response = ui.text_edit_singleline(text).labelled_by(label.id);
				if *focus {
					response.request_focus();
				} else {
					response.surrender_focus();
				}
				if !blocked {
					workflow::shortcuts(
						ui,
						&mut Cx {
							stores: &mut editor.stores,
							commands: &mut editor.commands,
						},
					);
				}
			},
			(state, String::new(), true),
		);
	h.run();
	h.state_mut().0.commands.clear();
	let keys = || {
		workflow::PRESETS
			.into_iter()
			.map(|(_, _, key)| (Modifiers::SHIFT, key))
			.chain([Key::F5, Key::F6, Key::F7, Key::F8, Key::F9].map(|key| (Modifiers::NONE, key)))
	};
	for (modifiers, key) in keys() {
		h.key_press_modifiers(modifiers, key);
		h.run();
	}
	assert!(h.ctx.text_edit_focused());
	assert!(h.state().0.commands.is_empty());
	h.state_mut().2 = false;
	h.step();
	h.input_mut().events.push(Event::Ime(ImeEvent::Preedit {
		text: "剑".into(),
		active_range_chars: None,
	}));
	h.step();
	for (modifiers, key) in keys() {
		h.key_press_modifiers(modifiers, key);
		h.run();
	}
	h.input_mut().events.push(Event::Ime(ImeEvent::Commit("剑".into())));
	h.key_press(Key::F5);
	h.run();
	assert!(h.state().0.commands.is_empty());
	h.key_press(Key::F5);
	h.run();
	assert_eq!(h.state().0.commands, [Message::from(AnimationMessage::ToggleLivePreview)]);
}

#[test]
fn artist_workflow_override_modal_and_restore_are_scoped_to_the_selected_actor() {
	use graphite_editor::messages::animation::view::InstanceEdit;
	let mut h = window(true);
	h.run();
	h.get_by_label("glow 1").click_secondary();
	h.run();
	h.get_by_label("Edit this instance only").click();
	h.run();
	h.get_by_label("Apply override");
	h.state_mut().commands.clear();
	h.key_press(egui::Key::F5);
	h.run();
	assert!(h.state().commands.is_empty(), "{:?}", h.state().commands);
	h.get_by_label("Apply override").click();
	h.run();
	let edit = |edit| {
		Message::from(AnimationMessage::EditInstance {
			document_id: DOC,
			revision: String::new(),
			path: path(4, &[10, 20, 30, 40]),
			edit,
		})
	};
	assert_eq!(h.state().commands, [edit(InstanceEdit::Offset(0))]);
	h.state_mut().commands.clear();
	h.get_by_label("Restore inheritance").click();
	h.run();
	assert_eq!(h.state().commands, [edit(InstanceEdit::Restore)]);
}

#[test]
fn artist_workflow_frame_12_shared_scope_redraw_and_undo_in_the_main_window() {
	use crate::components::panels::timeline::swing_panel;
	use graphite_editor::messages::prelude::DocumentMessage;
	let mut h = window(true);
	h.set_size(vec2(1280., 1120.));
	let store = &mut h.state_mut().stores.portfolio;
	store.panel_layout.switch_desktop_workspace(DesktopWorkspace::Animation).unwrap();
	store.animation_panels.insert(DOC, Box::new(swing_panel()));
	let view = store.animation_views.get_mut(&DOC).unwrap();
	view.options = AnimationViewOptions {
		clip_id: Some(ClipId(101)),
		..Default::default()
	};
	view.tick = 11000;
	h.step();
	h.run();
	h.state_mut().commands.clear();
	h.key_press(egui::Key::F7);
	h.run();
	assert_eq!(h.state().commands, [Message::from(AnimationMessage::SetTick { tick: 12000 })]);
	// Apply the playhead notification, as the desktop bridge does.
	h.state_mut().stores.portfolio.animation_views.get_mut(&DOC).unwrap().tick = 12000;
	h.step();
	h.run();
	assert!(h.query_all_by_label("F12").count() >= 2);
	h.get_by_label("sword · Shared definition × 2");
	h.get_by_label("character 2 · Instance override");
	h.state_mut().commands.clear();
	h.get_by_label("armArt · smear").click_secondary();
	h.run();
	h.key_press(egui::Key::F6);
	h.run();
	assert!(h.state().commands.is_empty());
	h.get_by_label("Redraw F12 · redrawn").click();
	h.run();
	h.get_by_label("Undo").click();
	h.run();
	assert_eq!(
		h.state().commands,
		[
			AnimationMessage::RedrawFrame {
				clip_id: ClipId(101),
				slot: "armArt".into(),
				tick: 12000,
				attachment: "redrawn".into()
			}
			.into(),
			DocumentMessage::Undo.into(),
		]
	);
}

#[test]
fn guide_reopens_at_each_scale_and_demo_opens_a_new_animation_tab() {
	let mut h = window(true);
	h.state_mut().stores.portfolio.panel_layout.switch_desktop_workspace(DesktopWorkspace::Animation).unwrap();
	for &locale in Locale::ALL {
		i18n::set_context_locale(&h.ctx, locale);
		let tr = |key| translate(locale, key);
		for (width, scale) in [(320., 2.), (480., 1.5), (960., 1.25), (1300., 1.)] {
			h.set_pixels_per_point(scale);
			h.step();
			h.set_size(vec2(width, 840.));
			h.step();
			h.run();
			let mut rects = Vec::new();
			for key in ["guide.hide", "guide.draw", "guide.build", "guide.bind", "guide.pose"] {
				let rect = h.get_by_label(tr(key)).rect();
				assert!(rect.left() >= 0. && rect.right() <= width, "{key} at {width}: {rect:?}");
				assert!(rects.iter().all(|r| !rect.intersects(*r)));
				rects.push(rect);
			}
			h.get_by_label(tr("guide.hide")).click();
			h.run();
			assert!(h.query_by_label(tr("guide.draw")).is_none());
			h.get_by_label(tr("guide.open")).click();
			h.run();
			h.get_by_label(tr("guide.draw"));
		}
		h.state_mut().commands.clear();
		h.get_by_label(tr("guide.demo")).click();
		h.run();
		let [
			Message::Portfolio(graphite_editor::messages::prelude::PortfolioMessage::OpenLegacyDocumentFile {
				document_path: None,
				document_serialized_content,
				..
			}),
			Message::Portfolio(graphite_editor::messages::prelude::PortfolioMessage::Workspace(WorkspaceMessage::SwitchDesktopWorkspace { preset: DesktopWorkspace::Animation })),
		] = h.state().commands.as_slice()
		else {
			panic!("demo commands: {:?}", h.state().commands);
		};
		assert!(document_serialized_content.contains("sword_pass"));
	}
}
