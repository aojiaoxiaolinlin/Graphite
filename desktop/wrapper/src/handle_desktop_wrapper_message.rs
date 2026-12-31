use graphite_editor::application::Editor;
use graphite_editor::messages::animation::request::AnimationRequest;
use graphite_editor::messages::prelude::*;
use graphite_mcp::animation::{self, Response};
use std::path::PathBuf;

use super::DesktopWrapperMessageDispatcher;
use super::messages::{DesktopFrontendMessage, DesktopWrapperMessage, EditorMessage, FileFilter, SaveFileDialogContext};

fn prepare_g2da(editor: &mut Editor, document_id: DocumentId, path: PathBuf) -> Result<Box<animation::ExportJob>, String> {
	// The native dialog is asynchronous. Never export a newly active tab to this path.
	if editor.active_document().is_none_or(|(id, _)| id != document_id) {
		return Err("The active document changed. Select the original tab and export again.".into());
	}
	let path = path.into_os_string().into_string().map_err(|_| "Select a UTF-8 file path for the animation.")?;
	match animation::dispatch(editor, AnimationRequest::ExportG2da { path }).map_err(|error| error.message)? {
		Response::Export(job) => Ok(job),
		_ => unreachable!("ExportG2da always returns an export job"),
	}
}

pub(super) fn handle_desktop_wrapper_message(dispatcher: &mut DesktopWrapperMessageDispatcher, message: DesktopWrapperMessage) {
	match message {
		DesktopWrapperMessage::FromUi(message) => {
			dispatcher.queue_editor_message(*message);
		}
		DesktopWrapperMessage::Wake => {
			dispatcher.queue_editor_message(EditorMessage::Wake);
		}
		DesktopWrapperMessage::AnimationFrame { timestamp } => {
			dispatcher.queue_editor_message(InputPreprocessorMessage::CurrentTime { timestamp });
			dispatcher.queue_editor_message(AnimationMessage::IncrementFrameCounter);
			dispatcher.queue_editor_message(BroadcastMessage::TriggerEvent(EventMessage::AnimationFrame));
		}
		DesktopWrapperMessage::Input(message) => {
			dispatcher.queue_editor_message(EditorMessage::InputPreprocessor(message));
		}
		DesktopWrapperMessage::Ingest { content, action } => {
			dispatcher.queue_editor_message(IngestMessage::Ingest { content, action });
		}
		DesktopWrapperMessage::DropOnWidget { layout_target, widget_id, file } => {
			dispatcher.queue_editor_message(LayoutMessage::WidgetValueFileDrop { layout_target, widget_id, file });
		}
		DesktopWrapperMessage::ExportG2da { document_id } => {
			let Some((_, document)) = dispatcher.editor.active_document().filter(|(id, _)| *id == document_id) else {
				return;
			};
			let name = document.name.strip_suffix(".graphite").unwrap_or(&document.name);
			dispatcher.respond(DesktopFrontendMessage::SaveFileDialog {
				title: "Export G2DA Animation".into(),
				default_filename: format!("{name}.g2da"),
				default_folder: None,
				filters: vec![FileFilter {
					name: "Graphite Animation".into(),
					extensions: vec!["g2da".into()],
					..Default::default()
				}],
				context: SaveFileDialogContext::G2da { document_id },
			});
		}
		DesktopWrapperMessage::ExportG2daFailed { description } => {
			dispatcher.queue_editor_message(DialogMessage::DisplayDialogError {
				title: "G2DA Export Failed".into(),
				description,
			});
		}
		DesktopWrapperMessage::SaveFileDialogResult { path, context } => match (path, context) {
			(Some(path), SaveFileDialogContext::G2da { document_id }) => match prepare_g2da(dispatcher.editor, document_id, path) {
				Ok(job) => dispatcher.respond(DesktopFrontendMessage::ExportG2da(job)),
				Err(description) => dispatcher.queue_desktop_wrapper_message(DesktopWrapperMessage::ExportG2daFailed { description }),
			},
			(Some(path), SaveFileDialogContext::Document { document_id, content }) => {
				let document_id = Some(document_id);
				dispatcher.respond(DesktopFrontendMessage::WriteFile { path, content, document_id });
			}
			(None, SaveFileDialogContext::Document { document_id, .. }) => {
				let message = DocumentMessage::SaveEndedWithoutFile { error: None };
				dispatcher.queue_editor_message(PortfolioMessage::DocumentPassMessage { document_id, message });
			}
			(Some(path), SaveFileDialogContext::File { content }) => {
				let document_id = None;
				dispatcher.respond(DesktopFrontendMessage::WriteFile { path, content, document_id });
			}
			(None, SaveFileDialogContext::File { .. } | SaveFileDialogContext::G2da { .. }) => {}
		},
		DesktopWrapperMessage::DocumentWriteResult { document_id, result } => {
			let message = match result {
				Ok(path) => DocumentMessage::SavedDocument { path: Some(path) },
				Err(error) => DocumentMessage::SaveEndedWithoutFile { error: Some(error) },
			};
			dispatcher.queue_editor_message(PortfolioMessage::DocumentPassMessage { document_id, message });
		}
		DesktopWrapperMessage::UpdateMaximized { maximized } => {
			let message = FrontendMessage::UpdateMaximized { maximized };
			dispatcher.queue_editor_message(message);
		}
		DesktopWrapperMessage::UpdateFullscreen { fullscreen } => {
			let message = FrontendMessage::UpdateFullscreen { fullscreen };
			dispatcher.queue_editor_message(message);
		}
		DesktopWrapperMessage::LoadPersistedState { state } => {
			let message = PersistentStateMessage::LoadState { state };
			dispatcher.queue_editor_message(message);
		}
		DesktopWrapperMessage::LoadPreferences { preferences } => {
			let message = PreferencesMessage::Load { preferences };
			dispatcher.queue_editor_message(message);
		}
		#[cfg(target_os = "macos")]
		DesktopWrapperMessage::MenuEvent { id } => {
			if let Some(message) = crate::utils::menu::parse_item_path(id) {
				dispatcher.queue_editor_message(message);
			} else {
				tracing::error!("Received a malformed MenuEvent id");
			}
		}
		#[cfg(not(target_os = "macos"))]
		DesktopWrapperMessage::MenuEvent { id: _ } => {}
		DesktopWrapperMessage::PointerLockMove { x, y } => {
			let message = AppWindowMessage::PointerLockMove { x, y };
			dispatcher.queue_editor_message(message);
		}
		DesktopWrapperMessage::LoadThirdPartyLicenses { text } => {
			let message = DialogMessage::RequestLicensesThirdPartyDialogWithLicenseText { license_text: text };
			dispatcher.queue_editor_message(message);
		}
	}
}
