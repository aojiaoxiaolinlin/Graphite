//! Desktop presets share the existing docking tree, persistence and panel commands. The
//! document group never participates in a tab move, so its ID survives every dock edit,
//! including Focus Document. Reserve two IDs outside the range allocated by old presets.
use crate::messages::portfolio::utility_types::{PanelGroupId, PanelGroupState, PanelLayoutSubdivision, PanelType, SplitChild, WorkspacePanelLayout, WorkspacePreset};
use serde::{Deserialize, Serialize};

const RIG_DOCUMENT: PanelGroupId = PanelGroupId(u64::MAX - 1);
const EXPORT_DOCUMENT: PanelGroupId = PanelGroupId(u64::MAX);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DesktopWorkspace {
	Drawing,
	Animation,
	Rigging,
	Export,
}

/// Non-persisted canvas sub-mode within a desktop workspace.
/// `FrameEdit` is reserved for Phase 11-D ("edit current frame artwork") so workspace policy
/// does not need to be redesigned when frame-level drawing lands inside Animation.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CanvasSubMode {
	#[default]
	Normal,
	FrameEdit,
}

/// Transient desktop canvas interaction policy derived from `DesktopWorkspace` + `CanvasSubMode`.
///
/// Kept completely outside persisted `OverlaysVisibilitySettings` so Web/CEF/headless editors
/// preserve their original default behavior while the desktop `egui` shell enforces strict
/// four-workspace canvas permissions and single-authority rig rendering.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct DesktopInteractionPolicy {
	pub workspace: DesktopWorkspace,
	pub sub_mode: CanvasSubMode,
}

impl DesktopInteractionPolicy {
	pub const fn new(workspace: DesktopWorkspace, sub_mode: CanvasSubMode) -> Self {
		Self { workspace, sub_mode }
	}

	/// Whether native drawing/content-editing tools and canvas commits are allowed.
	pub const fn allows_drawing_tools(self) -> bool {
		matches!(self.workspace, DesktopWorkspace::Drawing) || (matches!(self.workspace, DesktopWorkspace::Animation) && matches!(self.sub_mode, CanvasSubMode::FrameEdit))
	}

	/// Whether canvas content edits (paste/drop/delete/duplicate/transform/group) are allowed.
	pub const fn allows_content_editing(self) -> bool {
		self.allows_drawing_tools()
	}

	/// Whether native editor rig/slot/socket overlays and rig gizmo hit-testing should be drawn.
	/// On the egui desktop shell, Drawing/Export hide rig overlays completely, and Rigging/Animation
	/// use `egui` as the sole authoritative rig renderer & hit-test source (zero double-overlay ghosting).
	pub const fn allows_native_rig_overlay(self) -> bool {
		false
	}

	/// Whether native editor onion-skin contours may be rendered into the wgpu overlay pass.
	/// Drawing (and reserved Animation `FrameEdit`) use native onion skin; Animation `Normal`
	/// composites onion skin inside `egui` above sampled artwork and below pose handles so it
	/// is never obscured by the scene stage or double-drawn; Rigging and Export hide onion skin.
	pub const fn allows_onion_skin(self) -> bool {
		self.allows_drawing_tools()
	}

	/// Whether native editor guides, grid, selection outlines, and tool overlays may be drawn.
	/// Export is pure navigation/framing/playback with no guides, selection boxes, or rig overlays.
	pub const fn allows_editor_overlays(self) -> bool {
		!matches!(self.workspace, DesktopWorkspace::Export)
	}

	/// Whether native tool selection/editing overlays (selection outline, transform cage, snapping,
	/// hover outline) should be suppressed in favor of clean workspace presentation.
	pub const fn suppresses_selection_and_tool_overlays(self) -> bool {
		!self.allows_drawing_tools()
	}
}

impl From<WorkspacePreset> for DesktopWorkspace {
	fn from(preset: WorkspacePreset) -> Self {
		match preset {
			WorkspacePreset::Drawing => Self::Drawing,
			WorkspacePreset::Animation => Self::Animation,
		}
	}
}

impl DesktopWorkspace {
	fn default_layout(self) -> WorkspacePanelLayout {
		let mut layout = WorkspacePanelLayout::default();
		let (document_id, timeline_height, inspector_width) = match self {
			Self::Drawing => return layout,
			Self::Animation => {
				layout.preset = WorkspacePreset::Animation;
				layout.reset_preset();
				return layout;
			}
			Self::Rigging => (RIG_DOCUMENT, 0.28, 0.30),
			Self::Export => (EXPORT_DOCUMENT, 0.20, 0.32),
		};

		// A full-height context inspector leaves the timeline in the canvas column.
		let group = |id, size, tabs| SplitChild {
			subdivision: PanelLayoutSubdivision::PanelGroup {
				id,
				state: PanelGroupState { tabs, active_tab_index: 0 },
			},
			size,
		};
		let canvas = group(document_id, 1. - timeline_height, vec![PanelType::Document]);
		let timeline = group(PanelGroupId(2), timeline_height, vec![PanelType::Timeline]);
		let inspector = group(PanelGroupId(1), inspector_width, vec![PanelType::Inspector, PanelType::Symbols]);
		let column = SplitChild {
			subdivision: PanelLayoutSubdivision::Split { children: vec![canvas, timeline] },
			size: 1. - inspector_width,
		};
		layout.root = PanelLayoutSubdivision::Split { children: vec![column, inspector] };
		layout
	}
}

/// The shared layout schema already stores an optional, recursive 'inactive' layout.
/// Split that link from the rest of the record only when exchanging workspaces. This keeps
/// private dock metadata (including saved positions) and the two-preset wire format intact.
#[derive(Serialize, Deserialize)]
struct LayoutStack {
	#[serde(flatten)]
	current: WorkspacePanelLayout,
	#[serde(skip_serializing_if = "Option::is_none")]
	inactive: Option<Box<LayoutStack>>,
}

impl WorkspacePanelLayout {
	pub fn desktop_workspace(&self) -> DesktopWorkspace {
		match self.find_panel(PanelType::Document) {
			Some(RIG_DOCUMENT) => DesktopWorkspace::Rigging,
			Some(EXPORT_DOCUMENT) => DesktopWorkspace::Export,
			_ => self.preset.into(),
		}
	}

	pub fn switch_desktop_workspace(&mut self, preset: DesktopWorkspace) -> Result<(), serde_json::Error> {
		if preset == self.desktop_workspace() {
			return Ok(());
		}
		let mut saved: LayoutStack = serde_json::from_value(serde_json::to_value(&*self)?)?;
		let mut link = &mut saved.inactive;
		let current = loop {
			match link {
				Some(entry) if entry.current.desktop_workspace() == preset => {
					let entry = link.take().unwrap();
					*link = entry.inactive;
					break entry.current;
				}
				Some(entry) => link = &mut entry.inactive,
				None => break preset.default_layout(),
			}
		};
		let next = LayoutStack {
			current,
			inactive: Some(Box::new(saved)),
		};
		*self = serde_json::from_value(serde_json::to_value(next)?)?;
		Ok(())
	}

	pub(super) fn reset_desktop_workspace(&mut self) {
		let preset = self.desktop_workspace();
		self.reset_preset();
		if matches!(preset, DesktopWorkspace::Rigging | DesktopWorkspace::Export) {
			self.root = preset.default_layout().root;
		}
	}
}
