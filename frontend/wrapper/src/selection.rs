//! Synchronous selection and document-level object commands for clients of the running web editor.

use crate::{EDITOR, EDITOR_HAS_CRASHED, EDITOR_WRAPPER};
use editor::application::Editor;
use editor::messages::prelude::FrontendMessage;
use editor::selection::{
	AddProceduralModifier, BatchDocumentOps, BooleanLayers, CreateShapes, DeleteLayers, DuplicateLayers, EditLayerParameters, EditLayers, GroupLayers, GroupSelection, LayerEdits, MoveLayers,
	ReadLayerParameters, ReadLayers, ReadPaths, ReadSelectionPaths, SelectionEdit, SelectionError, SetSelectionFill, WriteOutcome,
};
use serde::Serialize;
use std::sync::atomic::Ordering;
use wasm_bindgen::prelude::*;

// A synchronous caller needs a result for this document. Queuing behind another edit could
// silently target a different selection, so report contention and let the caller read again.
fn with_editor<T>(operation: impl FnOnce(&mut Editor) -> Result<T, SelectionError>) -> Result<T, JsError> {
	if EDITOR_HAS_CRASHED.load(Ordering::SeqCst) {
		return Err(JsError::new("Editor has crashed"));
	}
	EDITOR.with(|slot| {
		let mut guard = slot.try_lock().map_err(|_| JsError::new("Editor is busy"))?;
		let editor = guard.as_mut().ok_or_else(|| JsError::new("Editor is not ready"))?;
		Ok(operation(editor)?)
	})
}

fn to_js<T: Serialize>(value: &T) -> Result<JsValue, JsError> {
	Ok(value.serialize(&serde_wasm_bindgen::Serializer::json_compatible())?)
}

#[wasm_bindgen(js_name = readSelection)]
pub fn read_selection() -> Result<JsValue, JsError> {
	let snapshot = with_editor(|editor| editor.selection_snapshot())?;
	to_js(&snapshot)
}

/// Read the full document layer tree without modifying the artist's selection.
#[wasm_bindgen(js_name = readDocument)]
pub fn read_document() -> Result<JsValue, JsError> {
	let snapshot = with_editor(|editor| editor.document_snapshot())?;
	to_js(&snapshot)
}

/// Read all document layers or a specific subset by ID, without modifying the artist's selection.
#[wasm_bindgen(js_name = readLayers)]
pub fn read_layers(request: JsValue) -> Result<JsValue, JsError> {
	let request: ReadLayers = if request.is_undefined() || request.is_null() {
		ReadLayers::default()
	} else {
		let Request::Valid(req): Request<ReadLayers> = serde_wasm_bindgen::from_value(request)?;
		req
	};
	let snapshot = with_editor(|editor| editor.read_layers(&request))?;
	to_js(&snapshot)
}

/// Return path anchors and segment controls in document coordinates for arbitrary layers by ID.
#[wasm_bindgen(js_name = readPaths)]
pub fn read_paths(request: JsValue) -> Result<JsValue, JsError> {
	let Request::Valid(request): Request<ReadPaths> = serde_wasm_bindgen::from_value(request)?;
	let paths = with_editor(|editor| editor.read_paths(&request))?;
	to_js(&paths)
}

/// Read structured procedural and parametric node parameters for arbitrary layers by ID.
#[wasm_bindgen(js_name = readLayerParameters)]
pub fn read_layer_parameters(request: JsValue) -> Result<JsValue, JsError> {
	let Request::Valid(request): Request<ReadLayerParameters> = serde_wasm_bindgen::from_value(request)?;
	let params = with_editor(|editor| editor.read_layer_parameters(&request))?;
	to_js(&params)
}

#[wasm_bindgen(js_name = setSelectionFill)]
pub fn set_selection_fill(request: JsValue) -> Result<JsValue, JsError> {
	let request: SetSelectionFill = serde_wasm_bindgen::from_value(request)?;
	apply_edit(|editor| editor.set_selection_fill(&request))
}

// serde-wasm-bindgen looks up just the declared keys of a struct. Buffer the complete object
// through deserialize_any so deny_unknown_fields also catches misspelled optional properties.
#[derive(serde::Deserialize)]
#[serde(untagged, expecting = "a request matching the command schema without unknown fields")]
enum Request<T> {
	Valid(T),
}

/// Create native vector layers in panel order and return the new selection.
#[wasm_bindgen(js_name = createShapes)]
pub fn create_shapes(request: JsValue) -> Result<JsValue, JsError> {
	let Request::Valid(request): Request<CreateShapes> = serde_wasm_bindgen::from_value(request)?;
	apply_edit(|editor| editor.create_shapes(&request))
}

/// Group selected sibling layers by ID and name the new group in one undo step.
#[wasm_bindgen(js_name = groupSelection)]
pub fn group_selection(request: JsValue) -> Result<JsValue, JsError> {
	let Request::Valid(request): Request<GroupSelection> = serde_wasm_bindgen::from_value(request)?;
	apply_edit(|editor| editor.group_selection(&request))
}

/// Return selected path anchors and segment controls in document coordinates.
#[wasm_bindgen(js_name = readSelectionPaths)]
pub fn read_selection_paths(request: JsValue) -> Result<JsValue, JsError> {
	let Request::Valid(request): Request<ReadSelectionPaths> = serde_wasm_bindgen::from_value(request)?;
	let paths = with_editor(|editor| editor.read_selection_paths(&request))?;
	to_js(&paths)
}

