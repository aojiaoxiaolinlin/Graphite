//! MCP IPC adapter methods exposed on [`DesktopWrapper`].
//!
//! Keeps all `graphite_editor::selection` dispatch strictly inside `desktop/wrapper` while
//! preserving zero edits to `editor/` core logic.

use super::DesktopWrapper;
use super::DesktopWrapperMessageDispatcher;
use super::intercept_frontend_message::intercept_frontend_message;
use super::messages::DesktopFrontendMessage;
use glam::DVec2;
use graphite_editor::messages::animation::contract::CurveEditorMessage;
use graphite_editor::messages::animation::panel::{AnimationPanelState, ClipId, DefinitionId, InstanceId};
use graphite_editor::messages::animation::request::AnimationRequest;
use graphite_editor::messages::animation::view::{OnionSkin, SymbolEditPath};
use graphite_editor::messages::input_mapper::utility_types::keyboard::ModifierKeys;
use graphite_editor::messages::input_mapper::utility_types::pointer::{EditorPointerState, MouseKeys};
use graphite_editor::messages::portfolio::document::overlays::animation_overlays::build_animation_overlays;
use graphite_editor::messages::portfolio::document::overlays::utility_types::AnimationOverlayElement;
use graphite_editor::messages::portfolio::utility_types::PanelType;
use graphite_editor::messages::portfolio::workspace::DesktopWorkspace;
use graphite_editor::messages::prelude::*;
use graphite_editor::messages::tool::common_functionality::stroke_options::StrokeOptionsUpdate;
use graphite_editor::messages::tool::tool_messages::freehand_tool::FreehandOptionsUpdate;
use graphite_editor::selection::{
	AddProceduralModifier, BatchDocumentOps, BooleanLayers, CreateShapes, DeleteLayers, DocumentSnapshot, DuplicateLayers, EditLayerParameters, EditLayers, ExportPngOptions, GroupLayers, ImportSvg,
	MoveLayers, ReadLayerParameters, ReadLayers, ReadPaths, SelectionError,
};
pub use graphite_mcp::animation::{ExportJob, SequenceExportJob, SequenceExportOptions, SequenceFormat};
use graphite_mcp::animation::{self, Response};
pub use graphite_mcp::engine::selection_error_code;
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashMap;
use std::path::PathBuf;

#[derive(Debug, Clone)]
pub struct IpcError {
	pub code: String,
	pub message: String,
}

/// Use the same typed validation for direct IPC callers and stdio sessions.
pub fn parse_animation_request(method: &str, params: Value) -> Result<AnimationRequest, IpcError> {
	AnimationRequest::parse(method, params).map_err(IpcError::invalid_params)
}

