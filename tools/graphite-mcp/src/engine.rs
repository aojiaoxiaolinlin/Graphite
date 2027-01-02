//! Headless Graphite document engine wrapper keeping a document session and undo history alive.

use glam::DVec2;
use graph_craft::application_io::resource::HashMapResourceStorage;
use graph_craft::application_io::{ApplicationIo, PlatformApplicationIo};
use graphite_editor::application::{Editor, Environment, Host, Platform};
use graphite_editor::builder::{Builder, EditorBuilder, RuntimeBuilder};
use graphite_editor::document_store::MemoryStore;
use graphite_editor::messages::frontend::utility_types::RenderStatus;
use graphite_editor::messages::input_mapper::utility_types::keyboard::ModifierKeys;
use graphite_editor::messages::input_mapper::utility_types::pointer::{EditorPointerState, MouseKeys};
use graphite_editor::messages::prelude::*;
use graphite_editor::node_graph_executor::NodeRuntime;
use graphite_editor::selection::{
	AddProceduralModifier, BatchDocumentOps, BooleanLayers, CreateShapes, DeleteLayers, DocumentSnapshot, DuplicateLayers, EditLayerParameters, EditLayers, ExportPngOptions, GroupLayers, ImportSvg,
	ImportSvgOutcome, LayerParameters, LayerPath, MoveLayers, ReadLayerParameters, ReadLayers, ReadPaths, SelectionError, WriteOutcome,
};
use graphite_editor::task::{Spawn, Task};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::sync::Notify;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineError {
	/// Optional structured error code (e.g. `Busy`, `StaleDocument`, `NoDocument`, `InvalidParams`).
	pub code: Option<String>,
	pub message: String,
	/// True when the error originated from invalid MCP tool arguments (mapped to JSON-RPC `-32602`).
	pub is_invalid_params: bool,
}

impl EngineError {
	pub fn runtime(message: impl Into<String>) -> Self {
		Self {
			code: None,
			message: message.into(),
			is_invalid_params: false,
		}
	}

	pub fn invalid_params(message: impl Into<String>) -> Self {
		Self {
			code: Some("InvalidParams".to_string()),
			message: message.into(),
			is_invalid_params: true,
		}
	}

	pub fn from_code(code: impl Into<String>, message: impl Into<String>) -> Self {
		let code = code.into();
		let is_invalid_params = code == "InvalidParams";
		Self {
			code: Some(code),
			message: message.into(),
			is_invalid_params,
		}
	}

	pub fn from_selection(err: SelectionError) -> Self {
		let code = selection_error_code(&err).to_string();
		Self {
			code: Some(code),
			message: err.to_string(),
			is_invalid_params: false,
		}
	}

	pub fn to_tool_message(&self) -> String {
		match self.code.as_deref() {
			Some(code) if !self.message.starts_with(code) => format!("{code}: {}", self.message),
			_ => self.message.clone(),
		}
	}
}

impl std::fmt::Display for EngineError {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.write_str(&self.to_tool_message())
	}
}

impl From<String> for EngineError {
	fn from(message: String) -> Self {
		Self::runtime(message)
	}
}

impl From<&str> for EngineError {
	fn from(message: &str) -> Self {
		Self::runtime(message)
	}
}

impl From<SelectionError> for EngineError {
	fn from(err: SelectionError) -> Self {
		Self::from_selection(err)
	}
}

