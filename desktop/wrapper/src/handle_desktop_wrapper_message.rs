use graphite_editor::application::Editor;
use graphite_editor::messages::animation::request::AnimationRequest;
use graphite_editor::messages::prelude::*;
use graphite_mcp::animation::{self, Response};
use std::path::PathBuf;

use super::DesktopWrapperMessageDispatcher;
use super::messages::{DesktopFrontendMessage, DesktopWrapperMessage, EditorMessage, FileFilter, PickFolderDialogContext, SaveFileDialogContext, SequenceExportConfig};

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

fn prepare_sequence(editor: &mut Editor, document_id: DocumentId, output_dir: PathBuf, config: SequenceExportConfig) -> Result<Box<animation::SequenceExportJob>, String> {
	// The native folder picker is asynchronous. Never export a newly active tab to this folder.
	if editor.active_document().is_none_or(|(id, _)| id != document_id) {
		return Err("The active document changed. Select the original tab and export again.".into());
	}
	let job = animation::SequenceExportJob::prepare(editor, output_dir, config.plan, config.control).map_err(|error| error.message)?;
	Ok(Box::new(job))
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
		DesktopWrapperMessage::PreviewScene { document_id, revision, reply } => {
			let snapshot = animation::SceneSnapshot::for_preview(dispatcher.editor, document_id.0, &revision).map(Box::new);
			dispatcher.respond(DesktopFrontendMessage::PreviewScene { snapshot, reply });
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
		DesktopWrapperMessage::ExportSequence { document_id, config } => {
			let validation = if dispatcher.editor.active_document().is_none_or(|(id, _)| id != document_id) {
				Err("The active document changed. Select the original tab and export again.".into())
			} else {
				config.plan.validate()
			};
			if let Err(description) = validation {
				config.control.stop(Some(description.clone()));
				dispatcher.queue_desktop_wrapper_message(DesktopWrapperMessage::ExportSequenceFailed { description });
				return;
			}
			dispatcher.respond(DesktopFrontendMessage::PickFolderDialog {
				title: "Export Animation Sequence".into(),
				default_folder: None,
				context: PickFolderDialogContext::Sequence { document_id, config },
			});
		}
		DesktopWrapperMessage::ExportSequenceFailed { description } => {
			dispatcher.queue_editor_message(DialogMessage::DisplayDialogError {
				title: "Sequence Export Failed".into(),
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
		DesktopWrapperMessage::PickFolderDialogResult { path, context } => match (path, context) {
			(Some(output_dir), PickFolderDialogContext::Sequence { document_id, config }) => {
				let control = config.control.clone();
				match prepare_sequence(dispatcher.editor, document_id, output_dir, config) {
					Ok(job) => dispatcher.respond(DesktopFrontendMessage::ExportSequence(job)),
					Err(description) => {
						control.stop(Some(description.clone()));
						dispatcher.queue_desktop_wrapper_message(DesktopWrapperMessage::ExportSequenceFailed { description });
					}
				}
			}
			(None, PickFolderDialogContext::Sequence { config, .. }) => config.control.stop(None),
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

#[cfg(test)]
mod tests {
	use super::*;
	use crate::messages::{SequenceExportConfig, SequenceFormat};
	use graph_craft::application_io::PlatformApplicationIo;
	use graph_craft::application_io::resource::HashMapResourceStorage;
	use graphite_editor::application::{Environment, Host, Platform};
	use graphite_editor::builder::{Builder, EditorBuilder, RuntimeBuilder};
	use graphite_editor::document_store::MemoryStore;
	use graphite_editor::messages::frontend::FrontendMessage;
	use graphite_editor::task::{Spawn, Task};
	use std::sync::Arc;

	struct NoopSpawner;
	impl Spawn for NoopSpawner {
		fn spawn(&self, _task: Task) {}
	}

	fn test_editor_with_two_docs() -> (Editor, DocumentId, DocumentId) {
		let (mut editor, _runtime) = Builder::new()
			.with_editor(
				EditorBuilder::new()
					.with_wake(|| {})
					.with_environment(Environment {
						platform: Platform::Desktop,
						host: Host::Linux,
						url: "https://editor.graphite.art/",
					})
					.with_resource_storage(Arc::new(HashMapResourceStorage::new()))
					.with_document_store(Arc::new(MemoryStore::default())),
			)
			.with_runtime(RuntimeBuilder::new().with_wake(|| {}).with_application_io(PlatformApplicationIo::default()))
			.with_spawner(NoopSpawner)
			.with_random_seed(42)
			.build();
		editor.handle_message(PortfolioMessage::NewDocumentWithName { name: "doc-a".into() });
		let first = editor.active_document().expect("first doc").0;
		editor.handle_message(PortfolioMessage::NewDocumentWithName { name: "doc-b".into() });
		let second = editor.active_document().expect("second doc").0;
		assert_ne!(first, second);
		(editor, first, second)
	}

	fn sample_config(start_frame: u32, end_frame: u32) -> SequenceExportConfig {
		SequenceExportConfig {
			plan: graphite_mcp::animation::SequencePlan::Single(graphite_mcp::animation::SequenceExportOptions::new("swing", SequenceFormat::Png, start_frame, end_frame)),
			control: Default::default(),
		}
	}

	fn has_error_dialog(responses: &[DesktopFrontendMessage], expected_substr: &str) -> bool {
		let has_display_dialog = responses.iter().any(|resp| match resp {
			DesktopFrontendMessage::ToUi(messages) => messages.iter().any(|msg| matches!(msg, FrontendMessage::DisplayDialog { .. })),
			_ => false,
		});
		let has_text = responses.iter().any(|resp| match resp {
			DesktopFrontendMessage::ToUi(messages) => messages.iter().any(|msg| format!("{msg:?}").contains(expected_substr)),
			_ => false,
		});
		has_display_dialog && has_text
	}

	#[test]
	fn sequence_export_cancel_folder_dialog_is_silent_noop() {
		let (mut editor, _first, second) = test_editor_with_two_docs();
		let mut dispatcher = DesktopWrapperMessageDispatcher::new(&mut editor);
		dispatcher.queue_desktop_wrapper_message(DesktopWrapperMessage::PickFolderDialogResult {
			path: None,
			context: PickFolderDialogContext::Sequence {
				document_id: second,
				config: sample_config(11, 14),
			},
		});
		let responses = dispatcher.execute();
		assert!(responses.is_empty(), "cancelling folder dialog should not emit export or error");
	}

	#[test]
	fn sequence_export_rejects_tab_switch_during_async_folder_picker() {
		let (mut editor, first, _second) = test_editor_with_two_docs();
		// Active document is `second`, while dialog context belongs to `first`.
		let mut dispatcher = DesktopWrapperMessageDispatcher::new(&mut editor);
		dispatcher.queue_desktop_wrapper_message(DesktopWrapperMessage::PickFolderDialogResult {
			path: Some(std::env::temp_dir()),
			context: PickFolderDialogContext::Sequence {
				document_id: first,
				config: sample_config(11, 14),
			},
		});
		let responses = dispatcher.execute();
		assert!(!responses.iter().any(|r| matches!(r, DesktopFrontendMessage::ExportSequence(_))));
		assert!(has_error_dialog(&responses, "The active document changed"));
	}

	#[test]
	fn sequence_export_rejects_invalid_frame_range_before_opening_dialog() {
		let (mut editor, _first, second) = test_editor_with_two_docs();
		let mut dispatcher = DesktopWrapperMessageDispatcher::new(&mut editor);
		dispatcher.queue_desktop_wrapper_message(DesktopWrapperMessage::ExportSequence {
			document_id: second,
			config: sample_config(14, 11),
		});
		let responses = dispatcher.execute();
		assert!(!responses.iter().any(|r| matches!(r, DesktopFrontendMessage::PickFolderDialog { .. })));
		assert!(has_error_dialog(&responses, "Invalid frame range"));
	}

	#[test]
	fn sequence_export_rejects_file_path_as_output_directory() {
		let (mut editor, _first, second) = test_editor_with_two_docs();
		let file_path = std::env::temp_dir().join(format!("graphite-seq-not-dir-{}.txt", std::process::id()));
		std::fs::write(&file_path, b"file").unwrap();

		let mut dispatcher = DesktopWrapperMessageDispatcher::new(&mut editor);
		dispatcher.queue_desktop_wrapper_message(DesktopWrapperMessage::PickFolderDialogResult {
			path: Some(file_path.clone()),
			context: PickFolderDialogContext::Sequence {
				document_id: second,
				config: sample_config(11, 14),
			},
		});
		let responses = dispatcher.execute();
		let _ = std::fs::remove_file(&file_path);

		assert!(!responses.iter().any(|r| matches!(r, DesktopFrontendMessage::ExportSequence(_))));
		assert!(has_error_dialog(&responses, "not a directory"));
	}
}