impl From<graphite_mcp::engine::EngineError> for IpcError {
	fn from(error: graphite_mcp::engine::EngineError) -> Self {
		Self::new(error.code.as_deref().unwrap_or("InternalError"), error.message)
	}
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

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DragTool {
	Select,
	Path,
	Rectangle,
	Ellipse,
	Freehand,
	Fill,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PointerActionKind {
	Move,
	Down,
	Up,
}

pub enum IpcDispatchOutcome {
	ExportG2da(Box<ExportJob>),
	ExportSequence(Box<SequenceExportJob>),
	/// Completed synchronously with JSON result (plus any frontend messages for the desktop UI).
	Immediate(Value),
	/// Wait until the active document changes from `previous` and finishes initial geometry evaluation.
	WaitOpen { previous: Option<DocumentId> },
	/// Wait until `geometryPending` clears and return the fresh `DocumentSnapshot`.
	WaitSnapshot,
	/// Wait until `geometryPending` clears and return the updated serialized write outcome (`WriteOutcome` or `ImportSvgOutcome`).
	WaitOutcome(Value),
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
	pub history_len: usize,
	pub transaction_active: bool,
}

impl DesktopWrapper {
	/// Read lightweight status of the active document (used by the desktop IPC coordinator).
	pub fn active_document_state(&self) -> Option<ActiveDocumentState> {
		let (document_id, doc) = self.editor.active_document()?;
		let geometry_pending = self.editor.document_geometry_pending().unwrap_or(false);
		let history_len = doc.storage().map(|s| s.session().history_len()).unwrap_or(0);
		let transaction_active = format!("{:?}", doc.network_interface.transaction_status()) != "Finished";
		Some(ActiveDocumentState {
			document_id,
			revision: doc.current_hash().to_string(),
			geometry_pending,
			storage_ready: doc.storage().is_some(),
			can_undo: doc.can_undo(),
			can_redo: doc.can_redo(),
			history_len,
			transaction_active,
		})
	}

	/// Read a fresh [`DocumentSnapshot`] directly from the editor.
	pub fn ipc_document_snapshot(&self) -> Result<DocumentSnapshot, IpcError> {
		self.editor.document_snapshot().map_err(IpcError::from_selection)
	}

	/// Complete a write from the state just polled on this thread. Keep the snapshot's
	/// selection-network check without building the layer tree just to read three fields.
	pub fn ipc_write_result(&self, state: &ActiveDocumentState, mut outcome: Value) -> Result<Value, IpcError> {
		let pending = self.editor.document_geometry_pending().map_err(IpcError::from_selection)?;
		if let Some(obj) = outcome.as_object_mut() {
			obj.insert("documentId".into(), Value::String(state.document_id.0.to_string()));
			obj.insert("revision".into(), Value::String(state.revision.clone()));
			obj.insert("geometryPending".into(), Value::Bool(pending));
		}
		Ok(outcome)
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
			method if animation::is_tool(method) => {
				let request = parse_animation_request(method, params).map_err(wrap_err)?;
				match animation::dispatch(&mut self.editor, request).map_err(|error| wrap_err(error.into()))? {
					Response::Read(value) => Ok((IpcDispatchOutcome::Immediate(value), Vec::new())),
					Response::Write(messages, outcome) => Ok((wait_outcome(outcome).map_err(wrap_err)?, messages)),
					Response::Export(job) => Ok((IpcDispatchOutcome::ExportG2da(job), Vec::new())),
				}
			}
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
				let open = graphite_mcp::engine::open_document_message(&args.path).map_err(|error| wrap_err(error.into()))?;
				let previous = self.editor.active_document().map(|(id, _)| id);
				let messages = self.editor.handle_message(open);
				for message in &messages {
					if let FrontendMessage::DisplayDialog { title, .. } = message {
						return Err((IpcError::new("InvalidDocument", title.to_string()), messages));
					}
				}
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
				Ok((wait_outcome(outcome).map_err(wrap_err)?, messages))
			}
			"edit_layer_parameters" => {
				let req: EditLayerParameters = serde_json::from_value(params).map_err(|e| wrap_err(IpcError::invalid_params(format!("Invalid arguments for edit_layer_parameters: {e}"))))?;
				self.ensure_active_document().map_err(wrap_err)?;
				let (messages, outcome) = self.editor.edit_layer_parameters(&req).map_err(|e| wrap_err(IpcError::from_selection(e)))?;
				Ok((wait_outcome(outcome).map_err(wrap_err)?, messages))
			}
			"add_procedural_modifier" => {
				let req: AddProceduralModifier =
					serde_json::from_value(params).map_err(|e| wrap_err(IpcError::invalid_params(format!("Invalid arguments for add_procedural_modifier: {e}"))))?;
				self.ensure_active_document().map_err(wrap_err)?;
				let (messages, outcome) = self.editor.add_procedural_modifier(&req).map_err(|e| wrap_err(IpcError::from_selection(e)))?;
				Ok((wait_outcome(outcome).map_err(wrap_err)?, messages))
			}
			"group_layers" => {
				let req: GroupLayers = serde_json::from_value(params).map_err(|e| wrap_err(IpcError::invalid_params(format!("Invalid arguments for group_layers: {e}"))))?;
				self.ensure_active_document().map_err(wrap_err)?;
				let (messages, outcome) = self.editor.group_layers(&req).map_err(|e| wrap_err(IpcError::from_selection(e)))?;
				Ok((wait_outcome(outcome).map_err(wrap_err)?, messages))
			}
			"boolean_layers" => {
				let req: BooleanLayers = serde_json::from_value(params).map_err(|e| wrap_err(IpcError::invalid_params(format!("Invalid arguments for boolean_layers: {e}"))))?;
				self.ensure_active_document().map_err(wrap_err)?;
				let (messages, outcome) = self.editor.boolean_layers(&req).map_err(|e| wrap_err(IpcError::from_selection(e)))?;
				Ok((wait_outcome(outcome).map_err(wrap_err)?, messages))
			}
			"delete_layers" => {
				let req: DeleteLayers = serde_json::from_value(params).map_err(|e| wrap_err(IpcError::invalid_params(format!("Invalid arguments for delete_layers: {e}"))))?;
				self.ensure_active_document().map_err(wrap_err)?;
				let (messages, outcome) = self.editor.delete_layers(&req).map_err(|e| wrap_err(IpcError::from_selection(e)))?;
				Ok((wait_outcome(outcome).map_err(wrap_err)?, messages))
			}
			"duplicate_layers" => {
				let req: DuplicateLayers = serde_json::from_value(params).map_err(|e| wrap_err(IpcError::invalid_params(format!("Invalid arguments for duplicate_layers: {e}"))))?;
				self.ensure_active_document().map_err(wrap_err)?;
				let (messages, outcome) = self.editor.duplicate_layers(&req).map_err(|e| wrap_err(IpcError::from_selection(e)))?;
				Ok((wait_outcome(outcome).map_err(wrap_err)?, messages))
			}
			"move_layers" => {
				let req: MoveLayers = serde_json::from_value(params).map_err(|e| wrap_err(IpcError::invalid_params(format!("Invalid arguments for move_layers: {e}"))))?;
				self.ensure_active_document().map_err(wrap_err)?;
				let (messages, outcome) = self.editor.move_layers(&req).map_err(|e| wrap_err(IpcError::from_selection(e)))?;
				Ok((wait_outcome(outcome).map_err(wrap_err)?, messages))
			}
			"import_svg" => {
				let req: ImportSvg = serde_json::from_value(params).map_err(|e| wrap_err(IpcError::invalid_params(format!("Invalid arguments for import_svg: {e}"))))?;
				self.ensure_active_document().map_err(wrap_err)?;
				match self.editor.import_svg(&req) {
					Ok((messages, outcome)) => Ok((wait_outcome(outcome).map_err(wrap_err)?, messages)),
					Err(err) => {
						// Wake the node runtime so any rolled-back graph state renders cleanly.
						let wake = self.editor.handle_message(Message::Wake);
						Err((IpcError::from_selection(err), wake))
					}
				}
			}
			"apply_document_batch" => {
				let req: BatchDocumentOps = serde_json::from_value(params).map_err(|e| wrap_err(IpcError::invalid_params(format!("Invalid arguments for apply_document_batch: {e}"))))?;
				self.ensure_active_document().map_err(wrap_err)?;
				match self.editor.apply_document_batch(&req) {
					Ok((messages, outcome)) => Ok((wait_outcome(outcome).map_err(wrap_err)?, messages)),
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
				// Restoring attributes can bypass the tab-list update which normally refreshes the view.
				let mut messages = self.editor.handle_message(DocumentMessage::Undo);
				messages.extend(self.editor.handle_message(AnimationMessage::RefreshView));
				Ok((IpcDispatchOutcome::WaitSnapshot, messages))
			}
			"redo" => {
				self.ensure_active_document().map_err(wrap_err)?;
				if !self.editor.active_document().is_some_and(|(_, doc)| doc.can_redo()) {
					return Err(wrap_err(IpcError::new("NothingToRedo", "Nothing to redo")));
				}
				let mut messages = self.editor.handle_message(DocumentMessage::Redo);
				messages.extend(self.editor.handle_message(AnimationMessage::RefreshView));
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
					#[serde(default)]
					pressure: Option<f64>,
					#[serde(default)]
					shift: bool,
				}
				let args: Args = serde_json::from_value(params).map_err(|e| wrap_err(IpcError::invalid_params(format!("Invalid arguments for desktop_pointer_step: {e}"))))?;
				let (_, document) = self.editor.active_document().ok_or_else(|| wrap_err(IpcError::from_selection(SelectionError::NoDocument)))?;
				let editor_position = document.metadata().document_to_viewport.transform_point2(args.position) + viewport_logical_offset;
				let mouse_keys = if args.left_pressed { MouseKeys::LEFT } else { MouseKeys::empty() };
				let editor_mouse_state = EditorPointerState {
					editor_position,
					mouse_keys,
					pressure: args.pressure,
					..Default::default()
				};
				let modifier_keys = if args.shift { ModifierKeys::SHIFT } else { ModifierKeys::empty() };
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
							pressure: args.pressure,
							..Default::default()
						},
						modifier_keys,
					}
					.into(),
					PointerActionKind::Up => InputPreprocessorMessage::PointerUp {
						editor_mouse_state: EditorPointerState {
							editor_position,
							mouse_keys: MouseKeys::empty(),
							pressure: args.pressure,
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
			"desktop_set_working_color" => {
				#[derive(Deserialize)]
				#[serde(rename_all = "camelCase", deny_unknown_fields)]
				struct Args {
					color: String,
				}
				let args: Args = serde_json::from_value(params).map_err(|e| wrap_err(IpcError::invalid_params(format!("Invalid arguments for desktop_set_working_color: {e}"))))?;
				let messages = self.editor.select_working_color_hex(&args.color).map_err(|e| wrap_err(IpcError::from_selection(e)))?;
				Ok((IpcDispatchOutcome::Immediate(serde_json::json!({ "ok": true })), messages))
			}
			"desktop_freehand_options" => {
				#[derive(Default, Deserialize)]
				#[serde(rename_all = "camelCase", deny_unknown_fields)]
				struct Args {
					smooth: Option<bool>,
					pressure_width: Option<bool>,
					split_intersections: Option<bool>,
					line_weight: Option<f64>,
				}
				let args: Args = serde_json::from_value(params).map_err(|e| wrap_err(IpcError::invalid_params(format!("Invalid arguments for desktop_freehand_options: {e}"))))?;
				let mut messages = Vec::new();
				if let Some(smooth) = args.smooth {
					messages.extend(self.editor.handle_message(ToolMessage::Freehand(FreehandToolMessage::UpdateOptions {
						options: FreehandOptionsUpdate::Smooth(smooth),
					})));
				}
				if let Some(pressure_width) = args.pressure_width {
					messages.extend(self.editor.handle_message(ToolMessage::Freehand(FreehandToolMessage::UpdateOptions {
						options: FreehandOptionsUpdate::PressureWidth(pressure_width),
					})));
				}
				if let Some(split_intersections) = args.split_intersections {
					messages.extend(self.editor.handle_message(ToolMessage::Freehand(FreehandToolMessage::UpdateOptions {
						options: FreehandOptionsUpdate::SplitIntersections(split_intersections),
					})));
				}
				if let Some(weight) = args.line_weight {
					messages.extend(self.editor.handle_message(ToolMessage::Freehand(FreehandToolMessage::UpdateOptions {
						options: FreehandOptionsUpdate::StrokeOption(StrokeOptionsUpdate::LineWeight(weight)),
					})));
				}
				Ok((IpcDispatchOutcome::Immediate(serde_json::json!({ "ok": true })), messages))
			}
			"desktop_set_timeline" => {
				#[derive(Default, Deserialize)]
				#[serde(rename_all = "camelCase", deny_unknown_fields)]
				struct Args {
					tick: Option<u64>,
					frame: Option<u64>,
					scrubbing: Option<bool>,
					onion_skin: Option<OnionSkin>,
					clip_id: Option<u64>,
				}
				let args: Args = serde_json::from_value(params).map_err(|e| wrap_err(IpcError::invalid_params(format!("Invalid arguments for desktop_set_timeline: {e}"))))?;
				let (doc_id, _) = self.editor.active_document().ok_or_else(|| wrap_err(IpcError::from_selection(SelectionError::NoDocument)))?;
				let mut messages = Vec::new();
				if let Some(scrubbing) = args.scrubbing {
					messages.extend(self.editor.handle_message(AnimationMessage::SetScrubbing { scrubbing }));
				}
				if args.onion_skin.is_some() || args.clip_id.is_some() {
					let mut options = self.editor.animation_handler().view_options(doc_id);
					if let Some(onion_skin) = args.onion_skin {
						options.onion_skin = onion_skin;
					}
					if let Some(clip_id) = args.clip_id {
						options.clip_id = Some(ClipId(clip_id));
					}
					messages.extend(self.editor.handle_message(AnimationMessage::SetView { document_id: doc_id, options }));
				}
				if let Some(tick) = args.tick {
					messages.extend(self.editor.handle_message(AnimationMessage::SetTick { tick }));
				}
				if let Some(frame) = args.frame {
					messages.extend(self.editor.handle_message(AnimationMessage::SetFrame { frame }));
				}
				let (doc_id, doc) = self.editor.active_document().ok_or_else(|| wrap_err(IpcError::from_selection(SelectionError::NoDocument)))?;
				let anim_handler = self.editor.animation_handler();
				let pos = anim_handler.playback_position(Some(doc_id), doc.animation.timebase);
				let options = anim_handler.view_options(doc_id);
				let overlays = build_animation_overlays(doc, pos.tick, &options);
				let mut onion_contours = Vec::new();
				let mut sockets = Vec::new();
				let mut joints = Vec::new();
				let mut ik_targets = Vec::new();
				let mut active_slots = Vec::new();
				for overlay in &overlays {
					let path_ids: Vec<u64> = overlay.instance_path.iter().map(|id| id.0).collect();
					for elem in &overlay.elements {
						match elem {
							AnimationOverlayElement::OnionContour { frame_offset, opacity, path } => {
								onion_contours.push(serde_json::json!({
									"instancePath": path_ids,
									"frameOffset": frame_offset,
									"opacity": opacity,
									"pathSvg": path.to_svg(),
								}));
							}
							AnimationOverlayElement::Socket { id, position } => {
								sockets.push(serde_json::json!({
									"instancePath": path_ids,
									"id": id,
									"position": [position.x, position.y],
								}));
							}
							AnimationOverlayElement::Joint { id, position } => {
								joints.push(serde_json::json!({
									"instancePath": path_ids,
									"id": id,
									"position": [position.x, position.y],
								}));
							}
							AnimationOverlayElement::IkTarget {
								tip_joint_id,
								position,
								effector_position,
							} => {
								ik_targets.push(serde_json::json!({
									"instancePath": path_ids,
									"tipJointId": tip_joint_id,
									"position": [position.x, position.y],
									"effectorPosition": [effector_position.x, effector_position.y],
								}));
							}
							AnimationOverlayElement::ActiveSlot { id, corners } => {
								active_slots.push(serde_json::json!({
									"instancePath": path_ids,
									"id": id,
									"corners": corners.map(|c| [c.x, c.y]),
								}));
							}
						}
					}
				}
				let summary = serde_json::json!({
					"documentId": doc_id.0.to_string(),
					"revision": doc.current_hash().to_string(),
					"tick": pos.tick,
					"frame": pos.frame(doc.animation.timebase),
					"isScrubbing": anim_handler.is_scrubbing(Some(doc_id)),
					"onionSkin": options.onion_skin,
					"onionContours": onion_contours,
					"sockets": sockets,
					"joints": joints,
					"ikTargets": ik_targets,
					"activeSlots": active_slots,
				});
				Ok((IpcDispatchOutcome::Immediate(summary), messages))
			}
			"desktop_bind_definition_source" => {
				#[derive(Deserialize)]
				#[serde(rename_all = "camelCase", deny_unknown_fields)]
				struct Args {
					definition_id: u64,
					layer_id: u64,
				}
				let args: Args =
					serde_json::from_value(params).map_err(|e| wrap_err(IpcError::invalid_params(format!("Invalid arguments for desktop_bind_definition_source: {e}"))))?;
				let (_, doc) = self.editor.active_document().ok_or_else(|| wrap_err(IpcError::from_selection(SelectionError::NoDocument)))?;
				let mut next = doc.animation.clone();
				let Some(def) = next.definitions.get_mut(&DefinitionId(args.definition_id)) else {
					return Err(wrap_err(IpcError::invalid_params(format!("Unknown definitionId {}", args.definition_id))));
				};
				def.layer_id = Some(args.layer_id);
				let delta = next.attribute_delta().map_err(|e| wrap_err(IpcError::new("AnimationError", e.to_string())))?;
				let messages = self.editor.handle_message(DocumentMessage::CommitDocumentAttributes {
					deltas: vec![delta],
					action: "Bind Definition Source".into(),
				});
				let (doc_id, doc) = self.editor.active_document().ok_or_else(|| wrap_err(IpcError::from_selection(SelectionError::NoDocument)))?;
				Ok((
					IpcDispatchOutcome::Immediate(serde_json::json!({
						"documentId": doc_id.0.to_string(),
						"revision": doc.current_hash().to_string(),
					})),
					messages,
				))
			}
			"desktop_inspect_topology" => {
				#[derive(Deserialize)]
				#[serde(rename_all = "camelCase", deny_unknown_fields)]
				struct Args {
					layer_id: String,
				}
				let args: Args = serde_json::from_value(params).map_err(|e| wrap_err(IpcError::invalid_params(format!("Invalid arguments for desktop_inspect_topology: {e}"))))?;
				let info = self.editor.inspect_layer_topology(&args.layer_id).map_err(|e| wrap_err(IpcError::from_selection(e)))?;
				Ok((IpcDispatchOutcome::Immediate(info), Vec::new()))
			}
			"desktop_reopen_file" => {
				#[derive(Deserialize)]
				#[serde(rename_all = "camelCase", deny_unknown_fields)]
				struct Args {
					path: PathBuf,
				}
				let args: Args = serde_json::from_value(params).map_err(|e| wrap_err(IpcError::invalid_params(format!("Invalid arguments for desktop_reopen_file: {e}"))))?;
				let content = std::fs::read(&args.path).map_err(|e| wrap_err(IpcError::new("IoError", format!("Failed to read {}: {e}", args.path.display()))))?;
				let document_name = args.path.file_stem().map(|n| n.to_string_lossy().into_owned());
				let previous = self.editor.active_document().map(|(id, _)| id);
				let mut messages = Vec::new();
				if let Some(prev_id) = previous {
					messages.extend(self.editor.handle_message(PortfolioMessage::CloseDocument { document_id: prev_id }));
				}
				let open_msg = if content.trim_ascii_start().starts_with(b"{") {
					let document_serialized_content = String::from_utf8(content).map_err(|e| wrap_err(IpcError::new("InvalidDocument", e.to_string())))?;
					PortfolioMessage::OpenLegacyDocumentFile {
						document_name,
						document_path: None,
						document_serialized_content,
					}
				} else {
					PortfolioMessage::OpenDocumentFile {
						document_name,
						document_path: None,
						content,
						fresh_identity: false,
					}
				};
				messages.extend(self.editor.handle_message(open_msg));
				for message in &messages {
					if let FrontendMessage::DisplayDialog { title, .. } = message {
						return Err((IpcError::new("InvalidDocument", title.to_string()), messages));
					}
				}
				Ok((IpcDispatchOutcome::WaitOpen { previous }, messages))
			}
			"desktop_zoom_to_fit" => {
				self.ensure_active_document().map_err(wrap_err)?;
				let messages = self.editor.handle_message(NavigationMessage::CanvasTiltSet { angle_radians: 0. });
				let mut all_messages = messages;
				all_messages.extend(self.editor.handle_message(DocumentMessage::ZoomCanvasToFitAll));
				Ok((IpcDispatchOutcome::WaitSnapshot, all_messages))
			}
			"desktop_workspace_state" => {
				let mut messages = self.editor.handle_message(WorkspaceMessage::UpdatePanelsLayout);
				let layout = messages
					.iter()
					.rev()
					.find_map(|msg| match msg {
						FrontendMessage::UpdateWorkspacePanelLayout { panel_layout } => Some(panel_layout.clone()),
						_ => None,
					});
				messages.clear();
				let Some(layout) = layout else {
					return Err(wrap_err(IpcError::new("InternalError", "Workspace panel layout unavailable")));
				};
				let all_panels = [
					PanelType::Document,
					PanelType::Layers,
					PanelType::Inspector,
					PanelType::Data,
					PanelType::Collaboration,
					PanelType::History,
					PanelType::Timeline,
					PanelType::Symbols,
				];
				let visible_panels: Vec<PanelType> = all_panels
					.iter()
					.copied()
					.filter(|&panel| !layout.focus_document && layout.is_panel_visible(panel))
					.collect();
				let present_panels: Vec<PanelType> = all_panels.iter().copied().filter(|&panel| layout.is_panel_present(panel)).collect();
				let policy = self.editor.desktop_interaction_policy();
				let active_tool = format!("{:?}", self.editor.active_tool_type());
				let mut state = serde_json::json!({
					"preset": layout.desktop_workspace(),
					"focusDocument": layout.focus_document,
					"visiblePanels": visible_panels,
					"presentPanels": present_panels,
					"activeTool": active_tool,
					"allowsNativeRigOverlay": policy.map_or(true, |p| p.allows_native_rig_overlay()),
					"allowsContentEditing": policy.map_or(true, |p| p.allows_content_editing()),
				});
				if let Some((doc_id, doc)) = self.editor.active_document() {
					let anim_handler = self.editor.animation_handler();
					let pos = anim_handler.playback_position(Some(doc_id), doc.animation.timebase);
					let options = anim_handler.view_options(doc_id);
					let rev = doc.current_hash().to_string();
					let panel_state = AnimationPanelState::new(doc_id, rev.clone(), &doc.animation, anim_handler.is_playing(Some(doc_id)), options.clip_id, options.editing.clone());
					let selected_layer_ids: Vec<String> = self
						.editor
						.document_snapshot()
						.map(|snap| snap.selected_layer_ids)
						.unwrap_or_default();
					let ptz = &doc.document_ptz;
					if let Some(obj) = state.as_object_mut() {
						obj.insert("documentId".into(), serde_json::json!(doc_id.0.to_string()));
						obj.insert("revision".into(), serde_json::json!(rev));
						obj.insert("selectedLayerIds".into(), serde_json::json!(selected_layer_ids));
						obj.insert(
							"ptz".into(),
							serde_json::json!({
								"pan": [ptz.pan.x, ptz.pan.y],
								"zoom": ptz.zoom(),
								"tilt": ptz.tilt(),
							}),
						);
						obj.insert("tick".into(), serde_json::json!(pos.tick));
						obj.insert("frame".into(), serde_json::json!(pos.frame(doc.animation.timebase)));
						obj.insert("editing".into(), serde_json::json!(options.editing));
						obj.insert("panelState".into(), serde_json::json!(panel_state));
						obj.insert("rigDragActive".into(), serde_json::json!(anim_handler.is_rig_dragging(Some(doc_id))));
					}
				}
				Ok((IpcDispatchOutcome::Immediate(state), Vec::new()))
			}
			"desktop_switch_workspace" => {
				#[derive(Default, Deserialize)]
				#[serde(rename_all = "camelCase", deny_unknown_fields)]
				struct Args {
					preset: Option<DesktopWorkspace>,
					#[serde(default)]
					reset: bool,
				}
				let args: Args =
					serde_json::from_value(params).map_err(|e| wrap_err(IpcError::invalid_params(format!("Invalid arguments for desktop_switch_workspace: {e}"))))?;
				let mut messages = Vec::new();
				if let Some(preset) = args.preset {
					messages.extend(self.editor.handle_message(WorkspaceMessage::SwitchDesktopWorkspace { preset }));
				}
				if args.reset {
					messages.extend(self.editor.handle_message(WorkspaceMessage::ResetWorkspaceLayout));
				}
				let layout = messages
					.iter()
					.rev()
					.find_map(|msg| match msg {
						FrontendMessage::UpdateWorkspacePanelLayout { panel_layout } => Some(panel_layout.clone()),
						_ => None,
					})
					.or_else(|| {
						self.editor
							.handle_message(WorkspaceMessage::UpdatePanelsLayout)
							.into_iter()
							.rev()
							.find_map(|msg| match msg {
								FrontendMessage::UpdateWorkspacePanelLayout { panel_layout } => Some(panel_layout),
								_ => None,
							})
					});
				let Some(layout) = layout else {
					return Err(wrap_err(IpcError::new("InternalError", "Workspace panel layout unavailable")));
				};
				Ok((
					IpcDispatchOutcome::Immediate(serde_json::json!({
						"preset": layout.desktop_workspace(),
						"timelineVisible": layout.is_panel_visible(PanelType::Timeline),
						"symbolsVisible": layout.is_panel_visible(PanelType::Symbols),
						"inspectorVisible": layout.is_panel_visible(PanelType::Inspector),
						"layersVisible": layout.is_panel_visible(PanelType::Layers),
					})),
					messages,
				))
			}
			"desktop_symbol_scope" => {
				#[derive(Deserialize)]
				#[serde(rename_all = "camelCase", deny_unknown_fields)]
				struct EnterArgs {
					definition_id: u64,
					#[serde(default)]
					instance_path: Vec<u64>,
				}
				#[derive(Default, Deserialize)]
				#[serde(rename_all = "camelCase", deny_unknown_fields)]
				struct Args {
					enter: Option<EnterArgs>,
					#[serde(default)]
					exit: bool,
				}
				let args: Args = serde_json::from_value(params).map_err(|e| wrap_err(IpcError::invalid_params(format!("Invalid arguments for desktop_symbol_scope: {e}"))))?;
				let (doc_id, _) = self.editor.active_document().ok_or_else(|| wrap_err(IpcError::from_selection(SelectionError::NoDocument)))?;
				let mut messages = Vec::new();
				if let Some(enter) = args.enter {
					let path = SymbolEditPath {
						definition_id: DefinitionId(enter.definition_id),
						instance_path: enter.instance_path.into_iter().map(InstanceId).collect(),
					};
					messages.extend(self.editor.handle_message(AnimationMessage::EnterSymbolEdit { document_id: doc_id, path }));
				} else if args.exit {
					messages.extend(self.editor.handle_message(AnimationMessage::ExitSymbolEdit { document_id: doc_id }));
				}
				let (doc_id, doc) = self.editor.active_document().ok_or_else(|| wrap_err(IpcError::from_selection(SelectionError::NoDocument)))?;
				let anim_handler = self.editor.animation_handler();
				let options = anim_handler.view_options(doc_id);
				let panel_state = AnimationPanelState::new(
					doc_id,
					doc.current_hash().to_string(),
					&doc.animation,
					anim_handler.is_playing(Some(doc_id)),
					options.clip_id,
					options.editing.clone(),
				);
				Ok((
					IpcDispatchOutcome::Immediate(serde_json::json!({
						"editing": options.editing,
						"panelState": panel_state,
					})),
					messages,
				))
			}
			"desktop_curve_edit" => {
				#[derive(Deserialize)]
				#[serde(rename_all = "camelCase", deny_unknown_fields)]
				struct Args {
					message: CurveEditorMessage,
				}
				let args: Args = serde_json::from_value(params).map_err(|e| wrap_err(IpcError::invalid_params(format!("Invalid arguments for desktop_curve_edit: {e}"))))?;
				self.ensure_active_document().map_err(wrap_err)?;
				let messages = self.editor.handle_message(AnimationMessage::CurveEdit { message: args.message });
				for message in &messages {
					if let FrontendMessage::DisplayDialog { title, .. } = message {
						return Err((IpcError::new("CurveEditFailed", title.to_string()), messages));
					}
				}
				let (doc_id, doc) = self.editor.active_document().ok_or_else(|| wrap_err(IpcError::from_selection(SelectionError::NoDocument)))?;
				let history_len = doc.storage().map(|s| s.session().history_len()).unwrap_or(0);
				Ok((
					IpcDispatchOutcome::Immediate(serde_json::json!({
						"documentId": doc_id.0.to_string(),
						"revision": doc.current_hash().to_string(),
						"historyLen": history_len,
					})),
					messages,
				))
			}
			method if method == "desktop_export_sequence" || animation::is_sequence_tool(method) => {
				let outcome = match self.sequences.dispatch(&self.editor, method, params).map_err(|e| wrap_err(e.into()))? {
					animation::SequenceAction::Reply(value) => IpcDispatchOutcome::Immediate(value),
					animation::SequenceAction::Run(job) => IpcDispatchOutcome::ExportSequence(job),
				};
				Ok((outcome, Vec::new()))
			}
			"desktop_history_status" => {
				let (doc_id, doc) = self.editor.active_document().ok_or_else(|| wrap_err(IpcError::from_selection(SelectionError::NoDocument)))?;
				let status = format!("{:?}", doc.network_interface.transaction_status());
				let geometry_pending = self.editor.document_geometry_pending().unwrap_or(false);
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

fn wait_outcome(outcome: impl serde::Serialize) -> Result<IpcDispatchOutcome, IpcError> {
	let value = serde_json::to_value(outcome).map_err(|e| IpcError::new("InternalError", e.to_string()))?;
	Ok(IpcDispatchOutcome::WaitOutcome(value))
}

fn activate_tool_message(tool: DragTool) -> ToolMessage {
	match tool {
		DragTool::Select => ToolMessage::ActivateToolSelect,
		DragTool::Path => ToolMessage::ActivateToolPath,
		DragTool::Rectangle => ToolMessage::ActivateToolShapeRectangle,
		DragTool::Ellipse => ToolMessage::ActivateToolShapeEllipse,
		DragTool::Freehand => ToolMessage::ActivateToolFreehand,
		DragTool::Fill => ToolMessage::ActivateToolFill,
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

#[cfg(test)]
mod tests {
	use super::*;
	use graph_craft::application_io::PlatformApplicationIo;
	use graph_craft::application_io::resource::HashMapResourceStorage;
	use graphite_editor::application::{Environment, Host, Platform};
	use graphite_editor::builder::{Builder, EditorBuilder, RuntimeBuilder};
	use graphite_editor::document_store::MemoryStore;
	use graphite_editor::task::{Spawn, Task};
	use serde_json::json;
	use std::sync::Arc;

	struct InlineSpawner;
	impl Spawn for InlineSpawner {
		fn spawn(&self, mut task: Task) {
			let waker = std::task::Waker::noop();
			let mut cx = std::task::Context::from_waker(waker);
			let _ = task.as_mut().poll(&mut cx);
		}
	}

	fn test_wrapper() -> (DesktopWrapper, graphite_editor::node_graph_executor::NodeRuntime) {
		let (mut editor, runtime) = Builder::new()
			.with_editor(
				EditorBuilder::new()
					.with_wake(|| {})
					.with_environment(Environment {
						platform: Platform::Desktop,
						host: Host::Windows,
						url: "https://editor.graphite.art/",
					})
					.with_resource_storage(Arc::new(HashMapResourceStorage::new()))
					.with_document_store(Arc::new(MemoryStore::default())),
			)
			.with_runtime(RuntimeBuilder::new().with_wake(|| {}).with_application_io(PlatformApplicationIo::default()))
			.with_spawner(InlineSpawner)
			.with_random_seed(42)
			.build();
		editor.handle_message(PortfolioMessage::NewDocumentWithName { name: "svg-ipc-test".into() });
		editor.handle_message(Message::Wake);
		(
			DesktopWrapper {
				editor,
				sequences: Default::default(),
			},
			runtime,
		)
	}

	const SAMPLE_KNIGHT_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 120 120">
		<g id="骑士短剑">
			<path id="剑身" d="M 40 10 L 60 10 L 50 90 Z" fill="#9fb6cf"/>
			<path id="流光线条" d="M 45 20 L 55 70" stroke="#ffe066" fill="none"/>
		</g>
	</svg>"##;

	#[test]
	fn import_svg_ipc_dispatch_supports_success_stale_idempotency_and_single_undo() {
		let (mut wrapper, _runtime) = test_wrapper();
		let initial_state = wrapper.active_document_state().expect("active document");
		let initial_snapshot = wrapper.ipc_document_snapshot().expect("initial snapshot");
		assert!(initial_snapshot.layers.is_empty());

		// 1. StaleDocument when revision mismatches.
		let stale_res = wrapper.dispatch_ipc(
			"import_svg",
			json!({
				"documentId": initial_state.document_id.0.to_string(),
				"revision": "rev-mismatch",
				"svg": SAMPLE_KNIGHT_SVG,
				"name": "小骑士配剑",
			}),
			DVec2::ZERO,
		);
		let stale_err = match stale_res.outcome {
			Err(err) => err,
			Ok(_) => panic!("expected StaleDocument error"),
		};
		assert_eq!(stale_err.code, "StaleDocument");
		assert!(wrapper.ipc_document_snapshot().unwrap().layers.is_empty());

		// 2. Successful import_svg goes through WaitOutcome with semantic tree & diagnostics.
		let req = json!({
			"documentId": initial_state.document_id.0.to_string(),
			"revision": initial_state.revision,
			"requestId": "svg-ipc-req-1",
			"svg": SAMPLE_KNIGHT_SVG,
			"name": "小骑士配剑",
			"targetBounds": [[0.0, 0.0], [120.0, 120.0]],
		});
		let imported = wrapper.dispatch_ipc("import_svg", req.clone(), DVec2::ZERO);
		let outcome = match imported.outcome {
			Ok(IpcDispatchOutcome::WaitOutcome(val)) => val,
			Ok(_) => panic!("expected WaitOutcome for import_svg"),
			Err(err) => panic!("import_svg failed: {} ({})", err.code, err.message),
		};
		assert_eq!(outcome["replayed"], false);
		assert_eq!(outcome["layerTree"]["name"], "小骑士配剑");
		assert_eq!(outcome["diagnostics"]["pathCount"], 2);
		assert_eq!(outcome["diagnostics"]["openPaths"].as_array().unwrap().len(), 1);
		assert_eq!(outcome["diagnostics"]["skinningFriendly"], false);
		let created_count = outcome["createdLayerIds"].as_array().unwrap().len();
		assert!(created_count >= 3, "expected root + group/paths, got {created_count}");

		let after_state = wrapper.active_document_state().expect("after import");
		assert_ne!(after_state.revision, initial_state.revision);
		let finalized = wrapper.ipc_write_result(&after_state, outcome.clone()).expect("finalize outcome");
		assert_eq!(finalized["revision"], after_state.revision);

		// 3. Idempotent replay with the same requestId returns replayed=true and does not duplicate layers.
		let replayed = wrapper.dispatch_ipc("import_svg", req, DVec2::ZERO);
		let replayed_outcome = match replayed.outcome {
			Ok(IpcDispatchOutcome::WaitOutcome(val)) => val,
			Ok(_) => panic!("expected WaitOutcome for replayed import_svg"),
			Err(err) => panic!("replayed import_svg failed: {} ({})", err.code, err.message),
		};
		assert_eq!(replayed_outcome["replayed"], true);
		assert_eq!(replayed_outcome["rootLayerId"], outcome["rootLayerId"]);
		assert_eq!(wrapper.active_document_state().unwrap().revision, after_state.revision);

		// 4. Single-step undo removes the entire imported SVG layer tree and restores initial revision.
		let undo_res = wrapper.dispatch_ipc("undo", json!({}), DVec2::ZERO);
		match undo_res.outcome {
			Ok(IpcDispatchOutcome::WaitSnapshot) => {}
			Ok(_) => panic!("expected WaitSnapshot for undo"),
			Err(err) => panic!("undo failed: {} ({})", err.code, err.message),
		}
		let undone_state = wrapper.active_document_state().expect("undone state");
		assert_eq!(undone_state.revision, initial_state.revision);
		assert!(wrapper.ipc_document_snapshot().unwrap().layers.is_empty());
	}
}