pub fn selection_error_code(err: &SelectionError) -> &'static str {
	match err {
		SelectionError::NoDocument => "NoDocument",
		SelectionError::NestedNetwork => "NestedNetwork",
		SelectionError::Busy => "Busy",
		SelectionError::StaleDocument => "StaleDocument",
		SelectionError::InvalidTargets => "InvalidTargets",
		SelectionError::InvalidGroupName => "InvalidGroupName",
		SelectionError::InvalidGroupLayers => "InvalidGroupLayers",
		SelectionError::InvalidColor => "InvalidColor",
		SelectionError::NotSelected(_) => "NotSelected",
		SelectionError::NotFound(_) => "NotFound",
		SelectionError::Locked(_) => "Locked",
		SelectionError::UnsupportedFill(_) => "UnsupportedFill",
		SelectionError::EmptyEdit => "EmptyEdit",
		SelectionError::InvalidStroke => "InvalidStroke",
		SelectionError::UnsupportedStroke(_) => "UnsupportedStroke",
		SelectionError::GeometryPending => "GeometryPending",
		SelectionError::UnsupportedTransform(_) => "UnsupportedTransform",
		SelectionError::InvalidTransform => "InvalidTransform",
		SelectionError::InvalidShapes => "InvalidShapes",
		SelectionError::InvalidGeometry(_) => "InvalidGeometry",
		SelectionError::InvalidArtboard => "InvalidArtboard",
		SelectionError::UnsupportedPath(_) => "UnsupportedPath",
		SelectionError::EmptyLayerEdit(_) => "EmptyLayerEdit",
		SelectionError::InvalidPathEdit(_) => "InvalidPathEdit",
		SelectionError::InvalidParent => "InvalidParent",
		SelectionError::InvalidMove => "InvalidMove",
		SelectionError::InvalidRequestId => "InvalidRequestId",
		SelectionError::InvalidReference(_) => "InvalidReference",
		SelectionError::InvalidExportBounds => "InvalidExportBounds",
		SelectionError::InvalidGradient => "InvalidGradient",
		SelectionError::InvalidOpacity => "InvalidOpacity",
		SelectionError::UnsupportedOpacity(_) => "UnsupportedOpacity",
		SelectionError::InvalidBlendMode(_) => "InvalidBlendMode",
		SelectionError::UnsupportedBlendMode(_) => "UnsupportedBlendMode",
		SelectionError::InvalidBooleanLayers => "InvalidBooleanLayers",
		SelectionError::InvalidParameter(_) => "InvalidParameter",
		SelectionError::InvalidSymbol(_) => "InvalidSymbol",
		SelectionError::InvalidSvg(_) => "InvalidSvg",
	}
}

pub type EngineResult<T> = std::result::Result<T, EngineError>;

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DragTool {
	Select,
	Path,
	Rectangle,
	Ellipse,
	Freehand,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveOutcome {
	pub path: String,
	pub byte_length: usize,
	pub document_id: String,
	pub revision: String,
}

#[derive(Debug)]
pub struct ExportedPng {
	pub bytes: Vec<u8>,
	pub path: Option<String>,
	pub width: Option<u32>,
	pub height: Option<u32>,
	pub document_id: String,
	pub revision: String,
}

struct Spawner;

impl Spawn for Spawner {
	fn spawn(&self, task: Task) {
		tokio::spawn(task);
	}
}

enum Pending {
	Geometry,
	Outcome(WriteOutcome),
	Open(Option<DocumentId>),
	Save { path: PathBuf, saved_bytes: Option<usize> },
	Export { path: Option<PathBuf>, png_bytes: Option<Vec<u8>> },
}

pub(crate) fn write_output(path: &Path, bytes: &[u8]) -> io::Result<()> {
	if let Some(parent) = path.parent()
		&& !parent.as_os_str().is_empty()
	{
		std::fs::create_dir_all(parent)?;
	}
	let mut staging = path.as_os_str().to_owned();
	let stamp = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
	staging.push(format!(".{}.{}.writing", std::process::id(), stamp));
	let mut file = std::fs::File::create_new(&staging)?;
	let written = file.write_all(bytes);
	drop(file);
	let result = written.and_then(|()| std::fs::rename(&staging, path));
	if result.is_err() {
		let _ = std::fs::remove_file(staging);
	}
	result
}

pub fn png_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
	const PNG_SIGNATURE: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
	if bytes.len() < 24 || &bytes[..8] != PNG_SIGNATURE {
		return None;
	}
	let width = u32::from_be_bytes(bytes[16..20].try_into().ok()?);
	let height = u32::from_be_bytes(bytes[20..24].try_into().ok()?);
	Some((width, height))
}

fn drag_message(document: &DocumentMessageHandler, tool: DragTool, from: DVec2, to: DVec2) -> Message {
	let activate = match tool {
		DragTool::Select => ToolMessage::ActivateToolSelect,
		DragTool::Path => ToolMessage::ActivateToolPath,
		DragTool::Rectangle => ToolMessage::ActivateToolShapeRectangle,
		DragTool::Ellipse => ToolMessage::ActivateToolShapeEllipse,
		DragTool::Freehand => ToolMessage::ActivateToolFreehand,
	};
	let pointer = |position, mouse_keys| EditorPointerState {
		editor_position: document.metadata().document_to_viewport.transform_point2(position),
		mouse_keys,
		..Default::default()
	};
	let modifier_keys = ModifierKeys::empty();
	let movement = |position, keys| InputPreprocessorMessage::PointerMove {
		editor_mouse_state: pointer(position, keys),
		modifier_keys,
		earlier: Vec::new(),
	};
	let down = InputPreprocessorMessage::PointerDown {
		editor_mouse_state: pointer(from, MouseKeys::LEFT),
		modifier_keys,
	};
	let up = InputPreprocessorMessage::PointerUp {
		editor_mouse_state: pointer(to, MouseKeys::empty()),
		modifier_keys,
	};
	Message::Batched {
		messages: Box::new([activate.into(), movement(from, MouseKeys::empty()).into(), down.into(), movement(to, MouseKeys::LEFT).into(), up.into()]),
	}
}

