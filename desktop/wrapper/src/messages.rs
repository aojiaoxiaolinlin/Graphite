pub use graphite_editor::messages::prelude::FrontendMessage;
use std::path::PathBuf;

pub(crate) use graphite_editor::messages::prelude::Message as EditorMessage;

pub use graphite_editor::messages::frontend::utility_types::{DocumentInfo, FileDialogOptions, FileFilter, PersistedState};
pub use graphite_editor::messages::input_mapper::utility_types::keyboard::{Key, ModifierKeys};
pub use graphite_editor::messages::input_mapper::utility_types::pointer::{EditorPointerState, MouseKeys, ScrollDelta};
pub use graphite_editor::messages::layout::utility_types::layout_widget::{LayoutTarget, WidgetId};
pub use graphite_editor::messages::layout::utility_types::widgets::input_widgets::DroppedFile;
pub use graphite_editor::messages::portfolio::ingest::utility_types::{DataTransfer, DataTransferItem, DataType, IngestAction, RawData, TransferData};
pub use graphite_editor::messages::prelude::DocumentId;
pub use graphite_editor::messages::prelude::InputPreprocessorMessage as InputMessage;
pub use graphite_editor::messages::prelude::PreferencesMessageHandler as Preferences;
pub use graphite_mcp::animation::{PreviewReply, SceneSnapshot, SequenceExportJob, SequenceExportOptions, SequenceFormat};

#[derive(Debug, Clone, PartialEq)]
pub struct SequenceExportConfig {
	pub clip_name: String,
	pub format: SequenceFormat,
	pub start_frame: u32,
	pub end_frame: u32,
	pub scale: f32,
	pub transparent_background: bool,
	pub fps: u32,
	pub fps_denominator: u32,
	pub step: u32,
	pub width: u32,
	pub height: u32,
}

impl SequenceExportConfig {
	pub fn to_options(&self) -> SequenceExportOptions {
		SequenceExportOptions {
			clip: self.clip_name.clone(),
			format: self.format,
			start_frame: self.start_frame,
			end_frame: self.end_frame,
			scale: self.scale,
			transparent_background: self.transparent_background,
			width: self.width,
			height: self.height,
			fps: self.fps,
			fps_denominator: self.fps_denominator,
			step: self.step,
			..SequenceExportOptions::new(self.clip_name.clone(), self.format, self.start_frame, self.end_frame)
		}
	}
}

pub enum DesktopFrontendMessage {
	ToUi(Vec<FrontendMessage>),
	OpenLaunchDocuments,
	PreviewScene {
		snapshot: Result<Box<SceneSnapshot>, String>,
		reply: PreviewReply,
	},
	ExportG2da(Box<graphite_mcp::animation::ExportJob>),
	ExportSequence(Box<graphite_mcp::animation::SequenceExportJob>),
	OpenFileDialog {
		title: String,
		options: FileDialogOptions,
		action: IngestAction,
	},
	SaveFileDialog {
		title: String,
		default_filename: String,
		default_folder: Option<PathBuf>,
		filters: Vec<FileFilter>,
		context: SaveFileDialogContext,
	},
	PickFolderDialog {
		title: String,
		default_folder: Option<PathBuf>,
		context: PickFolderDialogContext,
	},
	WriteFile {
		path: PathBuf,
		content: Vec<u8>,
		/// The document this file saves, which is told how the write went.
		document_id: Option<DocumentId>,
	},
	OpenUrl(String),
	UpdateViewportPhysicalBounds {
		x: f64,
		y: f64,
		width: f64,
		height: f64,
	},
	WindowUpdateDirectInput {
		enabled: bool,
	},
	WakeNodeRuntime,
	PersistenceUpdatePreferences {
		preferences: Preferences,
	},
	PersistenceLoadPreferences,
	PersistenceWriteState {
		state: PersistedState,
	},
	PersistenceReadState,
	UpdateMenu {
		entries: Vec<MenuItem>,
	},
	ClipboardRead {
		action: IngestAction,
	},
	ClipboardWrite(DataTransfer),
	PointerLock,
	WindowClose,
	WindowMinimize,
	WindowMaximize,
	WindowFullscreen,
	WindowDrag,
	WindowFocus,
	WindowHide,
	WindowHideOthers,
	WindowShowAll,
	Restart,
	LoadThirdPartyLicenses,
}

pub enum DesktopWrapperMessage {
	FromUi(Box<EditorMessage>),
	Wake,
	AnimationFrame { timestamp: u64 },
	PreviewScene { document_id: DocumentId, revision: String, reply: PreviewReply },
	ExportG2da { document_id: DocumentId },
	ExportG2daFailed { description: String },
	ExportSequence { document_id: DocumentId, config: SequenceExportConfig },
	ExportSequenceFailed { description: String },
	Input(InputMessage),
	Ingest { content: DataTransfer, action: IngestAction },
	DropOnWidget { layout_target: LayoutTarget, widget_id: WidgetId, file: DroppedFile },
	SaveFileDialogResult { path: Option<PathBuf>, context: SaveFileDialogContext },
	PickFolderDialogResult { path: Option<PathBuf>, context: PickFolderDialogContext },
	DocumentWriteResult { document_id: DocumentId, result: Result<PathBuf, String> },
	UpdateMaximized { maximized: bool },
	UpdateFullscreen { fullscreen: bool },
	LoadPersistedState { state: PersistedState },
	LoadPreferences { preferences: Preferences },
	MenuEvent { id: String },
	PointerLockMove { x: f64, y: f64 },
	LoadThirdPartyLicenses { text: String },
}

pub enum SaveFileDialogContext {
	G2da { document_id: DocumentId },
	Document { document_id: DocumentId, content: Vec<u8> },
	File { content: Vec<u8> },
}

pub enum PickFolderDialogContext {
	Sequence { document_id: DocumentId, config: SequenceExportConfig },
}

pub enum MenuItem {
	Action {
		id: String,
		text: String,
		enabled: bool,
		shortcut: Option<Shortcut>,
	},
	Checkbox {
		id: String,
		text: String,
		enabled: bool,
		shortcut: Option<Shortcut>,
		checked: bool,
	},
	SubMenu {
		id: String,
		text: String,
		enabled: bool,
		items: Vec<MenuItem>,
	},
	Separator,
}

pub use keyboard_types::{Code as KeyCode, Modifiers};
pub struct Shortcut {
	pub key: KeyCode,
	pub modifiers: Modifiers,
}
