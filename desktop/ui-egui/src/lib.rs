use graphite_desktop_ui_types::{AiWorkbenchAction, AiWorkbenchSnapshot, Cursor, InputEvent, WindowArea};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};

#[cfg(feature = "interaction-bench")]
pub mod benchmark;
mod components;
mod cursor;
pub mod i18n;
mod icons;
mod input;
mod instance;
mod managers;
mod renderer;
mod stores;
mod theme;
mod utility_functions;

pub use components::panels::workbench::authoring::pose::{PoseHandleHitbox, PoseUiSnapshot, snapshot as pose_ui_snapshot};
pub use graphite_editor::messages::frontend::FrontendMessage;
pub use graphite_editor::messages::prelude::Message;
pub use managers::file_drop::DropTarget;

pub struct UiContext<S: Stage = Started> {
	_stage: std::marker::PhantomData<S>,
}

impl UiContext<Setup> {
	pub fn setup() -> UiSetupResult {
		UiSetupResult::Ready(UiContext { _stage: std::marker::PhantomData })
	}

	pub fn start(self, _config: UiConfig) -> Result<UiContext<Started>, UiError> {
		Ok(UiContext { _stage: std::marker::PhantomData })
	}
}

#[must_use]
pub enum UiSetupResult {
	Ready(UiContext<Setup>),
	Failed,
	Helper(ExitCode),
}

impl UiContext<Started> {
	pub fn instance(&self, device: &wgpu::Device, queue: &wgpu_sync::Queue) -> Result<UiInstance, UiError> {
		UiInstance::new(device, queue)
	}
}

impl Clone for UiContext<Started> {
	fn clone(&self) -> Self {
		UiContext { _stage: std::marker::PhantomData }
	}
}

pub enum Setup {}
pub enum Started {}

#[expect(private_bounds)]
pub trait Stage: Sealed {}
impl Stage for Setup {}
impl Stage for Started {}
trait Sealed {}
impl Sealed for Setup {}
impl Sealed for Started {}

pub fn temp_dir_root() -> PathBuf {
	std::env::temp_dir().join("graphite-ui-egui")
}

pub fn run_helper() -> ExitCode {
	ExitCode::SUCCESS
}

pub struct UiConfig {
	pub acceleration: Acceleration,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Acceleration {
	Auto,
	Disabled,
}

#[derive(Debug)]
#[non_exhaustive]
pub enum UiError {
	Spawn(std::io::Error),
	Exited,
}

impl std::fmt::Display for UiError {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		match self {
			UiError::Spawn(error) => write!(f, "failed to spawn the UI thread: {error}"),
			UiError::Exited => write!(f, "the UI thread has exited"),
		}
	}
}

impl std::error::Error for UiError {}

#[derive(Clone)]
pub struct UiInstance {
	commands: Sender<instance::Command>,
	events: Arc<Mutex<Receiver<UiEvent>>>,
}

impl UiInstance {
	pub fn new(device: &wgpu::Device, queue: &wgpu_sync::Queue) -> Result<UiInstance, UiError> {
		let (commands, command_receiver) = channel();
		let (event_sender, events) = channel();
		let (device, queue) = (device.clone(), queue.clone());
		std::thread::Builder::new()
			.name("ui-egui".to_string())
			.spawn(move || instance::supervise(&event_sender, |crashed| instance::run(&device, queue.clone(), &command_receiver, &event_sender, crashed)))
			.map_err(UiError::Spawn)?;
		Ok(UiInstance {
			commands,
			events: Arc::new(Mutex::new(events)),
		})
	}

	pub fn send(&self, command: UiCommand) {
		#[cfg(feature = "interaction-bench")]
		if let UiCommand::Message(messages) = &command {
			benchmark::record("send", messages.len() as u64);
		}
		let _ = self.commands.send(instance::Command::Ui(command));
	}

	pub fn recv(&self) -> Option<UiEvent> {
		self.events.lock().ok()?.recv().ok()
	}

	pub fn restart(&self) -> Result<(), UiError> {
		self.commands.send(instance::Command::Restart).map_err(|_| UiError::Exited)
	}

	pub fn shutdown(&self) {
		let _ = self.commands.send(instance::Command::Shutdown);
	}
}

#[derive(Debug)]
pub enum UiCommand {
	BeginFrame,
	Input(InputEvent),
	Resized { width: u32, height: u32 },
	ScaleChanged(f64),
	SetLocale(i18n::Locale),
	SetCanvasBackground(graphite_desktop_ui_types::CanvasBackground),
	UpdateAiWorkbench(AiWorkbenchSnapshot),
	Refresh,
	Message(Vec<FrontendMessage>),
}

pub use graphite_animation_export::sequence::SequenceFormat as SequenceExportFormat;
use graphite_animation_export::sequence::{SequenceControl, SequenceExportOptions, SequencePlan};

#[derive(Debug, Clone, PartialEq)]
pub struct ClipRange {
	pub clip: String,
	pub start: u32,
	pub end: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SequenceExportRequest {
	pub batch: Vec<ClipRange>,
	pub document_id: graphite_editor::messages::prelude::DocumentId,
	pub clip_name: String,
	pub format: SequenceExportFormat,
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

impl SequenceExportRequest {
	pub fn plan(&self) -> SequencePlan {
		let options = |clip: &str, start, end| SequenceExportOptions {
			scale: self.scale,
			transparent_background: self.transparent_background,
			width: self.width,
			height: self.height,
			fps: self.fps,
			fps_denominator: self.fps_denominator,
			step: self.step,
			..SequenceExportOptions::new(clip, self.format, start, end)
		};
		if self.batch.is_empty() {
			SequencePlan::Single(options(&self.clip_name, self.start_frame, self.end_frame))
		} else {
			SequencePlan::Batch(self.batch.iter().map(|range| options(&range.clip, range.start, range.end)).collect())
		}
	}
}

#[derive(Debug)]
pub enum UiEvent {
	Ready,
	Frame(wgpu::Texture),
	Cursor(Cursor),
	/// Whether a text field is focused, sent when that changes and once the UI has responded to presses, with how many since it was last sent.
	/// What was typed in a field that a press left is sent ahead of this.
	TextFieldFocus {
		focused: bool,
		answered_presses: usize,
	},
	/// Where the drag over the window would be dropped, or none to refuse it there.
	DropTarget(Option<DropTarget>),
	/// The parts of the viewport that take presses and scrolls instead of the canvas under them.
	KeptAreas(Vec<WindowArea>),
	/// Active IME cursor rectangle in physical window pixels, or `None` when no text input owns IME.
	ImeArea(Option<WindowArea>),
	/// Runtime UI locale changed by the user.
	LocaleChanged(i18n::Locale),
	CanvasBackgroundChanged(graphite_desktop_ui_types::CanvasBackground),
	PreviewScene {
		document_id: graphite_editor::messages::prelude::DocumentId,
		revision: String,
		reply: Sender<Result<animation_player::Player, String>>,
	},
	ExportG2da(graphite_editor::messages::prelude::DocumentId),
	ExportSequence(SequenceExportRequest, SequenceControl),
	AiWorkbenchAction(AiWorkbenchAction),
	Message(Box<Message>),
	Failure(String),
	Crashed,
}