/// Match the native driver's distinction between a legacy JSON project and a GDD archive.
pub fn open_document_message(path: &Path) -> EngineResult<PortfolioMessage> {
	let content = std::fs::read(path).map_err(|e| EngineError::from_code("IoError", format!("Failed to read {}: {e}", path.display())))?;
	let document_name = path.file_stem().map(|name| name.to_string_lossy().into_owned());
	if content.trim_ascii_start().starts_with(b"{") {
		let document_serialized_content = String::from_utf8(content).map_err(|e| EngineError::from_code("InvalidDocument", e.to_string()))?;
		Ok(PortfolioMessage::OpenLegacyDocumentFile {
			document_name,
			document_path: None,
			document_serialized_content,
		})
	} else {
		Ok(PortfolioMessage::OpenDocumentFile {
			document_name,
			document_path: None,
			content,
			fresh_identity: true,
		})
	}
}

pub struct HeadlessEngine {
	sequences: crate::animation::SequenceSession,
	editor: Editor,
	runtime: NodeRuntime,
	wake: Arc<Notify>,
}

impl HeadlessEngine {
	pub async fn new() -> EngineResult<Self> {
		let application_io = PlatformApplicationIo::new().await;
		if application_io.gpu_executor().is_none() {
			return Err("No wgpu adapter available. Use a GPU or a software Vulkan adapter such as lavapipe.".into());
		}
		let host = match std::env::consts::OS {
			"windows" => Host::Windows,
			"macos" => Host::Mac,
			_ => Host::Linux,
		};
		let wake = Arc::new(Notify::new());
		let editor_wake = wake.clone();
		let runtime_wake = wake.clone();
		let seed = SystemTime::now().duration_since(UNIX_EPOCH).map_err(|e| e.to_string())?.as_nanos() as u64;
		let (mut editor, runtime) = Builder::new()
			.with_editor(
				EditorBuilder::new()
					.with_wake(move || editor_wake.notify_one())
					.with_environment(Environment {
						platform: Platform::Desktop,
						host,
						url: "https://editor.graphite.art/",
					})
					.with_resource_storage(Arc::new(HashMapResourceStorage::new()))
					.with_document_store(Arc::new(MemoryStore::default())),
			)
			.with_runtime(RuntimeBuilder::new().with_wake(move || runtime_wake.notify_one()).with_application_io(application_io))
			.with_spawner(Spawner)
			.with_random_seed(seed)
			.build();
		editor.handle_message(PortfolioMessage::Init);
		editor.handle_message(ViewportMessage::Update {
			x: 0.,
			y: 0.,
			width: 512.,
			height: 512.,
			scale: 1.,
			inset: (0., 0.),
		});
		Ok(Self {
			editor,
			runtime,
			wake,
			sequences: Default::default(),
		})
	}

	fn ensure_active_document(&self) -> EngineResult<()> {
		if self.editor.active_document().is_none() {
			Err(EngineError::from_selection(SelectionError::NoDocument))
		} else {
			Ok(())
		}
	}

	pub(crate) async fn dispatch_sequence(&mut self, method: &str, args: serde_json::Value) -> EngineResult<serde_json::Value> {
		use crate::animation::SequenceAction;
		match self.sequences.dispatch(&self.editor, method, args)? {
			SequenceAction::Reply(value) => Ok(value),
			SequenceAction::Run(job) => job.run().await,
		}
	}

	pub(crate) async fn dispatch_animation(&mut self, request: crate::schema::AnimationRequest) -> EngineResult<serde_json::Value> {
		use crate::animation::{self, Response};
		match animation::dispatch(&mut self.editor, request)? {
			Response::Read(value) => Ok(value),
			Response::Write(messages, outcome) => crate::backend::to_value(self.settle_outcome(messages, outcome).await?),
			Response::Export(job) => job.run().await,
		}
	}

