//! Shared typed input contract for animation MCP and desktop IPC. Snapshot reads return the
//! current documentId and revision. Writes must go through the editor's single-undo entry points:
//! check Busy, replay a known requestId for this document, then reject StaleDocument before mutation.

use crate::selection::timeline::{EditTimeline, Operation, SampleTimeline};
use crate::selection::{EditSymbol, IdempotencyCache, SymbolOperation};
use document_format::animation::{ClipId, Tick};
use serde::Deserialize;
use serde_json::Value;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case", rename_all_fields = "camelCase", deny_unknown_fields)]
pub enum AnimationRequest {
	ReadSymbols {},
	ReadTimeline {},
	SampleTimeline(SampleTimeline),
	ExportG2da {
		path: String,
	},
	EditSymbols(EditSymbol),
	EditTimeline(EditTimeline),
	ProposeInbetween {
		document_id: String,
		revision: String,
		request_id: Option<String>,
		clip_id: ClipId,
		slot: String,
		start_tick: Tick,
		tick: Tick,
		end_tick: Tick,
	},
}

impl AnimationRequest {
	/// Validate the wire shape and document-independent constraints. Live references, lock checks
	/// and replay belong to the editor so retries can succeed even after the revision changes.
	pub fn parse(method: &str, params: Value) -> Result<Self, String> {
		if !params.is_object() || params.get("requestId").is_some_and(Value::is_null) {
			return Err("Expected an arguments object. Omit requestId or supply a nonempty string".into());
		}
		let tagged = Value::Object(serde_json::Map::from_iter([(method.to_owned(), params)]));
		let request: Self = serde_json::from_value(tagged).map_err(|error| error.to_string())?;
		if let Some((document_id, revision, request_id)) = request.write_identity() {
			if document_id.trim().is_empty() || revision.trim().is_empty() {
				return Err("Supply nonempty documentId and revision".into());
			}
			IdempotencyCache::validate_request_id(request_id).map_err(|error| error.to_string())?;
		}
		match &request {
			Self::SampleTimeline(sample) if sample.tick.is_some_and(|tick| Tick::try_from(tick).is_err()) => return Err("Tick exceeds u32".into()),
			Self::ExportG2da { path } if path.trim().is_empty() => return Err("Supply a G2DA output path".into()),
			Self::EditSymbols(edit) => validate_symbol(&edit.operation)?,
			Self::EditTimeline(edit) => {
				if edit.operations.is_empty() {
					return Err("Supply at least one timeline operation".into());
				}
				for operation in &edit.operations {
					match operation {
						Operation::RedrawFrame { slot, attachment, tick, .. } if slot.trim().is_empty() || attachment.trim().is_empty() || Tick::try_from(*tick).is_err() => {
							return Err("Supply a slot, attachment and u32 tick".into());
						}
						Operation::SetOverrides { parameters: None, offsets: None, .. } => return Err("Supply parameters or offsets".into()),
						Operation::SetOverrides { offsets: Some(offsets), .. } if offsets.iter().any(|binding| binding.path.is_empty()) => {
							return Err("Supply a nonempty offset path".into());
						}
						_ => (),
					}
				}
			}
			Self::ProposeInbetween { slot, start_tick, tick, end_tick, .. } if slot.trim().is_empty() || !(start_tick < tick && tick < end_tick) => {
				return Err("Supply a slot and startTick < tick < endTick".into());
			}
			_ => (),
		}
		Ok(request)
	}

	/// Only writes carry the optimistic lock and optional idempotency key.
	pub fn write_identity(&self) -> Option<(&str, &str, Option<&str>)> {
		match self {
			Self::EditSymbols(edit) => Some((&edit.document_id, &edit.revision, edit.request_id.as_deref())),
			Self::EditTimeline(edit) => Some((&edit.document_id, &edit.revision, edit.request_id.as_deref())),
			Self::ProposeInbetween {
				document_id, revision, request_id, ..
			} => Some((document_id, revision, request_id.as_deref())),
			Self::ReadSymbols {} | Self::ReadTimeline {} | Self::SampleTimeline(_) | Self::ExportG2da { .. } => None,
		}
	}
}

fn validate_symbol(operation: &SymbolOperation) -> Result<(), String> {
	let valid_id = |id: &str| id.bytes().all(|byte| byte.is_ascii_digit()) && id.parse::<u64>().is_ok();
	let (id, opacity) = match operation {
		SymbolOperation::CreateDefinition { layer_id, .. } => (layer_id, None),
		SymbolOperation::PlaceInstance { definition_id, parent_id, opacity, .. } => {
			if parent_id.as_deref().is_some_and(|id| !valid_id(id)) {
				return Err("Expected a decimal parentId".into());
			}
			(definition_id, *opacity)
		}
		SymbolOperation::EditDefinition { definition_id, edits } => {
			if edits.is_empty() || edits.iter().any(|edit| !valid_id(&edit.layer_id)) {
				return Err("Supply definition edits with decimal layer IDs".into());
			}
			(definition_id, None)
		}
		SymbolOperation::EditInstance { instance_id, transform, opacity } => {
			if transform.is_none() && opacity.is_none() {
				return Err("Supply a transform or opacity".into());
			}
			(instance_id, *opacity)
		}
	};
	if !valid_id(id) || opacity.is_some_and(|value| !(0.0..=1.).contains(&value)) {
		return Err("Expected a decimal ID and opacity in [0, 1]".into());
	}
	Ok(())
}
