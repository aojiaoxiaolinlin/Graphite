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
	assert_eq!(status(&[10, 20, 30, 40]), "Instance override · 0 tick");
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
	for label in ["F12", "character #10", "glow", "Instance override · 0 tick"] {
		h.get_by_label(label);
	}
	let enter = |path| Message::from(AnimationMessage::EnterSymbolEdit { document_id: DOC, path });
	for (label, command) in [
		("sword", enter(path(3, &[10, 20, 30]))),
		("hand", enter(path(2, &[10, 20]))),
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
	panel.instances.iter_mut().find(|i| i.instance_id == InstanceId(30)).unwrap().definition_name = long_name.into();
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
					h.get_by_label("glow");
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
