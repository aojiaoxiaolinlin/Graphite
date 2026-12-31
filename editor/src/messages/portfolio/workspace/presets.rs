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
