//! Synchronous selection commands for clients of the running web editor.

use crate::{EDITOR, EDITOR_HAS_CRASHED, EDITOR_WRAPPER};
use editor::application::Editor;
use editor::messages::prelude::FrontendMessage;
use editor::selection::{CreateShapes, SelectionEdit, SelectionError, SetSelectionFill};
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

#[wasm_bindgen(js_name = readSelection)]
pub fn read_selection() -> Result<JsValue, JsError> {
	let snapshot = with_editor(|editor| editor.selection_snapshot())?;
	Ok(snapshot.serialize(&serde_wasm_bindgen::Serializer::json_compatible())?)
}

#[wasm_bindgen(js_name = setSelectionFill)]
pub fn set_selection_fill(request: JsValue) -> Result<JsValue, JsError> {
	let request: SetSelectionFill = serde_wasm_bindgen::from_value(request)?;
	apply_edit(|editor| editor.set_selection_fill(&request))
}

/// Create native vector layers in panel order and return the new selection.
#[wasm_bindgen(js_name = createShapes)]
pub fn create_shapes(request: JsValue) -> Result<JsValue, JsError> {
	// serde-wasm-bindgen looks up just the declared keys of a struct. Buffer the complete object
	// through deserialize_any so deny_unknown_fields also catches a misspelled optional paint or artboard.
	#[derive(serde::Deserialize)]
	#[serde(untagged, expecting = "a createShapes request with documentId, revision, optional artboardId and named shapes, without unknown fields")]
	enum Request {
		Create(CreateShapes),
	}
	let Request::Create(request) = serde_wasm_bindgen::from_value(request)?;
	apply_edit(|editor| editor.create_shapes(&request))
}

/// Apply fill, stroke and document-space transforms as one undoable selection edit.
#[wasm_bindgen(js_name = editSelection)]
pub fn edit_selection(request: JsValue) -> Result<JsValue, JsError> {
	let request: SelectionEdit = serde_wasm_bindgen::from_value(request)?;
	apply_edit(|editor| editor.edit_selection(&request))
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
