use super::containers::{slot, tool_shelf};
use super::style::DocumentStyle;
use super::{BUTTONS, SWATCHES, TOOLS};
use crate::components::editor::Cx;
use crate::components::layout::place;
use crate::components::layout::scrollbar::{self, Look};
use crate::components::panels::workbench::authoring::{self, Mode as RigMode};
use crate::components::widgets::labels::separator;
use crate::components::widgets::widget_layout::SpanStyle;
use crate::components::widgets::widget_span;
use crate::i18n::tr_key;
use crate::icons::WorkbenchIcon;
use crate::theme::controls;
use crate::utility_functions::context_menu_areas;
use egui::{Id, Rect, ScrollArea, Sense, Ui, UiBuilder, pos2, vec2};
use graphite_editor::messages::context_menu::ContextMenuArea;
use graphite_editor::messages::layout::utility_types::layout_widget::{Layout, LayoutGroup, LayoutTarget, Widget};
use graphite_editor::messages::portfolio::workspace::DesktopWorkspace;
use graphite_wasm_wrapper::EditorCommand;

/// Action executed when a dedicated non-Drawing workspace shelf tool is activated.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WorkspaceShelfAction {
	/// Rigging authoring mode (Draw bones / Rest pose / Skin weights / Trial pose preview).
	RigMode(RigShelfMode),
	/// Animation default posing mode (handled by egui handles).
	AnimationPose,
	/// Read-only viewport navigation / framing (Export).
	Navigate,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RigShelfMode {
	Build,
	Rest,
	Skin,
	TrialPose,
}

impl RigShelfMode {
	fn to_authoring_mode(self) -> RigMode {
		match self {
			Self::Build => RigMode::Build,
			Self::Rest => RigMode::Rest,
			Self::Skin => RigMode::Skin,
			Self::TrialPose => RigMode::Pose,
		}
	}

	fn matches(self, mode: &RigMode) -> bool {
		matches!(
			(self, mode),
			(Self::Build, RigMode::Build)
				| (Self::Rest, RigMode::Rest | RigMode::Place(_))
				| (Self::Skin, RigMode::Skin)
				| (Self::TrialPose, RigMode::Pose)
		)
	}
}

/// Declarative entry for a dedicated non-Drawing workspace tool shelf.
/// The same slice drives column measurement, viewport inset calculation, and painting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct WorkspaceShelfEntry {
	pub id: &'static str,
	pub label_key: &'static str,
	pub icon: WorkbenchIcon,
	pub action: WorkspaceShelfAction,
}

/// Registration list for dedicated non-Drawing workspace tool shelves.
/// Drawing continues to use the dynamic editor `tool_shelf_layout`.
pub(crate) fn workspace_shelf_entries(workspace: DesktopWorkspace, graph_open: bool) -> Option<&'static [WorkspaceShelfEntry]> {
	if graph_open {
		return None;
	}
	match workspace {
		DesktopWorkspace::Drawing => None,
		DesktopWorkspace::Rigging => Some(&[
			WorkspaceShelfEntry {
				id: "rig-build",
				label_key: "shelf.rig_build",
				icon: WorkbenchIcon::Rig,
				action: WorkspaceShelfAction::RigMode(RigShelfMode::Build),
			},
			WorkspaceShelfEntry {
				id: "rig-rest",
				label_key: "shelf.rig_rest",
				icon: WorkbenchIcon::Override,
				action: WorkspaceShelfAction::RigMode(RigShelfMode::Rest),
			},
			WorkspaceShelfEntry {
				id: "rig-skin",
				label_key: "shelf.rig_skin",
				icon: WorkbenchIcon::Onion,
				action: WorkspaceShelfAction::RigMode(RigShelfMode::Skin),
			},
			WorkspaceShelfEntry {
				id: "rig-trial",
				label_key: "shelf.rig_trial",
				icon: WorkbenchIcon::Play,
				action: WorkspaceShelfAction::RigMode(RigShelfMode::TrialPose),
			},
		]),
		DesktopWorkspace::Animation => Some(&[WorkspaceShelfEntry {
			id: "anim-pose",
			label_key: "shelf.pose",
			icon: WorkbenchIcon::Rig,
			action: WorkspaceShelfAction::AnimationPose,
		}]),
		DesktopWorkspace::Export => Some(&[WorkspaceShelfEntry {
			id: "export-navigate",
			label_key: "shelf.navigate",
			icon: WorkbenchIcon::Play,
			action: WorkspaceShelfAction::Navigate,
		}]),
	}
}

