//! Keep a native Graphite document and its undo history alive across JSON Lines requests.
//! Build once with cargo build -p graphite-editor --example native-driver, then run the binary directly.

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
use graphite_editor::messages::tool::common_functionality::stroke_options::StrokeOptionsUpdate;
use graphite_editor::messages::tool::tool_messages::freehand_tool::FreehandOptionsUpdate;
use graphite_editor::node_graph_executor::NodeRuntime;
use graphite_editor::selection::timeline::{EditTimeline, Error as TimelineError, SampleTimeline};
use graphite_editor::selection::{
	AddProceduralModifier, BatchDocumentOps, BooleanLayers, CreateShapes, DeleteLayers, DuplicateLayers, EditLayerParameters, EditLayers, EditSymbol, ExportPngOptions, GroupLayers, GroupSelection,
	LayerEdits, MoveLayers, ReadLayerParameters, ReadLayers, ReadPaths, ReadSelectionPaths, SelectionEdit, SelectionError, SetSelectionFill, WriteOutcome,
};
use graphite_editor::task::{Spawn, Task};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::error::Error;
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::Notify;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", rename_all_fields = "camelCase", deny_unknown_fields)]
enum Command {
	NewDocument {
		name: String,
	},
	OpenDocument {
		path: PathBuf,
	},
	SaveDocument {
		path: PathBuf,
	},
	ExportPng {
		path: PathBuf,
		#[serde(flatten)]
		options: ExportPngOptions,
	},
	SelectAll {},
	SelectLayers {
		layer_ids: Vec<String>,
	},
	Drag {
		tool: DragTool,
		from: DVec2,
		to: DVec2,
	},
	FreehandStroke {
		points: Vec<StrokePoint>,
		#[serde(default)]
		line_weight: Option<f64>,
		#[serde(default)]
		smooth: Option<bool>,
		#[serde(default)]
		pressure_width: Option<bool>,
	},
	ReadSelection {},
	ReadSelectionPaths(ReadSelectionPaths),
	ReadDocument {},
	ReadSymbols {},
	EditSymbol(EditSymbol),
	ReadTimeline {},
	EditTimeline(EditTimeline),
	SampleTimeline(SampleTimeline),
	TimelineMarkers {
		clip_id: document_format::animation::ClipId,
		from: u64,
		to: u64,
		#[serde(default)]
		looping: bool,
	},
	ReadLayers(ReadLayers),
	ReadPaths(ReadPaths),
	ReadLayerParameters(ReadLayerParameters),
	CreateShapes(CreateShapes),
	GroupSelection(GroupSelection),
	SetSelectionFill(SetSelectionFill),
	EditSelection(SelectionEdit),
	EditSelectedLayers(LayerEdits),
	EditLayers(EditLayers),
	EditLayerParameters(EditLayerParameters),
	AddProceduralModifier(AddProceduralModifier),
	GroupLayers(GroupLayers),
	BooleanLayers(BooleanLayers),
	DeleteLayers(DeleteLayers),
	DuplicateLayers(DuplicateLayers),
	MoveLayers(MoveLayers),
	ApplyDocumentBatch(BatchDocumentOps),
	Undo {},
	Redo {},
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
enum DragTool {
	Select,
	Path,
	Rectangle,
	Ellipse,
	Freehand,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct StrokePoint {
	position: DVec2,
	#[serde(default)]
	pressure: Option<f64>,
}

// Feed the same pointer messages as a desktop gesture. Scenarios specify document coordinates.
fn drag(document: &DocumentMessageHandler, tool: DragTool, from: DVec2, to: DVec2) -> Message {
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

// Feed a multi-point pressure-sensitive Freehand gesture in document coordinates.
fn freehand_stroke(document: &DocumentMessageHandler, points: &[StrokePoint], line_weight: Option<f64>, smooth: Option<bool>, pressure_width: Option<bool>) -> Result<Message> {
	let Some(first) = points.first() else {
		return Err("FreehandStroke requires at least one point".into());
	};
	let last = points.last().unwrap();

	let pointer = |point: &StrokePoint, mouse_keys| EditorPointerState {
		editor_position: document.metadata().document_to_viewport.transform_point2(point.position),
		mouse_keys,
		pressure: point.pressure,
		..Default::default()
	};
	let modifier_keys = ModifierKeys::empty();

	let mut messages: Vec<Message> = Vec::with_capacity(points.len() + 6);
	messages.push(ToolMessage::ActivateToolFreehand.into());
	if let Some(weight) = line_weight {
		messages.push(
			FreehandToolMessage::UpdateOptions {
				options: FreehandOptionsUpdate::StrokeOption(StrokeOptionsUpdate::LineWeight(weight)),
			}
			.into(),
		);
	}
	if let Some(smooth) = smooth {
		messages.push(
			FreehandToolMessage::UpdateOptions {
				options: FreehandOptionsUpdate::Smooth(smooth),
			}
			.into(),
		);
	}
	if let Some(pressure_width) = pressure_width {
		messages.push(
			FreehandToolMessage::UpdateOptions {
				options: FreehandOptionsUpdate::PressureWidth(pressure_width),
			}
			.into(),
		);
	}

	messages.push(
		InputPreprocessorMessage::PointerMove {
			editor_mouse_state: pointer(first, MouseKeys::empty()),
			modifier_keys,
			earlier: Vec::new(),
		}
		.into(),
	);
	messages.push(
		InputPreprocessorMessage::PointerDown {
			editor_mouse_state: pointer(first, MouseKeys::LEFT),
			modifier_keys,
		}
		.into(),
	);
	for point in &points[1..] {
		messages.push(
			InputPreprocessorMessage::PointerMove {
				editor_mouse_state: pointer(point, MouseKeys::LEFT),
				modifier_keys,
				earlier: Vec::new(),
			}
			.into(),
		);
	}
	messages.push(
		InputPreprocessorMessage::PointerUp {
			editor_mouse_state: pointer(last, MouseKeys::empty()),
			modifier_keys,
		}
		.into(),
	);

	Ok(Message::Batched {
		messages: messages.into_boxed_slice(),
	})
}

fn write_output(path: &Path, bytes: &[u8]) -> io::Result<()> {
	let mut staging = path.as_os_str().to_owned();
	staging.push(format!(".{}.writing", std::process::id()));
	let mut file = std::fs::File::create_new(&staging)?;
	let written = file.write_all(bytes);
	drop(file);
	let result = written.and_then(|()| std::fs::rename(&staging, path));
	if result.is_err() {
		let _ = std::fs::remove_file(staging);
	}
	result
}

struct Spawner;

impl Spawn for Spawner {
	fn spawn(&self, task: Task) {
		tokio::spawn(task);
	}
}

struct Driver {
	editor: Editor,
	runtime: NodeRuntime,
	wake: Arc<Notify>,
}

// Rendering, mounting document storage, and writing an export can complete on different wakeups.
enum Pending {
	Geometry,
	Outcome(WriteOutcome),
	Open(Option<DocumentId>),
	Save(PathBuf),
	Export(PathBuf),
}

impl Driver {
	async fn new() -> Result<Self> {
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
			.with_random_seed(SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos() as u64)
			.build();
		editor.handle_message(PortfolioMessage::Init);
		// Only exports need full resolution. Keep the viewport small for geometry and history checks.
		editor.handle_message(ViewportMessage::Update {
			x: 0.,
			y: 0.,
			width: 512.,
			height: 512.,
			scale: 1.,
			inset: (0., 0.),
		});
		Ok(Self { editor, runtime, wake })
	}

	async fn execute(&mut self, command: Command) -> Result<Value> {
		let mut pending = match command {
			Command::NewDocument { .. } | Command::OpenDocument { .. } => Pending::Open(self.editor.active_document().map(|(id, _)| id)),
			_ if self.editor.active_document().is_none() => return Err(SelectionError::NoDocument.into()),
			_ => Pending::Geometry,
		};
		let messages = match command {
			Command::NewDocument { name } => self.editor.handle_message(PortfolioMessage::NewDocumentWithName { name }),
			Command::OpenDocument { path } => {
				let document_name = path.file_stem().map(|name| name.to_string_lossy().into_owned());
				let content = std::fs::read(path)?;
				if content.trim_ascii_start().starts_with(b"{") {
					self.editor.handle_message(PortfolioMessage::OpenLegacyDocumentFile {
						document_name,
						document_path: None,
						document_serialized_content: String::from_utf8(content)?,
					})
				} else {
					self.editor.handle_message(PortfolioMessage::OpenDocumentFile {
						document_name,
						document_path: None,
						content,
						fresh_identity: true,
					})
				}
			}
			Command::SaveDocument { path } => {
				pending = Pending::Save(path);
				self.editor.handle_message(DocumentMessage::SaveDocumentAs)
			}
			Command::ExportPng { path, options } => {
				pending = Pending::Export(path);
				self.editor.submit_png_export(&options)?;
				Vec::new()
			}
			Command::ReadSelection {} => return Ok(serde_json::to_value(self.editor.selection_snapshot()?)?),
			Command::ReadSelectionPaths(request) => return Ok(serde_json::to_value(self.editor.read_selection_paths(&request)?)?),
			Command::ReadDocument {} => return Ok(serde_json::to_value(self.editor.document_snapshot()?)?),
			Command::ReadSymbols {} => return Ok(serde_json::to_value(self.editor.read_symbols()?)?),
			Command::ReadTimeline {} => return Ok(serde_json::to_value(self.editor.read_timeline()?)?),
			Command::SampleTimeline(request) => return Ok(serde_json::to_value(self.editor.sample_timeline(&request)?)?),
			Command::TimelineMarkers { clip_id, from, to, looping } => {
				let hits = self.editor.timeline_markers(clip_id, from, to, looping)?;
				// A single JSON line must fit in memory even for a u64 interval on a one-tick loop.
				let mut output = Vec::new();
				for hit in hits {
					if output.len() == 1_000_000 {
						return Err(TimelineError::Limit.into());
					}
					output.push(hit);
				}
				return Ok(serde_json::to_value(output)?);
			}
			Command::EditTimeline(request) => {
				let (messages, outcome) = self.editor.edit_timeline(&request)?;
				pending = Pending::Outcome(outcome);
				messages
			}
			Command::EditSymbol(request) => {
				let (messages, outcome) = self.editor.edit_symbol(&request)?;
				pending = Pending::Outcome(outcome);
				messages
			}
			Command::ReadLayers(request) => return Ok(serde_json::to_value(self.editor.read_layers(&request)?)?),
			Command::ReadPaths(request) => return Ok(serde_json::to_value(self.editor.read_paths(&request)?)?),
			Command::ReadLayerParameters(request) => return Ok(serde_json::to_value(self.editor.read_layer_parameters(&request)?)?),
			Command::SelectAll {} => self.editor.handle_message(DocumentMessage::SelectAllLayers),
			Command::SelectLayers { layer_ids } => {
				let (_, document) = self.editor.active_document().ok_or(SelectionError::NoDocument)?;
				let mut available: HashMap<_, _> = document.metadata().all_layers().map(|layer| (layer.to_node().0.to_string(), layer.to_node())).collect();
				let nodes = layer_ids
					.iter()
					.map(|id| available.remove(id).ok_or_else(|| format!("Missing or duplicate layer {id}")))
					.collect::<std::result::Result<_, _>>()?;
				self.editor.handle_message(NodeGraphMessage::SelectedNodesSet { nodes })
			}
			Command::Drag { tool, from, to } => {
				let (_, document) = self.editor.active_document().ok_or(SelectionError::NoDocument)?;
				self.editor.handle_message(drag(document, tool, from, to))
			}
			Command::FreehandStroke {
				points,
				line_weight,
				smooth,
				pressure_width,
			} => {
				let (_, document) = self.editor.active_document().ok_or(SelectionError::NoDocument)?;
				let message = freehand_stroke(document, &points, line_weight, smooth, pressure_width)?;
				self.editor.handle_message(message)
			}
			Command::CreateShapes(request) => self.editor.create_shapes(&request)?,
			Command::GroupSelection(request) => self.editor.group_selection(&request)?,
			Command::SetSelectionFill(request) => self.editor.set_selection_fill(&request)?,
			Command::EditSelection(request) => self.editor.edit_selection(&request)?,
			Command::EditSelectedLayers(request) => self.editor.edit_selected_layers(&request)?,
			Command::EditLayers(request) => {
				let (messages, outcome) = self.editor.edit_layers(&request)?;
				pending = Pending::Outcome(outcome);
				messages
			}
			Command::EditLayerParameters(request) => {
				let (messages, outcome) = self.editor.edit_layer_parameters(&request)?;
				pending = Pending::Outcome(outcome);
				messages
			}
			Command::AddProceduralModifier(request) => {
				let (messages, outcome) = self.editor.add_procedural_modifier(&request)?;
				pending = Pending::Outcome(outcome);
				messages
			}
			Command::GroupLayers(request) => {
				let (messages, outcome) = self.editor.group_layers(&request)?;
				pending = Pending::Outcome(outcome);
				messages
			}
			Command::BooleanLayers(request) => {
				let (messages, outcome) = self.editor.boolean_layers(&request)?;
				pending = Pending::Outcome(outcome);
				messages
			}
			Command::DeleteLayers(request) => {
				let (messages, outcome) = self.editor.delete_layers(&request)?;
				pending = Pending::Outcome(outcome);
				messages
			}
			Command::DuplicateLayers(request) => {
				let (messages, outcome) = self.editor.duplicate_layers(&request)?;
				pending = Pending::Outcome(outcome);
				messages
			}
			Command::MoveLayers(request) => {
				let (messages, outcome) = self.editor.move_layers(&request)?;
				pending = Pending::Outcome(outcome);
				messages
			}
			Command::ApplyDocumentBatch(request) => match self.editor.apply_document_batch(&request) {
				Ok((messages, outcome)) => {
					pending = Pending::Outcome(outcome);
					messages
				}
				Err(err) => {
					// If an in-batch rollback queued a graph render, let it settle before returning the error.
					let _ = self.finish(Vec::new(), Pending::Geometry).await;
					return Err(err.into());
				}
			},
			Command::Undo {} => {
				if !self.editor.active_document().is_some_and(|(_, doc)| doc.can_undo()) {
					return Err("Nothing to undo".into());
				}
				self.editor.handle_message(DocumentMessage::Undo)
			}
			Command::Redo {} => {
				if !self.editor.active_document().is_some_and(|(_, doc)| doc.can_redo()) {
					return Err("Nothing to redo".into());
				}
				self.editor.handle_message(DocumentMessage::Redo)
			}
		};
		self.finish(messages, pending).await
	}

	async fn finish(&mut self, mut messages: Vec<FrontendMessage>, mut pending: Pending) -> Result<Value> {
		loop {
			for message in messages {
				match message {
					FrontendMessage::DisplayDialog { title, .. } => return Err(format!("Editor opened a dialog: {title}").into()),
					FrontendMessage::DisplayDialogPanic { panic_info } => return Err(panic_info.into()),
					FrontendMessage::UpdateRenderStatus {
						status: RenderStatus::Error | RenderStatus::Panic,
					} => return Err("Graph evaluation failed".into()),
					FrontendMessage::TriggerSaveDocument { content, .. } => {
						let Pending::Save(path) = pending else { return Err("Unexpected document save".into()) };
						if let Err(error) = write_output(&path, &content) {
							self.editor.handle_message(DocumentMessage::SaveEndedWithoutFile { error: None });
							return Err(error.into());
						}
						self.editor.handle_message(DocumentMessage::SavedDocument { path: Some(path) });
						pending = Pending::Geometry;
					}
					FrontendMessage::TriggerSaveFile { content, .. } => {
						let Pending::Export(path) = pending else { return Err("Unexpected export".into()) };
						write_output(&path, &content)?;
						pending = Pending::Geometry;
					}
					_ => {}
				}
			}
			if let Pending::Open(previous) = pending
				&& self.editor.active_document().is_some_and(|(id, doc)| Some(id) != previous && doc.storage().is_some())
			{
				pending = Pending::Geometry;
			}
			let snapshot = self.editor.selection_snapshot();
			if snapshot.as_ref().is_ok_and(|selection| selection.geometry_pending) || matches!(pending, Pending::Export(_)) {
				self.runtime.update();
				self.runtime.run().await;
			} else if matches!(pending, Pending::Geometry) {
				return Ok(serde_json::to_value(snapshot?)?);
			} else if let Pending::Outcome(mut outcome) = pending {
				let current = snapshot?;
				outcome.document_id = current.document_id;
				outcome.revision = current.revision;
				outcome.geometry_pending = current.geometry_pending;
				return Ok(serde_json::to_value(outcome)?);
			}
			self.wake.notified().await;
			messages = self.editor.handle_message(Message::Wake);
		}
	}
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
	let mut driver = Driver::new().await?;
	let mut stdout = io::stdout().lock();
	for line in io::stdin().lock().lines() {
		let line = line?;
		let result = match serde_json::from_str(&line) {
			Ok(command) => match tokio::time::timeout(Duration::from_secs(30), driver.execute(command)).await {
				Ok(result) => result,
				Err(timeout) => {
					// A late completion must never satisfy a subsequent command.
					writeln!(stdout, "{}", json!({"ok":false,"error":"Editor timed out, ending session"}))?;
					return Err(timeout.into());
				}
			},
			Err(error) => Err(error.into()),
		};
		let response = match result {
			Ok(value) => json!({"ok":true,"result":value}),
			Err(error) => {
				let mut response = json!({"ok":false,"error":error.to_string()});
				if let Some(error) = error.downcast_ref::<TimelineError>() {
					response["code"] = json!(error.code());
				} else if error.is::<serde_json::Error>() {
					response["code"] = json!("InvalidRequest");
				}
				response
			}
		};
		writeln!(stdout, "{response}")?;
		stdout.flush()?;
	}
	Ok(())
}
