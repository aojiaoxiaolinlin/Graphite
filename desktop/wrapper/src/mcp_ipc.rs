//! MCP IPC adapter methods exposed on [`DesktopWrapper`].
//!
//! Keeps all `graphite_editor::selection` dispatch strictly inside `desktop/wrapper` while
//! preserving zero edits to `editor/` core logic.

use super::DesktopWrapper;
use super::DesktopWrapperMessageDispatcher;
use super::intercept_frontend_message::intercept_frontend_message;
use super::messages::DesktopFrontendMessage;
use glam::DVec2;
use graphite_editor::messages::animation::request::AnimationRequest;
use graphite_editor::messages::input_mapper::utility_types::keyboard::ModifierKeys;
use graphite_editor::messages::input_mapper::utility_types::pointer::{EditorPointerState, MouseKeys};
use graphite_editor::messages::prelude::*;
use graphite_editor::selection::{
	AddProceduralModifier, BatchDocumentOps, BooleanLayers, CreateShapes, DeleteLayers, DocumentSnapshot, DuplicateLayers, EditLayerParameters, EditLayers, ExportPngOptions, GroupLayers,
	MoveLayers, ReadLayerParameters, ReadLayers, ReadPaths, SelectionError, WriteOutcome,
};
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashMap;
use std::path::PathBuf;

#[derive(Debug, Clone)]
pub struct IpcError {
	pub code: String,
	pub message: String,
}

/// Phase 0 wire validation for the future animation dispatcher. Writes use the existing
/// WaitOutcome path and selection errors (including Busy and StaleDocument).
pub fn parse_animation_request(method: &str, params: Value) -> Result<AnimationRequest, IpcError> {
	AnimationRequest::parse(method, params).map_err(IpcError::invalid_params)
}

