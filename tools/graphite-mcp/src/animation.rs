//! Shared dispatch against the owning editor. The host forwards edit messages to its own runtime.
mod preview;

use crate::backend::to_value;
use crate::engine::{EngineError, EngineResult, write_output};
use crate::schema::AnimationRequest;
use animation_asset::{AssetCodec, Binary};
use animation_player::Player;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use graphene_cli::OpenedDocument;
use graphite_animation_export::project;
pub use graphite_animation_export::sequence::{SequenceExportOptions, SequenceExportReport, SequenceFormat};
use graphite_editor::application::Editor;
use graphite_editor::messages::prelude::FrontendMessage;
use graphite_editor::selection::{SelectionError, WriteOutcome, timeline};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

pub fn is_tool(method: &str) -> bool {
	matches!(
		method,
		"read_symbols" | "read_timeline" | "sample_timeline" | "export_g2da" | "edit_symbols" | "edit_timeline" | "propose_inbetween"
	)
}

pub enum Response {
	Read(Value),
	Write(Vec<FrontendMessage>, WriteOutcome),
	Export(Box<ExportJob>),
}

impl From<timeline::Error> for EngineError {
	fn from(error: timeline::Error) -> Self {
		match error {
			timeline::Error::Selection(error) => Self::from_selection(error),
			other => Self::from_code(other.code(), other.to_string()),
		}
	}
}

pub fn dispatch(editor: &mut Editor, request: AnimationRequest) -> EngineResult<Response> {
	let value = match request {
		AnimationRequest::ReadSymbols {} => to_value(editor.read_symbols()?)?,
		AnimationRequest::ReadTimeline {} => to_value(editor.read_timeline()?)?,
		AnimationRequest::SampleTimeline(sample) => to_value(editor.sample_timeline(&sample)?)?,
		AnimationRequest::EditSymbols(edit) => {
			let (messages, result) = editor.edit_symbol(&edit)?;
			return Ok(Response::Write(messages, result));
		}
		AnimationRequest::EditTimeline(edit) => {
			let (messages, result) = editor.edit_timeline(&edit)?;
			return Ok(Response::Write(messages, result));
		}
		AnimationRequest::ProposeInbetween { .. } => {
			let (proposal, replayed) = editor.propose_inbetween(&request)?;
			let mut result = to_value(proposal.as_ref())?;
			result["documentId"] = json!(proposal.accept.document_id);
			result["revision"] = json!(proposal.accept.revision);
			result["replayed"] = json!(replayed);
			result["preview"] = json!({"panels":["start", "original", "candidate", "end"], "width":preview::WIDTH, "height":preview::HEIGHT});
			result["pngBase64"] = Value::String(STANDARD.encode(preview::render(&proposal)?));
			result
		}
		AnimationRequest::ExportG2da { path } => return Ok(Response::Export(Box::new(ExportJob::snapshot(editor, path)?))),
	};
	Ok(Response::Read(value))
}

/// Capture the live graph and animation in the same turn, including unsaved edits. Exporting
/// this owned snapshot neither saves the project nor changes its path, dirty state or selection.
pub struct SceneSnapshot {
	document_id: String,
	revision: String,
	document: OpenedDocument,
}

impl SceneSnapshot {
	fn capture(editor: &Editor) -> EngineResult<Self> {
		let snapshot = editor.read_timeline()?;
		let (_, document) = editor.active_document().ok_or(SelectionError::NoDocument)?;
		let network = &document.network_interface;
		let layers = network.layer_paths();
		let names = layers
			.iter()
			.filter_map(|path| {
				let (node, parent) = path.split_last()?;
				Some((path.clone(), network.display_name(node, parent)))
			})
			.collect();
		Ok(Self {
			document_id: snapshot.document_id,
			revision: snapshot.revision,
			document: OpenedDocument {
				animation: snapshot.animation.clone(),
				network: network.document_network().clone(),
				layers,
				names: Some(names),
				gdd: None,
			},
		})
	}

	pub fn for_preview(editor: &Editor, document_id: u64, revision: &str) -> Result<Self, String> {
		let snapshot = Self::capture(editor).map_err(|error| error.message)?;
		if snapshot.document_id != document_id.to_string() || snapshot.revision != revision {
			return Err("The active document or revision changed.".into());
		}
		Ok(snapshot)
	}

	pub async fn preview(mut self) -> Result<Player, String> {
		let animation = std::mem::take(&mut self.document.animation);
		let asset = project::compiled_asset(&animation, self.document).await.map_err(|e| e.to_string())?;
		Player::compile(asset).map_err(|e| e.to_string())
	}
}

pub type PreviewReply = std::sync::mpsc::Sender<Result<Player, String>>;

pub struct ExportJob {
	snapshot: SceneSnapshot,
	path: String,
}

impl ExportJob {
	fn snapshot(editor: &Editor, path: String) -> EngineResult<Self> {
		Ok(Self {
			snapshot: SceneSnapshot::capture(editor)?,
			path,
		})
	}

	async fn encode(mut document: OpenedDocument) -> graphite_animation_export::Result<Vec<u8>> {
		let animation = std::mem::take(&mut document.animation);
		let player = Player::compile(project::build(&animation, document).await?)?;
		let bytes = Binary::encode(player.asset())?;
		// Match the CLI's post-quantization validation before replacing an existing file.
		Player::compile(Binary::decode(&bytes)?)?;
		Ok(bytes)
	}

	pub async fn run(self) -> EngineResult<Value> {
		let bytes = Self::encode(self.snapshot.document).await.map_err(|error| EngineError::from_code("ExportFailed", error.to_string()))?;
		write_output(Path::new(&self.path), &bytes).map_err(|error| EngineError::from_code("IoError", error.to_string()))?;
		Ok(json!({"documentId":self.snapshot.document_id, "revision":self.snapshot.revision, "path":self.path, "byteLength":bytes.len()}))
	}
}

/// Capture the live graph and animation in the same turn for offline PNG/SVG sequence export.
pub struct SequenceExportJob {
	snapshot: SceneSnapshot,
	output_dir: PathBuf,
	options: SequenceExportOptions,
}

impl SequenceExportJob {
	pub fn snapshot(editor: &Editor, output_dir: PathBuf, options: SequenceExportOptions) -> EngineResult<Self> {
		options.validate_basic().map_err(|msg| EngineError::from_code("InvalidParams", msg))?;
		graphite_animation_export::sequence::validate_output_dir(&output_dir).map_err(|msg| EngineError::from_code("InvalidParams", msg))?;
		Ok(Self {
			snapshot: SceneSnapshot::capture(editor)?,
			output_dir,
			options,
		})
	}

	pub async fn run(mut self) -> EngineResult<Value> {
		let animation = std::mem::take(&mut self.snapshot.document.animation);
		let report = graphite_animation_export::sequence::export_project_sequence(&animation, self.snapshot.document, &self.output_dir, &self.options)
			.await
			.map_err(|error| EngineError::from_code("ExportFailed", error.to_string()))?;
		Ok(json!({
			"documentId": self.snapshot.document_id,
			"revision": self.snapshot.revision,
			"outputDir": report.output_dir,
			"clip": report.clip,
			"format": report.format,
			"startFrame": report.start_frame,
			"endFrame": report.end_frame,
			"frameCount": report.frame_count,
			"width": report.width,
			"height": report.height,
			"files": report.files,
		}))
	}
}