pub(super) fn workspace_shelf_columns(entries: &[WorkspaceShelfEntry], available: f32, tool_height: f32) -> (usize, bool) {
	if entries.is_empty() {
		return (0, false);
	}
	let needed_for = |columns: usize| entries.len().div_ceil(columns) as f32 * tool_height;
	let columns = (1..3).find(|&columns| needed_for(columns) < available).unwrap_or(3);
	(columns, needed_for(columns) > available)
}

pub(super) fn tool_shelf_columns(layout: &Layout, available: f32, tool_height: f32) -> (usize, bool) {
	let Some(LayoutGroup::Row(row)) = layout.0.first() else {
		return (1, false);
	};

	let groups = row.widgets.split(|instance| matches!(&*instance.widget, Widget::Separator(_)));
	let separators: f32 = row
		.widgets
		.iter()
		.filter_map(|instance| match &*instance.widget {
			Widget::Separator(line) => Some(separator::extent(line)),
			_ => None,
		})
		.sum();

	let needed_for = |columns: usize| {
		let rows: usize = groups.clone().map(|tools| tools.len().div_ceil(columns)).sum();
		rows as f32 * tool_height + separators
	};
	let columns = (1..3).find(|&columns| needed_for(columns) < available).unwrap_or(3);
	(columns, needed_for(columns) > available)
}

pub(super) fn show_workspace_tool_shelf(
	ui: &mut Ui,
	cx: &mut Cx,
	id: Id,
	style: &DocumentStyle,
	shelf: Rect,
	columns: usize,
	entries: &[WorkspaceShelfEntry],
) {
	if columns == 0 || entries.is_empty() {
		return;
	}
	let custom = tool_shelf(style, shelf.width()).measure(ui, shelf.size()).paint_at(ui, shelf);
	let tools = slot(&custom, TOOLS).union(slot(&custom, SWATCHES)).union(slot(&custom, BUTTONS));
	let mut tools_ui = ui.new_child(UiBuilder::new().id_salt("workspace-tools").max_rect(tools));
	tools_ui.shrink_clip_rect(tools);
	let active_doc = cx.stores.portfolio.documents.get(cx.stores.portfolio.active_document_index).map(|d| d.id);
	let active_panel = active_doc.and_then(|doc| cx.stores.portfolio.animation_panels.get(&doc));
	let rig_mode = active_panel.and_then(|panel| authoring::current_rig_mode(&tools_ui, panel));

	let scroll_area = |area: ScrollArea| area.auto_shrink(false);
	scrollbar::show_area(&mut tools_ui, id.with("workspace-tools"), Look::SCROLLABLE, [false, true], scroll_area, |ui| {
		let origin = ui.cursor().min;
		let width = columns as f32 * style.tool.x;
		let mut x = origin.x;
		let mut y = origin.y;
		let mut column = 0;
		for entry in entries {
			let rect = Rect::from_min_size(pos2(x, y), style.tool);
			let selected = match entry.action {
				WorkspaceShelfAction::RigMode(mode) => rig_mode.as_ref().is_some_and(|current| mode.matches(current)),
				WorkspaceShelfAction::AnimationPose | WorkspaceShelfAction::Navigate => true,
			};
			let label = tr_key(ui.ctx(), entry.label_key);
			let clicked = place(ui, rect, |ui| {
				ui.push_id(id.with(("workspace-shelf", entry.id)), |ui| {
					controls::icon_button(ui, entry.icon, label, selected).clicked()
				})
				.inner
			});
			if clicked
				&& let WorkspaceShelfAction::RigMode(mode) = entry.action
				&& let Some(panel) = active_panel
			{
				authoring::set_rig_mode(ui, panel, mode.to_authoring_mode());
			}
			column += 1;
			x += style.tool.x;
			if column >= columns {
				column = 0;
				x = origin.x;
				y += style.tool.y;
			}
		}
		if column > 0 {
			y += style.tool.y;
		}
		ui.allocate_exact_size(vec2(width, y - origin.y), Sense::hover());
	});
}