impl IpcError {
	pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
		Self {
			code: code.into(),
			message: message.into(),
		}
	}

	pub fn invalid_params(message: impl Into<String>) -> Self {
		Self::new("InvalidParams", message)
	}

	pub fn from_selection(err: SelectionError) -> Self {
		Self {
			code: selection_error_code(&err).to_string(),
			message: err.to_string(),
		}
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
	}
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DragTool {
	Select,
	Path,
	Rectangle,
	Ellipse,
	Freehand,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PointerActionKind {
	Move,
	Down,
	Up,
}

pub enum IpcDispatchOutcome {
	/// Completed synchronously with JSON result (plus any frontend messages for the desktop UI).
	Immediate(Value),
	/// Wait until the active document changes from `previous` and finishes initial geometry evaluation.
	WaitOpen { previous: Option<DocumentId> },
	/// Wait until `geometryPending` clears and return the fresh `DocumentSnapshot`.
	WaitSnapshot,
	/// Wait until `geometryPending` clears and return the updated `WriteOutcome`.
	WaitOutcome(WriteOutcome),
	/// Wait until `TriggerSaveDocument` arrives for `path`.
	WaitSave { path: PathBuf },
	/// Wait until `TriggerSaveFile` arrives for the submitted PNG export.
	WaitExportPng { path: Option<PathBuf> },
}

pub struct IpcDispatchResult {
	pub outcome: Result<IpcDispatchOutcome, IpcError>,
	pub frontend_messages: Vec<DesktopFrontendMessage>,
}

/// Active document state summary for IPC wait/readback coordination.
pub struct ActiveDocumentState {
	pub document_id: DocumentId,
	pub revision: String,
	pub geometry_pending: bool,
	pub storage_ready: bool,
	pub can_undo: bool,
	pub can_redo: bool,
}

impl DesktopWrapper {
	/// Read lightweight status of the active document (used by the desktop IPC coordinator).
	pub fn active_document_state(&self) -> Option<ActiveDocumentState> {
		let (document_id, doc) = self.editor.active_document()?;
		let geometry_pending = self.editor.document_snapshot().map(|s| s.geometry_pending).unwrap_or(false);
		Some(ActiveDocumentState {
			document_id,
			revision: doc.current_hash().to_string(),
			geometry_pending,
			storage_ready: doc.storage().is_some(),
			can_undo: doc.can_undo(),
			can_redo: doc.can_redo(),
		})
	}

	/// Read a fresh [`DocumentSnapshot`] directly from the editor.
	pub fn ipc_document_snapshot(&self) -> Result<DocumentSnapshot, IpcError> {
		self.editor.document_snapshot().map_err(IpcError::from_selection)
	}

	/// Map a point in document coordinates into viewport physical coordinates (relative to viewport origin).
	pub fn document_point_to_viewport(&self, point: DVec2) -> Result<DVec2, IpcError> {
		let (_, doc) = self.editor.active_document().ok_or_else(|| IpcError::from_selection(SelectionError::NoDocument))?;
		Ok(doc.metadata().document_to_viewport.transform_point2(point))
	}

	/// Mark a pending IPC save as completed or failed inside the editor.
	pub fn finish_ipc_save(&mut self, result: Result<PathBuf, String>) -> Vec<DesktopFrontendMessage> {
		let msg = match result {
			Ok(path) => DocumentMessage::SavedDocument { path: Some(path) },
			Err(error) => DocumentMessage::SaveEndedWithoutFile { error: Some(error) },
		};
		let raw = self.editor.handle_message(msg);
		self.translate_frontend_messages(raw)
	}

	/// Dispatch an IPC method against the live desktop `Editor` on the desktop main thread.
	///
	/// Every emitted `FrontendMessage` is passed through the standard desktop frontend interceptor
	/// so the egui UI, viewport bounds, and node runtime wake signals stay in complete sync.
	pub fn dispatch_ipc(&mut self, method: &str, params: Value, viewport_logical_offset: DVec2) -> IpcDispatchResult {
		match self.dispatch_ipc_inner(method, params, viewport_logical_offset) {
			Ok((outcome, raw_frontend)) => {
				let frontend_messages = self.translate_frontend_messages(raw_frontend);
				IpcDispatchResult {
					outcome: Ok(outcome),
					frontend_messages,
				}
			}
			Err((err, raw_frontend)) => {
				let frontend_messages = self.translate_frontend_messages(raw_frontend);
				IpcDispatchResult {
					outcome: Err(err),
					frontend_messages,
				}
			}
		}
	}

	fn translate_frontend_messages(&mut self, raw: Vec<FrontendMessage>) -> Vec<DesktopFrontendMessage> {
		let mut dispatcher = DesktopWrapperMessageDispatcher::new(&mut self.editor);
		let mut to_ui = Vec::new();
		for message in raw {
			if let Some(remaining) = intercept_frontend_message(&mut dispatcher, message) {
				to_ui.push(remaining);
			}
		}
		if !to_ui.is_empty() {
			dispatcher.respond(DesktopFrontendMessage::ToUi(to_ui));
		}
		dispatcher.execute()
	}

	fn ensure_active_document(&self) -> Result<(), IpcError> {
		if self.editor.active_document().is_none() {
			Err(IpcError::from_selection(SelectionError::NoDocument))
		} else {
			Ok(())
		}
	}

	fn dispatch_ipc_inner(&mut self, method: &str, params: Value, viewport_logical_offset: DVec2) -> Result<(IpcDispatchOutcome, Vec<FrontendMessage>), (IpcError, Vec<FrontendMessage>)> {
		let wrap_err = |e: IpcError| (e, Vec::new());

		match method {
			"new_document" => {
				#[derive(Default, Deserialize)]
				#[serde(rename_all = "camelCase", deny_unknown_fields)]
				struct Args {
					#[serde(default = "default_doc_name")]
					name: String,
				}
				fn default_doc_name() -> String {
					"Untitled Document".to_string()
				}
				let args: Args = serde_json::from_value(params).map_err(|e| wrap_err(IpcError::invalid_params(format!("Invalid arguments for new_document: {e}"))))?;
				let previous = self.editor.active_document().map(|(id, _)| id);
				let messages = self.editor.handle_message(PortfolioMessage::NewDocumentWithName { name: args.name });
				Ok((IpcDispatchOutcome::WaitOpen { previous }, messages))
			}
			"open_document" => {
				#[derive(Deserialize)]
				#[serde(rename_all = "camelCase", deny_unknown_fields)]
				struct Args {
					path: PathBuf,
				}
				let args: Args = serde_json::from_value(params).map_err(|e| wrap_err(IpcError::invalid_params(format!("Invalid arguments for open_document: {e}"))))?;
				let content = std::fs::read(&args.path).map_err(|e| wrap_err(IpcError::new("IoError", format!("Failed to read {}: {e}", args.path.display()))))?;
				let previous = self.editor.active_document().map(|(id, _)| id);
				let messages = self.editor.handle_message(PortfolioMessage::OpenDocumentFile {
					document_name: args.path.file_stem().map(|name| name.to_string_lossy().into_owned()),
					document_path: None,
					content,
					fresh_identity: true,
				});
				Ok((IpcDispatchOutcome::WaitOpen { previous }, messages))
			}
			"save_document" => {
				#[derive(Deserialize)]
				#[serde(rename_all = "camelCase", deny_unknown_fields)]
				struct Args {
					path: PathBuf,
				}
				let args: Args = serde_json::from_value(params).map_err(|e| wrap_err(IpcError::invalid_params(format!("Invalid arguments for save_document: {e}"))))?;
				self.ensure_active_document().map_err(wrap_err)?;
				let messages = self.editor.handle_message(DocumentMessage::SaveDocumentAs);
				Ok((IpcDispatchOutcome::WaitSave { path: args.path }, messages))
			}
			"read_document" => {
				self.ensure_active_document().map_err(wrap_err)?;
				let snap = self.editor.document_snapshot().map_err(|e| wrap_err(IpcError::from_selection(e)))?;
				let val = serde_json::to_value(snap).map_err(|e| wrap_err(IpcError::new("InternalError", e.to_string())))?;
				Ok((IpcDispatchOutcome::Immediate(val), Vec::new()))
			}
			"read_layers" => {
				let req: ReadLayers = serde_json::from_value(params).map_err(|e| wrap_err(IpcError::invalid_params(format!("Invalid arguments for read_layers: {e}"))))?;
				self.ensure_active_document().map_err(wrap_err)?;
				let snap = self.editor.read_layers(&req).map_err(|e| wrap_err(IpcError::from_selection(e)))?;
				let val = serde_json::to_value(snap).map_err(|e| wrap_err(IpcError::new("InternalError", e.to_string())))?;
				Ok((IpcDispatchOutcome::Immediate(val), Vec::new()))
			}
			"read_paths" => {
				let req: ReadPaths = serde_json::from_value(params).map_err(|e| wrap_err(IpcError::invalid_params(format!("Invalid arguments for read_paths: {e}"))))?;
				self.ensure_active_document().map_err(wrap_err)?;
				let paths = self.editor.read_paths(&req).map_err(|e| wrap_err(IpcError::from_selection(e)))?;
				let val = serde_json::to_value(paths).map_err(|e| wrap_err(IpcError::new("InternalError", e.to_string())))?;
				Ok((IpcDispatchOutcome::Immediate(val), Vec::new()))
			}
			"read_layer_parameters" => {
				let req: ReadLayerParameters = serde_json::from_value(params).map_err(|e| wrap_err(IpcError::invalid_params(format!("Invalid arguments for read_layer_parameters: {e}"))))?;
				let list = self.editor.read_layer_parameters(&req).map_err(|e| wrap_err(IpcError::from_selection(e)))?;
				let val = serde_json::to_value(list).map_err(|e| wrap_err(IpcError::new("InternalError", e.to_string())))?;
				Ok((IpcDispatchOutcome::Immediate(val), Vec::new()))
			}
			"create_shapes" => {
				let req: CreateShapes = serde_json::from_value(params).map_err(|e| wrap_err(IpcError::invalid_params(format!("Invalid arguments for create_shapes: {e}"))))?;
				self.ensure_active_document().map_err(wrap_err)?;
				let messages = self.editor.create_shapes(&req).map_err(|e| wrap_err(IpcError::from_selection(e)))?;
				Ok((IpcDispatchOutcome::WaitSnapshot, messages))
			}
			"edit_layers" => {
				let req: EditLayers = serde_json::from_value(params).map_err(|e| wrap_err(IpcError::invalid_params(format!("Invalid arguments for edit_layers: {e}"))))?;
				self.ensure_active_document().map_err(wrap_err)?;
				let (messages, outcome) = self.editor.edit_layers(&req).map_err(|e| wrap_err(IpcError::from_selection(e)))?;
				Ok((IpcDispatchOutcome::WaitOutcome(outcome), messages))
			}
			"edit_layer_parameters" => {
				let req: EditLayerParameters = serde_json::from_value(params).map_err(|e| wrap_err(IpcError::invalid_params(format!("Invalid arguments for edit_layer_parameters: {e}"))))?;
				self.ensure_active_document().map_err(wrap_err)?;
				let (messages, outcome) = self.editor.edit_layer_parameters(&req).map_err(|e| wrap_err(IpcError::from_selection(e)))?;
				Ok((IpcDispatchOutcome::WaitOutcome(outcome), messages))
			}
			"add_procedural_modifier" => {
				let req: AddProceduralModifier =
					serde_json::from_value(params).map_err(|e| wrap_err(IpcError::invalid_params(format!("Invalid arguments for add_procedural_modifier: {e}"))))?;
				self.ensure_active_document().map_err(wrap_err)?;
				let (messages, outcome) = self.editor.add_procedural_modifier(&req).map_err(|e| wrap_err(IpcError::from_selection(e)))?;
				Ok((IpcDispatchOutcome::WaitOutcome(outcome), messages))
			}
			"group_layers" => {
				let req: GroupLayers = serde_json::from_value(params).map_err(|e| wrap_err(IpcError::invalid_params(format!("Invalid arguments for group_layers: {e}"))))?;
				self.ensure_active_document().map_err(wrap_err)?;
				let (messages, outcome) = self.editor.group_layers(&req).map_err(|e| wrap_err(IpcError::from_selection(e)))?;
				Ok((IpcDispatchOutcome::WaitOutcome(outcome), messages))
			}
			"boolean_layers" => {
				let req: BooleanLayers = serde_json::from_value(params).map_err(|e| wrap_err(IpcError::invalid_params(format!("Invalid arguments for boolean_layers: {e}"))))?;
				self.ensure_active_document().map_err(wrap_err)?;
				let (messages, outcome) = self.editor.boolean_layers(&req).map_err(|e| wrap_err(IpcError::from_selection(e)))?;
				Ok((IpcDispatchOutcome::WaitOutcome(outcome), messages))
			}
			"delete_layers" => {
				let req: DeleteLayers = serde_json::from_value(params).map_err(|e| wrap_err(IpcError::invalid_params(format!("Invalid arguments for delete_layers: {e}"))))?;
				self.ensure_active_document().map_err(wrap_err)?;
				let (messages, outcome) = self.editor.delete_layers(&req).map_err(|e| wrap_err(IpcError::from_selection(e)))?;
				Ok((IpcDispatchOutcome::WaitOutcome(outcome), messages))
			}
			"duplicate_layers" => {
				let req: DuplicateLayers = serde_json::from_value(params).map_err(|e| wrap_err(IpcError::invalid_params(format!("Invalid arguments for duplicate_layers: {e}"))))?;
				self.ensure_active_document().map_err(wrap_err)?;
				let (messages, outcome) = self.editor.duplicate_layers(&req).map_err(|e| wrap_err(IpcError::from_selection(e)))?;
				Ok((IpcDispatchOutcome::WaitOutcome(outcome), messages))
			}
			"move_layers" => {
				let req: MoveLayers = serde_json::from_value(params).map_err(|e| wrap_err(IpcError::invalid_params(format!("Invalid arguments for move_layers: {e}"))))?;
				self.ensure_active_document().map_err(wrap_err)?;
				let (messages, outcome) = self.editor.move_layers(&req).map_err(|e| wrap_err(IpcError::from_selection(e)))?;
				Ok((IpcDispatchOutcome::WaitOutcome(outcome), messages))
			}
			"apply_document_batch" => {
				let req: BatchDocumentOps = serde_json::from_value(params).map_err(|e| wrap_err(IpcError::invalid_params(format!("Invalid arguments for apply_document_batch: {e}"))))?;
				self.ensure_active_document().map_err(wrap_err)?;
				match self.editor.apply_document_batch(&req) {
					Ok((messages, outcome)) => Ok((IpcDispatchOutcome::WaitOutcome(outcome), messages)),
					Err(err) => {
						// Wake the node runtime so any rolled-back graph state renders cleanly.
						let wake = self.editor.handle_message(Message::Wake);
						Err((IpcError::from_selection(err), wake))
					}
				}
			}
			"undo" => {
				self.ensure_active_document().map_err(wrap_err)?;
				if !self.editor.active_document().is_some_and(|(_, doc)| doc.can_undo()) {
					return Err(wrap_err(IpcError::new("NothingToUndo", "Nothing to undo")));
				}
				let messages = self.editor.handle_message(DocumentMessage::Undo);
				Ok((IpcDispatchOutcome::WaitSnapshot, messages))
			}
			"redo" => {
				self.ensure_active_document().map_err(wrap_err)?;
				if !self.editor.active_document().is_some_and(|(_, doc)| doc.can_redo()) {
					return Err(wrap_err(IpcError::new("NothingToRedo", "Nothing to redo")));
				}
				let messages = self.editor.handle_message(DocumentMessage::Redo);
				Ok((IpcDispatchOutcome::WaitSnapshot, messages))
			}
			"select_layers" => {
				#[derive(Deserialize)]
				#[serde(rename_all = "camelCase", deny_unknown_fields)]
				struct Args {
					layer_ids: Vec<String>,
				}
				let args: Args = serde_json::from_value(params).map_err(|e| wrap_err(IpcError::invalid_params(format!("Invalid arguments for select_layers: {e}"))))?;
				let (_, document) = self.editor.active_document().ok_or_else(|| wrap_err(IpcError::from_selection(SelectionError::NoDocument)))?;
				let mut available: HashMap<_, _> = document.metadata().all_layers().map(|layer| (layer.to_node().0.to_string(), layer.to_node())).collect();
				let nodes = args
					.layer_ids
					.iter()
					.map(|id| available.remove(id).ok_or_else(|| wrap_err(IpcError::new("NotFound", format!("Missing or duplicate layer {id}")))))
					.collect::<Result<Vec<_>, _>>()?;
				let messages = self.editor.handle_message(NodeGraphMessage::SelectedNodesSet { nodes });
				Ok((IpcDispatchOutcome::WaitSnapshot, messages))
			}
			"pointer_drag" => {
				#[derive(Deserialize)]
				#[serde(rename_all = "camelCase", deny_unknown_fields)]
				struct Args {
					tool: DragTool,
					from: DVec2,
					to: DVec2,
				}
				let args: Args = serde_json::from_value(params).map_err(|e| wrap_err(IpcError::invalid_params(format!("Invalid arguments for pointer_drag: {e}"))))?;
				let (_, document) = self.editor.active_document().ok_or_else(|| wrap_err(IpcError::from_selection(SelectionError::NoDocument)))?;
				let msg = drag_message(document, viewport_logical_offset, args.tool, args.from, args.to);
				let messages = self.editor.handle_message(msg);
				Ok((IpcDispatchOutcome::WaitSnapshot, messages))
			}
			"export_png" => {
				#[derive(Default, Deserialize)]
				#[serde(rename_all = "camelCase", deny_unknown_fields)]
				struct Args {
					path: Option<PathBuf>,
					#[allow(dead_code)]
					include_image: Option<bool>,
					#[serde(flatten)]
					options: ExportPngOptions,
				}
				let args: Args = serde_json::from_value(params).map_err(|e| wrap_err(IpcError::invalid_params(format!("Invalid arguments for export_png: {e}"))))?;
				self.ensure_active_document().map_err(wrap_err)?;
				self.editor.submit_png_export(&args.options).map_err(|e| wrap_err(IpcError::from_selection(e)))?;
				let messages = vec![FrontendMessage::WakeNodeRuntime];
				Ok((IpcDispatchOutcome::WaitExportPng { path: args.path }, messages))
			}
			// --- Desktop-only interactive test / inspection helpers (not advertised as MCP tools) ---
			"desktop_activate_tool" => {
				#[derive(Deserialize)]
				#[serde(rename_all = "camelCase", deny_unknown_fields)]
				struct Args {
					tool: DragTool,
				}
				let args: Args = serde_json::from_value(params).map_err(|e| wrap_err(IpcError::invalid_params(format!("Invalid arguments for desktop_activate_tool: {e}"))))?;
				let messages = self.editor.handle_message(activate_tool_message(args.tool));
				Ok((IpcDispatchOutcome::Immediate(serde_json::json!({ "ok": true })), messages))
			}
			"desktop_pointer_step" => {
				#[derive(Deserialize)]
				#[serde(rename_all = "camelCase", deny_unknown_fields)]
				struct Args {
					action: PointerActionKind,
					position: DVec2,
					#[serde(default)]
					left_pressed: bool,
				}
				let args: Args = serde_json::from_value(params).map_err(|e| wrap_err(IpcError::invalid_params(format!("Invalid arguments for desktop_pointer_step: {e}"))))?;
				let (_, document) = self.editor.active_document().ok_or_else(|| wrap_err(IpcError::from_selection(SelectionError::NoDocument)))?;
				let editor_position = document.metadata().document_to_viewport.transform_point2(args.position) + viewport_logical_offset;
				let mouse_keys = if args.left_pressed { MouseKeys::LEFT } else { MouseKeys::empty() };
				let editor_mouse_state = EditorPointerState {
					editor_position,
					mouse_keys,
					..Default::default()
				};
				let modifier_keys = ModifierKeys::empty();
				let msg: Message = match args.action {
					PointerActionKind::Move => InputPreprocessorMessage::PointerMove {
						editor_mouse_state,
						modifier_keys,
						earlier: Vec::new(),
					}
					.into(),
					PointerActionKind::Down => InputPreprocessorMessage::PointerDown {
						editor_mouse_state: EditorPointerState {
							editor_position,
							mouse_keys: MouseKeys::LEFT,
							..Default::default()
						},
						modifier_keys,
					}
					.into(),
					PointerActionKind::Up => InputPreprocessorMessage::PointerUp {
						editor_mouse_state: EditorPointerState {
							editor_position,
							mouse_keys: MouseKeys::empty(),
							..Default::default()
						},
						modifier_keys,
					}
					.into(),
				};
				let messages = self.editor.handle_message(msg);
				let (_, doc) = self.editor.active_document().ok_or_else(|| wrap_err(IpcError::from_selection(SelectionError::NoDocument)))?;
				let status = format!("{:?}", doc.network_interface.transaction_status());
				Ok((
					IpcDispatchOutcome::Immediate(serde_json::json!({
						"transactionStatus": status,
						"revision": doc.current_hash().to_string(),
					})),
					messages,
				))
			}
			"desktop_zoom_to_fit" => {
				self.ensure_active_document().map_err(wrap_err)?;
				let messages = self.editor.handle_message(NavigationMessage::CanvasTiltSet { angle_radians: 0. });
				let mut all_messages = messages;
				all_messages.extend(self.editor.handle_message(DocumentMessage::ZoomCanvasToFitAll));
				Ok((IpcDispatchOutcome::WaitSnapshot, all_messages))
			}
			"desktop_history_status" => {
				let (doc_id, doc) = self.editor.active_document().ok_or_else(|| wrap_err(IpcError::from_selection(SelectionError::NoDocument)))?;
				let status = format!("{:?}", doc.network_interface.transaction_status());
				let geometry_pending = self.editor.document_snapshot().map(|s| s.geometry_pending).unwrap_or(false);
				let history_len = doc.storage().map(|s| s.session().history_len()).unwrap_or(0);
				Ok((
					IpcDispatchOutcome::Immediate(serde_json::json!({
						"documentId": doc_id.0.to_string(),
						"revision": doc.current_hash().to_string(),
						"geometryPending": geometry_pending,
						"transactionStatus": status,
						"canUndo": doc.can_undo(),
						"canRedo": doc.can_redo(),
						"historyLen": history_len,
					})),
					Vec::new(),
				))
			}
			other => Err(wrap_err(IpcError::new("MethodNotFound", format!("Unknown IPC method: {other}")))),
		}
	}
}

fn activate_tool_message(tool: DragTool) -> ToolMessage {
	match tool {
		DragTool::Select => ToolMessage::ActivateToolSelect,
		DragTool::Path => ToolMessage::ActivateToolPath,
		DragTool::Rectangle => ToolMessage::ActivateToolShapeRectangle,
		DragTool::Ellipse => ToolMessage::ActivateToolShapeEllipse,
		DragTool::Freehand => ToolMessage::ActivateToolFreehand,
	}
}

fn drag_message(document: &DocumentMessageHandler, viewport_logical_offset: DVec2, tool: DragTool, from: DVec2, to: DVec2) -> Message {
	let activate = activate_tool_message(tool);
	let pointer = |position, mouse_keys| EditorPointerState {
		editor_position: document.metadata().document_to_viewport.transform_point2(position) + viewport_logical_offset,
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