	pub async fn new_document(&mut self, name: String) -> EngineResult<DocumentSnapshot> {
		let previous = self.editor.active_document().map(|(id, _)| id);
		let messages = self.editor.handle_message(PortfolioMessage::NewDocumentWithName { name });
		self.settle_snapshot(messages, Pending::Open(previous)).await
	}

	pub async fn open_document(&mut self, path: PathBuf) -> EngineResult<DocumentSnapshot> {
		let previous = self.editor.active_document().map(|(id, _)| id);
		let messages = self.editor.handle_message(open_document_message(&path)?);
		self.settle_snapshot(messages, Pending::Open(previous)).await
	}

	pub async fn save_document(&mut self, path: PathBuf) -> EngineResult<SaveOutcome> {
		self.ensure_active_document()?;
		let messages = self.editor.handle_message(DocumentMessage::SaveDocumentAs);
		let (snapshot, pending) = self
			.finish(
				messages,
				Pending::Save {
					path: path.clone(),
					saved_bytes: None,
				},
			)
			.await?;
		let byte_length = match pending {
			Pending::Save { saved_bytes: Some(len), .. } => len,
			_ => return Err("Document save did not complete".into()),
		};
		Ok(SaveOutcome {
			path: path.to_string_lossy().into_owned(),
			byte_length,
			document_id: snapshot.document_id,
			revision: snapshot.revision,
		})
	}

	pub async fn export_png(&mut self, path: Option<PathBuf>, options: ExportPngOptions) -> EngineResult<ExportedPng> {
		self.ensure_active_document()?;
		self.editor.submit_png_export(&options).map_err(EngineError::from_selection)?;
		let (snapshot, pending) = self
			.finish(
				Vec::new(),
				Pending::Export {
					path: path.clone(),
					png_bytes: None,
				},
			)
			.await?;
		let bytes = match pending {
			Pending::Export { png_bytes: Some(bytes), .. } => bytes,
			_ => return Err("PNG export did not produce image bytes".into()),
		};
		let dimensions = png_dimensions(&bytes);
		Ok(ExportedPng {
			bytes,
			path: path.map(|p| p.to_string_lossy().into_owned()),
			width: dimensions.map(|(w, _)| w),
			height: dimensions.map(|(_, h)| h),
			document_id: snapshot.document_id,
			revision: snapshot.revision,
		})
	}

	pub fn read_document(&self) -> EngineResult<DocumentSnapshot> {
		self.ensure_active_document()?;
		self.editor.document_snapshot().map_err(EngineError::from_selection)
	}

	pub fn read_layers(&self, request: &ReadLayers) -> EngineResult<DocumentSnapshot> {
		self.ensure_active_document()?;
		self.editor.read_layers(request).map_err(EngineError::from_selection)
	}

	pub fn read_paths(&self, request: &ReadPaths) -> EngineResult<Vec<LayerPath>> {
		self.ensure_active_document()?;
		self.editor.read_paths(request).map_err(EngineError::from_selection)
	}

	pub async fn create_shapes(&mut self, request: &CreateShapes) -> EngineResult<DocumentSnapshot> {
		self.ensure_active_document()?;
		let messages = self.editor.create_shapes(request).map_err(EngineError::from_selection)?;
		self.settle_snapshot(messages, Pending::Geometry).await
	}

	pub async fn import_svg(&mut self, request: &ImportSvg) -> EngineResult<ImportSvgOutcome> {
		self.ensure_active_document()?;
		let (messages, mut outcome) = self.editor.import_svg(request).map_err(EngineError::from_selection)?;
		let (snapshot, _) = self.finish(messages, Pending::Geometry).await?;
		outcome.document_id = snapshot.document_id;
		outcome.revision = snapshot.revision;
		outcome.geometry_pending = snapshot.geometry_pending;
		Ok(outcome)
	}

	pub async fn edit_layers(&mut self, request: &EditLayers) -> EngineResult<WriteOutcome> {
		self.ensure_active_document()?;
		let (messages, outcome) = self.editor.edit_layers(request).map_err(EngineError::from_selection)?;
		self.settle_outcome(messages, outcome).await
	}