/// Apply a different set of path and paint edits to each targeted layer in one undo step.
#[wasm_bindgen(js_name = editSelectedLayers)]
pub fn edit_selected_layers(request: JsValue) -> Result<JsValue, JsError> {
	let Request::Valid(request): Request<LayerEdits> = serde_wasm_bindgen::from_value(request)?;
	apply_edit(|editor| editor.edit_selected_layers(&request))
}

/// Apply fill, stroke and document-space transforms as one undoable selection edit.
#[wasm_bindgen(js_name = editSelection)]
pub fn edit_selection(request: JsValue) -> Result<JsValue, JsError> {
	let request: SelectionEdit = serde_wasm_bindgen::from_value(request)?;
	apply_edit(|editor| editor.edit_selection(&request))
}

/// Edit arbitrary layers by ID without modifying the artist's selection.
#[wasm_bindgen(js_name = editLayers)]
pub fn edit_layers(request: JsValue) -> Result<JsValue, JsError> {
	let Request::Valid(request): Request<EditLayers> = serde_wasm_bindgen::from_value(request)?;
	apply_document_edit(|editor| editor.edit_layers(&request))
}

/// Edit exposed parameters on parametric shapes or procedural modifier nodes in one undo step.
#[wasm_bindgen(js_name = editLayerParameters)]
pub fn edit_layer_parameters(request: JsValue) -> Result<JsValue, JsError> {
	let Request::Valid(request): Request<EditLayerParameters> = serde_wasm_bindgen::from_value(request)?;
	apply_document_edit(|editor| editor.edit_layer_parameters(&request))
}

/// Mount a procedural modifier (such as RepeatArray or RepeatRadial) onto a layer in one undo step.
#[wasm_bindgen(js_name = addProceduralModifier)]
pub fn add_procedural_modifier(request: JsValue) -> Result<JsValue, JsError> {
	let Request::Valid(request): Request<AddProceduralModifier> = serde_wasm_bindgen::from_value(request)?;
	apply_document_edit(|editor| editor.add_procedural_modifier(&request))
}

/// Group sibling layers by ID without modifying the artist's selection.
#[wasm_bindgen(js_name = groupLayers)]
pub fn group_layers(request: JsValue) -> Result<JsValue, JsError> {
	let Request::Valid(request): Request<GroupLayers> = serde_wasm_bindgen::from_value(request)?;
	apply_document_edit(|editor| editor.group_layers(&request))
}

/// Combine two or more sibling vector layers with a native Boolean Operation in one undo step.
#[wasm_bindgen(js_name = booleanLayers)]
pub fn boolean_layers(request: JsValue) -> Result<JsValue, JsError> {
	let Request::Valid(request): Request<BooleanLayers> = serde_wasm_bindgen::from_value(request)?;
	apply_document_edit(|editor| editor.boolean_layers(&request))
}

/// Delete layers by ID in one undo step.
#[wasm_bindgen(js_name = deleteLayers)]
pub fn delete_layers(request: JsValue) -> Result<JsValue, JsError> {
	let Request::Valid(request): Request<DeleteLayers> = serde_wasm_bindgen::from_value(request)?;
	apply_document_edit(|editor| editor.delete_layers(&request))
}

/// Duplicate layers or groups by ID in one undo step.
#[wasm_bindgen(js_name = duplicateLayers)]
pub fn duplicate_layers(request: JsValue) -> Result<JsValue, JsError> {
	let Request::Valid(request): Request<DuplicateLayers> = serde_wasm_bindgen::from_value(request)?;
	apply_document_edit(|editor| editor.duplicate_layers(&request))
}

/// Reorder or reparent layers by ID in one undo step.
#[wasm_bindgen(js_name = moveLayers)]
pub fn move_layers(request: JsValue) -> Result<JsValue, JsError> {
	let Request::Valid(request): Request<MoveLayers> = serde_wasm_bindgen::from_value(request)?;
	apply_document_edit(|editor| editor.move_layers(&request))
}

/// Execute multiple document operations atomically in one undo step with in-batch `$ref` support.
#[wasm_bindgen(js_name = applyDocumentBatch)]
pub fn apply_document_batch(request: JsValue) -> Result<JsValue, JsError> {
	let Request::Valid(request): Request<BatchDocumentOps> = serde_wasm_bindgen::from_value(request)?;
	apply_document_edit(|editor| editor.apply_document_batch(&request))
}

fn apply_edit(operation: impl FnOnce(&mut Editor) -> Result<Vec<FrontendMessage>, SelectionError>) -> Result<JsValue, JsError> {
	let wrapper = EDITOR_WRAPPER
		.with(|slot| slot.try_lock().ok().and_then(|guard| guard.clone()))
		.ok_or_else(|| JsError::new("Editor UI is not ready"))?;
	let messages = with_editor(operation)?;
	// Release both locks before invoking any JS callbacks.
	wrapper.deliver_frontend_messages(messages);
	read_selection()
}

fn apply_document_edit(operation: impl FnOnce(&mut Editor) -> Result<(Vec<FrontendMessage>, WriteOutcome), SelectionError>) -> Result<JsValue, JsError> {
	let wrapper = EDITOR_WRAPPER
		.with(|slot| slot.try_lock().ok().and_then(|guard| guard.clone()))
		.ok_or_else(|| JsError::new("Editor UI is not ready"))?;
	let (messages, outcome) = with_editor(operation)?;
	wrapper.deliver_frontend_messages(messages);
	to_js(&outcome)
}