pub(super) fn show_tool_shelf(ui: &mut Ui, cx: &mut Cx, id: Id, style: &DocumentStyle, shelf: Rect, columns: usize, graph_open: bool) {
	let custom = tool_shelf(style, shelf.width()).measure(ui, shelf.size()).paint_at(ui, shelf);
	let (swatches, buttons) = (slot(&custom, SWATCHES), slot(&custom, BUTTONS));

	let tools = slot(&custom, TOOLS);
	let mut tools_ui = ui.new_child(UiBuilder::new().id_salt("tools").max_rect(tools));
	tools_ui.shrink_clip_rect(tools);
	let scroll_area = |area: ScrollArea| area.auto_shrink(false);
	scrollbar::show_area(&mut tools_ui, id.with("tools"), Look::SCROLLABLE, [false, true], scroll_area, |ui| {
		let origin = ui.cursor().min;
		let width = columns as f32 * style.tool.x;
		let target = if graph_open { LayoutTarget::NodeShelf } else { LayoutTarget::ToolShelf };
		cx.with_layout(
			|stores| {
				if graph_open {
					&mut stores.document.node_shelf_layout
				} else {
					&mut stores.document.tool_shelf_layout
				}
			},
			|cx, layout| {
				let Some(LayoutGroup::Row(row)) = layout.0.first() else { return };

				let mut x = origin.x;
				let mut y = origin.y;
				let mut column = 0;
				for instance in &row.widgets {
					if let Widget::Separator(line) = &*instance.widget {
						if column > 0 {
							y += style.tool.y;
						}
						let height = separator::extent(line);
						place(ui, Rect::from_min_size(pos2(origin.x, y), vec2(width, height)), |ui| ui.add(separator::Separator::new(line)));
						y += height;
						x = origin.x;
						column = 0;
						continue;
					}
					let rect = Rect::from_min_size(pos2(x, y), style.tool);
					if let Widget::IconButton(button) = &*instance.widget {
						let id = id.with(("tool-shelf", instance.widget_id.0));
						let response = place(ui, rect, |ui| ui.add(crate::components::widgets::buttons::icon_button::IconButton::new(id, button)));
						if response.clicked() {
							widget_span::WidgetRef::new(target, instance).commit_and_update(cx, serde_json::Value::Null, true);
						}
					} else {
						widget_span::show_widget(ui, cx, instance, rect, target, SpanStyle::DEFAULT);
					}
					column += 1;
					x += style.tool.x;
					if column >= columns {
						column = 0;
						x = origin.x;
						y += style.tool.y;
					}
				}
				if column > 0 {
					y += style.tool.y;
				}
				ui.allocate_exact_size(vec2(width, y - origin.y), Sense::hover());
			},
		);
	});

	cx.with_layout(
		|stores| &mut stores.document.working_colors_layout,
		|cx, layout| {
			for ((group, span), rect) in layout.0.iter().zip(style.working_colors).zip([swatches, buttons]) {
				let LayoutGroup::Row(row) = group else { continue };
				widget_span::show_row_in(ui, cx, &row.widgets, rect, LayoutTarget::WorkingColors, span);
			}
		},
	);
	if context_menu_areas::pressed_in(ui, swatches.union(buttons)) {
		cx.send(EditorCommand::OpenContextMenu { area: ContextMenuArea::WorkingColors });
	}
}

#[cfg(test)]
mod tests {
	use super::super::style::TOOL_SIZE;
	use super::*;
	use graphite_editor::messages::layout::utility_types::widgets::button_widgets::IconButton;
	use graphite_editor::messages::layout::utility_types::widgets::label_widgets::{Separator, SeparatorDirection, SeparatorStyle};

	#[test]
	fn tool_shelf_takes_another_column_once_the_room_is_no_more_than_needed() {
		let separator = Separator::new(SeparatorStyle::Section).direction(SeparatorDirection::Vertical).widget_instance();
		let tool = || IconButton::new("Tool", 32).widget_instance();
		let layout = Layout(vec![LayoutGroup::row((0..6).map(|_| tool()).chain([separator]).chain((0..4).map(|_| tool())).collect())]);
		let columns = |room: f32| tool_shelf_columns(&layout, room, TOOL_SIZE);
		assert_eq!(columns(346.), (1, false));
		assert_eq!(columns(345.), (2, false));
		assert_eq!(columns(185.), (3, false));
		assert_eq!(columns(153.), (3, false));
		assert_eq!(columns(152.), (3, true));
	}

	#[test]
	fn dedicated_workspace_shelf_entries_drive_columns_and_drawing_stays_dynamic() {
		assert!(workspace_shelf_entries(DesktopWorkspace::Drawing, false).is_none());
		assert!(workspace_shelf_entries(DesktopWorkspace::Rigging, true).is_none());
		let rigging = workspace_shelf_entries(DesktopWorkspace::Rigging, false).unwrap();
		assert_eq!(rigging.len(), 4);
		assert_eq!(workspace_shelf_columns(rigging, 200., TOOL_SIZE), (1, false));
		assert_eq!(workspace_shelf_columns(rigging, 128., TOOL_SIZE), (2, false));
		assert_eq!(workspace_shelf_columns(rigging, 60., TOOL_SIZE), (3, true));
		assert_eq!(workspace_shelf_entries(DesktopWorkspace::Animation, false).unwrap().len(), 1);
		assert_eq!(workspace_shelf_entries(DesktopWorkspace::Export, false).unwrap().len(), 1);
	}

