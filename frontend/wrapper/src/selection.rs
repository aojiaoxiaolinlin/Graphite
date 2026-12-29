//! Synchronous selection commands for clients of the running web editor.

use crate::{EDITOR, EDITOR_HAS_CRASHED, EDITOR_WRAPPER};
use editor::application::Editor;
use editor::selection::{SelectionError, SetSelectionFill};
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
	let wrapper = EDITOR_WRAPPER
		.with(|slot| slot.try_lock().ok().and_then(|guard| guard.clone()))
		.ok_or_else(|| JsError::new("Editor UI is not ready"))?;
	let messages = with_editor(|editor| editor.set_selection_fill(&request))?;
	// Release both locks before invoking any JS callbacks.
	wrapper.deliver_frontend_messages(messages);
	read_selection()
}