	pub async fn group_layers(&mut self, request: &GroupLayers) -> EngineResult<WriteOutcome> {
		self.ensure_active_document()?;
		let (messages, outcome) = self.editor.group_layers(request).map_err(EngineError::from_selection)?;
		self.settle_outcome(messages, outcome).await
	}

	pub async fn boolean_layers(&mut self, request: &BooleanLayers) -> EngineResult<WriteOutcome> {
		self.ensure_active_document()?;
		let (messages, outcome) = self.editor.boolean_layers(request).map_err(EngineError::from_selection)?;
		self.settle_outcome(messages, outcome).await
	}

	pub fn read_layer_parameters(&self, request: &ReadLayerParameters) -> EngineResult<Vec<LayerParameters>> {
		self.editor.read_layer_parameters(request).map_err(EngineError::from_selection)
	}

	pub async fn edit_layer_parameters(&mut self, request: &EditLayerParameters) -> EngineResult<WriteOutcome> {
		self.ensure_active_document()?;
		let (messages, outcome) = self.editor.edit_layer_parameters(request).map_err(EngineError::from_selection)?;
		self.settle_outcome(messages, outcome).await
	}

	pub async fn add_procedural_modifier(&mut self, request: &AddProceduralModifier) -> EngineResult<WriteOutcome> {
		self.ensure_active_document()?;
		let (messages, outcome) = self.editor.add_procedural_modifier(request).map_err(EngineError::from_selection)?;
		self.settle_outcome(messages, outcome).await
	}

	pub async fn delete_layers(&mut self, request: &DeleteLayers) -> EngineResult<WriteOutcome> {
		self.ensure_active_document()?;
		let (messages, outcome) = self.editor.delete_layers(request).map_err(EngineError::from_selection)?;
		self.settle_outcome(messages, outcome).await
	}

	pub async fn duplicate_layers(&mut self, request: &DuplicateLayers) -> EngineResult<WriteOutcome> {
		self.ensure_active_document()?;
		let (messages, outcome) = self.editor.duplicate_layers(request).map_err(EngineError::from_selection)?;
		self.settle_outcome(messages, outcome).await
	}

	pub async fn move_layers(&mut self, request: &MoveLayers) -> EngineResult<WriteOutcome> {
		self.ensure_active_document()?;
		let (messages, outcome) = self.editor.move_layers(request).map_err(EngineError::from_selection)?;
		self.settle_outcome(messages, outcome).await
	}

	pub async fn apply_document_batch(&mut self, request: &BatchDocumentOps) -> EngineResult<WriteOutcome> {
		self.ensure_active_document()?;
		match self.editor.apply_document_batch(request) {
			Ok((messages, outcome)) => self.settle_outcome(messages, outcome).await,
			Err(err) => {
				// Let any queued rollback render settle before surfacing the error.
				let _ = self.finish(Vec::new(), Pending::Geometry).await;
				Err(EngineError::from_selection(err))
			}
		}
	}

	pub async fn select_layers(&mut self, layer_ids: Vec<String>) -> EngineResult<DocumentSnapshot> {
		let (_, document) = self.editor.active_document().ok_or_else(|| EngineError::from_selection(SelectionError::NoDocument))?;
		let mut available: HashMap<_, _> = document.metadata().all_layers().map(|layer| (layer.to_node().0.to_string(), layer.to_node())).collect();
		let nodes = layer_ids
			.iter()
			.map(|id| available.remove(id).ok_or_else(|| EngineError::runtime(format!("Missing or duplicate layer {id}"))))
			.collect::<EngineResult<Vec<_>>>()?;
		let messages = self.editor.handle_message(NodeGraphMessage::SelectedNodesSet { nodes });
		self.settle_snapshot(messages, Pending::Geometry).await
	}

	pub async fn pointer_drag(&mut self, tool: DragTool, from: DVec2, to: DVec2) -> EngineResult<DocumentSnapshot> {
		let (_, document) = self.editor.active_document().ok_or_else(|| EngineError::from_selection(SelectionError::NoDocument))?;
		let msg = drag_message(document, tool, from, to);
		let messages = self.editor.handle_message(msg);
		self.settle_snapshot(messages, Pending::Geometry).await
	}

	pub async fn undo(&mut self) -> EngineResult<DocumentSnapshot> {
		self.ensure_active_document()?;
		if !self.editor.active_document().is_some_and(|(_, doc)| doc.can_undo()) {
			return Err("Nothing to undo".into());
		}
		let messages = self.editor.handle_message(DocumentMessage::Undo);
		self.settle_snapshot(messages, Pending::Geometry).await
	}