	#[test]
	fn dedicated_workspace_shelf_renders_measures_viewport_inset_and_hits_at_high_dpi() {
		use crate::stores::Stores;
		use egui::{Event, PointerButton, RawInput};
		use graphite_editor::messages::animation::panel::AnimationPanelState;
		use graphite_editor::messages::frontend::utility_types::DocumentInfo;
		use graphite_editor::messages::prelude::{DocumentId, Message};

		for scale in [1.0_f32, 1.5_f32, 2.0_f32] {
			let ctx = egui::Context::default();
			ctx.set_fonts(crate::theme::font_definitions());
			crate::theme::register(&ctx);
			ctx.set_pixels_per_point(scale);

			let doc = DocumentId(7);
			let mut stores = Stores::default();
			stores.portfolio.documents.push(DocumentInfo {
				id: doc,
				name: "ShelfTest".into(),
				path: None,
				is_saved: false,
				session: None,
				session_token: None,
			});
			let animation = serde_json::from_value(serde_json::json!({
				"version": 1,
				"ticksPerSecond": 24000,
				"fps": { "p": 24, "q": 1 },
				"definitions": {
					"1": {
						"name": "Rig",
						"origin": [0, 0],
						"rig": { "joints": [{ "id": "root", "rest": { "translation": [0, 0] } }] }
					}
				},
				"clips": {},
				"instances": { "1": { "definitionId": 1, "transform": {} } }
			}))
			.unwrap();
			stores
				.portfolio
				.animation_panels
				.insert(doc, Box::new(AnimationPanelState::new(doc, "rev".into(), &animation, false, None, None)));

			let body = Rect::from_min_size(pos2(0., 0.), vec2(900., 600.));
			for workspace in [DesktopWorkspace::Rigging, DesktopWorkspace::Animation, DesktopWorkspace::Export] {
				stores.portfolio.panel_layout.switch_desktop_workspace(workspace).unwrap();
				let mut commands: Vec<Message> = Vec::new();
				let mut measured_viewport = None;
				let mut output = ctx.run_ui(
					RawInput {
						screen_rect: Some(body),
						..Default::default()
					},
					|ui| {
						let mut cx = Cx {
							stores: &mut stores,
							commands: &mut commands,
						};
						super::super::show(ui, &mut cx, Id::unique(("doc-panel", workspace, scale.to_bits())));
						measured_viewport = crate::components::editor::frame(ui.ctx(), |f| f.viewport);
					},
				);
				output.textures_delta.clear();
				let vp = measured_viewport.expect("document panel must report viewport rect");
				assert!(vp.min.x >= TOOL_SIZE, "scale={scale} {workspace:?}: viewport must sit right of dedicated shelf (vp={vp:?})");
				assert!(vp.width() > 600. && vp.height() > 400., "scale={scale} {workspace:?}: viewport must remain intact (vp={vp:?})");
			}

			// Verify clicking the 3rd Rigging shelf icon ("Skin") switches the authoring rig mode cleanly at this DPI.
			stores.portfolio.panel_layout.switch_desktop_workspace(DesktopWorkspace::Rigging).unwrap();
			let id = Id::unique(("doc-rig-click", scale.to_bits()));
			let mut run_rig = |events: Vec<Event>| {
				let mut commands = Vec::new();
				let mut mode_after = None;
				let mut output = ctx.run_ui(
					RawInput {
						screen_rect: Some(body),
						events,
						..Default::default()
					},
					|ui| {
						let mut cx = Cx {
							stores: &mut stores,
							commands: &mut commands,
						};
						super::super::show(ui, &mut cx, id);
						mode_after = authoring::current_rig_mode(ui, &cx.stores.portfolio.animation_panels[&doc]);
					},
				);
				output.textures_delta.clear();
				mode_after
			};
			let _ = run_rig(vec![]);
			// Control bar height is 28 px; 1-column Rigging shelf places 4 buttons of size 32x32 vertically starting at x=0..32.
			let skin_center = pos2(16., 28. + TOOL_SIZE * 2.5);
			let _ = run_rig(vec![
				Event::PointerMoved(skin_center),
				Event::PointerButton {
					pos: skin_center,
					button: PointerButton::Primary,
					pressed: true,
					modifiers: Default::default(),
				},
			]);
			let mode_after = run_rig(vec![Event::PointerButton {
				pos: skin_center,
				button: PointerButton::Primary,
				pressed: false,
				modifiers: Default::default(),
			}]);
			assert_eq!(mode_after, Some(RigMode::Skin), "scale={scale}: clicking 3rd Rigging shelf tool must activate Skin mode");
		}
	}
}