	pub async fn redo(&mut self) -> EngineResult<DocumentSnapshot> {
		self.ensure_active_document()?;
		if !self.editor.active_document().is_some_and(|(_, doc)| doc.can_redo()) {
			return Err("Nothing to redo".into());
		}
		let messages = self.editor.handle_message(DocumentMessage::Redo);
		self.settle_snapshot(messages, Pending::Geometry).await
	}

	async fn settle_snapshot(&mut self, messages: Vec<FrontendMessage>, pending: Pending) -> EngineResult<DocumentSnapshot> {
		let (snapshot, _) = self.finish(messages, pending).await?;
		Ok(snapshot)
	}

	async fn settle_outcome(&mut self, messages: Vec<FrontendMessage>, outcome: WriteOutcome) -> EngineResult<WriteOutcome> {
		let (snapshot, pending) = self.finish(messages, Pending::Outcome(outcome)).await?;
		match pending {
			Pending::Outcome(mut outcome) => {
				outcome.document_id = snapshot.document_id;
				outcome.revision = snapshot.revision;
				outcome.geometry_pending = snapshot.geometry_pending;
				Ok(outcome)
			}
			_ => unreachable!(),
		}
	}

	async fn finish(&mut self, mut messages: Vec<FrontendMessage>, mut pending: Pending) -> EngineResult<(DocumentSnapshot, Pending)> {
		loop {
			for message in messages {
				match message {
					FrontendMessage::DisplayDialog { title, .. } => return Err(format!("Editor opened a dialog: {title}").into()),
					FrontendMessage::DisplayDialogPanic { panic_info } => return Err(panic_info.into()),
					FrontendMessage::UpdateRenderStatus {
						status: RenderStatus::Error | RenderStatus::Panic,
					} => return Err("Graph evaluation failed".into()),
					FrontendMessage::TriggerSaveDocument { content, .. } => {
						let Pending::Save { path, saved_bytes } = &mut pending else {
							return Err("Unexpected document save".into());
						};
						if let Err(error) = write_output(path, &content) {
							self.editor.handle_message(DocumentMessage::SaveEndedWithoutFile { error: None });
							return Err(format!("Failed to write {}: {error}", path.display()).into());
						}
						*saved_bytes = Some(content.len());
						self.editor.handle_message(DocumentMessage::SavedDocument { path: Some(path.clone()) });
					}
					FrontendMessage::TriggerSaveFile { content, .. } => {
						let Pending::Export { path, png_bytes } = &mut pending else {
							return Err("Unexpected file export".into());
						};
						if let Some(dest) = path {
							write_output(dest, &content).map_err(|e| EngineError::runtime(format!("Failed to write {}: {e}", dest.display())))?;
						}
						*png_bytes = Some(content.into_vec());
					}
					_ => {}
				}
			}

			if let Pending::Open(previous) = pending
				&& self.editor.active_document().is_some_and(|(id, doc)| Some(id) != previous && doc.storage().is_some())
			{
				pending = Pending::Geometry;
			}

			let snapshot = self.editor.document_snapshot();
			let export_waiting = matches!(&pending, Pending::Export { png_bytes: None, .. });
			let save_waiting = matches!(&pending, Pending::Save { saved_bytes: None, .. });
			let open_waiting = matches!(&pending, Pending::Open(_));

			if snapshot.as_ref().is_ok_and(|s| s.geometry_pending) || export_waiting {
				self.runtime.update();
				self.runtime.run().await;
			} else if !open_waiting && !save_waiting {
				let current = snapshot.map_err(EngineError::from_selection)?;
				return Ok((current, pending));
			}

			self.wake.notified().await;
			messages = self.editor.handle_message(Message::Wake);
		}
	}
}

#[cfg(test)]
mod tests {
	use super::png_dimensions;

	#[test]
	fn parses_png_header_dimensions() {
		let mut buf = Vec::new();
		buf.extend_from_slice(b"\x89PNG\r\n\x1a\n");
		buf.extend_from_slice(&13u32.to_be_bytes());
		buf.extend_from_slice(b"IHDR");
		buf.extend_from_slice(&1280u32.to_be_bytes());
		buf.extend_from_slice(&720u32.to_be_bytes());
		assert_eq!(png_dimensions(&buf), Some((1280, 720)));
		assert_eq!(png_dimensions(b"not a png"), None);
	}
}
