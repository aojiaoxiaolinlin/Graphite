//! Host-side coordinator for the desktop AI collaboration workbench.
//!
//! Tracks MCP IPC connection state, summarizes AI modification scope, captures
//! `propose_inbetween` candidate previews, and records transaction guard outcomes
//! (`Busy`, `StaleDocument`, idempotent replay) without mutating document history.

use crate::wrapper::mcp_ipc::{ActiveDocumentState, IpcError};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use graphite_desktop_ui_types::{AiActivityEntry, AiCandidate, AiCandidateStatus, AiConnectionState, AiGuardOutcome, AiScopeSummary, AiWorkbenchSnapshot};
use serde_json::Value;
use std::path::PathBuf;

const MAX_ACTIVITIES: usize = 32;
const MAX_CANDIDATES: usize = 16;

pub(crate) fn is_tracked_method(method: &str) -> bool {
	matches!(
		method,
		"edit_layers"
			| "edit_layer_parameters"
			| "add_procedural_modifier"
			| "create_shapes"
			| "delete_layers"
			| "duplicate_layers"
			| "group_layers"
			| "move_layers"
			| "boolean_layers"
			| "apply_document_batch"
			| "edit_symbols"
			| "edit_timeline"
			| "propose_inbetween"
			| "undo"
			| "redo"
	)
}

pub(crate) struct AiWorkbenchHost {
	snapshot: AiWorkbenchSnapshot,
	next_sequence: u64,
}

impl AiWorkbenchHost {
	pub(crate) fn new(socket_path: Option<PathBuf>) -> Self {
		let connection = if socket_path.is_some() {
			AiConnectionState::Listening
		} else {
			AiConnectionState::Offline
		};
		Self {
			snapshot: AiWorkbenchSnapshot {
				connection,
				socket_path: socket_path.map(|path| path.to_string_lossy().into_owned()),
				..Default::default()
			},
			next_sequence: 1,
		}
	}

	pub(crate) fn snapshot(&self) -> AiWorkbenchSnapshot {
		self.snapshot.clone()
	}

	pub(crate) fn mark_connected(&mut self) {
		if self.snapshot.connection != AiConnectionState::Connected {
			self.snapshot.connection = AiConnectionState::Connected;
		}
	}

	/// Synchronize active document revision and transaction busy status. Returns `true` if UI state changed.
	pub(crate) fn sync_document(&mut self, state: Option<&ActiveDocumentState>) -> bool {
		let (doc_id, rev, busy) = match state {
			Some(s) => (Some(s.document_id.0.to_string()), Some(s.revision.clone()), s.transaction_active),
			None => (None, None, false),
		};
		let mut changed = false;
		if self.snapshot.active_document_id != doc_id {
			self.snapshot.active_document_id = doc_id;
			changed = true;
		}
		if self.snapshot.active_revision != rev {
			self.snapshot.active_revision = rev.clone();
			changed = true;
		}
		if self.snapshot.editor_busy != busy {
			self.snapshot.editor_busy = busy;
			changed = true;
		}
		if let Some(active_rev) = rev.as_deref() {
			for candidate in &mut self.snapshot.candidates {
				if candidate.status == AiCandidateStatus::Pending && candidate.revision != active_rev {
					candidate.status = AiCandidateStatus::Stale;
					changed = true;
				} else if candidate.status == AiCandidateStatus::Stale && candidate.revision == active_rev {
					candidate.status = AiCandidateStatus::Pending;
					candidate.last_error = None;
					changed = true;
				}
			}
		}
		changed
	}

	pub(crate) fn record_success(
		&mut self,
		method: &str,
		request_id: Option<String>,
		params: &Value,
		result: &Value,
		revision_before: Option<String>,
		history_delta: i32,
		accepted_candidate_id: Option<&str>,
	) {
		self.mark_connected();
		let replayed = result.get("replayed").and_then(Value::as_bool).unwrap_or(false);
		let outcome = if replayed { AiGuardOutcome::Replayed } else { AiGuardOutcome::Applied };
		let doc_id = result
			.get("documentId")
			.and_then(Value::as_str)
			.map(str::to_owned)
			.or_else(|| self.snapshot.active_document_id.clone());
		let rev_after = result
			.get("revision")
			.and_then(Value::as_str)
			.map(str::to_owned)
			.or_else(|| self.snapshot.active_revision.clone());

		let mut scope = extract_scope(method, params);
		let mut detail = if replayed {
			format!("{method} (replayed)")
		} else {
			format!("{method} succeeded")
		};

		if method == "propose_inbetween"
			&& let Some(candidate) = parse_inbetween_candidate(params, result, request_id.clone())
		{
			scope.clip_id = Some(candidate.clip_id);
			scope.slot = Some(candidate.slot.clone());
			scope.start_tick = Some(candidate.start_tick);
			scope.tick = Some(candidate.tick);
			scope.end_tick = Some(candidate.end_tick);
			detail = format!(
				"clip #{} · {} ({}..{} @{}{})",
				candidate.clip_id,
				candidate.slot,
				candidate.start_tick,
				candidate.end_tick,
				candidate.tick,
				if replayed { ", replayed" } else { "" }
			);
			self.upsert_candidate(candidate);
		}

		if let Some(candidate_id) = accepted_candidate_id {
			if let Some(candidate) = self.snapshot.candidates.iter_mut().find(|c| c.id == candidate_id) {
				candidate.status = AiCandidateStatus::Accepted;
				candidate.accepted_revision = rev_after.clone();
				candidate.last_error = None;
				detail = format!(
					"accepted {} ({} -> {})",
					candidate.slot,
					candidate.original_attachment.as_deref().unwrap_or("—"),
					candidate.candidate_attachment.as_deref().unwrap_or("—"),
				);
			}
		}

		if let Some(new_rev) = rev_after.as_deref() {
			self.snapshot.active_revision = Some(new_rev.to_string());
			for candidate in &mut self.snapshot.candidates {
				if Some(candidate.id.as_str()) != accepted_candidate_id && candidate.status == AiCandidateStatus::Pending && candidate.revision != new_rev {
					candidate.status = AiCandidateStatus::Stale;
				}
			}
		}

		let effective_history_delta = if method == "propose_inbetween" || replayed {
			0
		} else if history_delta > 0 {
			history_delta
		} else if revision_before.is_some() && revision_before != rev_after {
			1
		} else {
			0
		};

		self.snapshot.last_guard = outcome;
		self.snapshot.last_guard_message = Some(detail.clone());
		self.push_activity(AiActivityEntry {
			sequence: self.next_sequence,
			method: method.to_string(),
			request_id,
			document_id: doc_id,
			revision_before,
			revision_after: rev_after,
			outcome,
			detail,
			scope,
			history_delta: effective_history_delta,
		});
	}

	pub(crate) fn record_error(&mut self, method: &str, request_id: Option<String>, params: &Value, err: &IpcError, revision_before: Option<String>) {
		self.mark_connected();
		let outcome = guard_outcome_for_code(&err.code);
		if outcome == AiGuardOutcome::Busy {
			self.snapshot.editor_busy = true;
		}
		let detail = format!("{}: {}", err.code, err.message);
		self.snapshot.last_guard = outcome;
		self.snapshot.last_guard_message = Some(detail.clone());
		self.push_activity(AiActivityEntry {
			sequence: self.next_sequence,
			method: method.to_string(),
			request_id,
			document_id: self.snapshot.active_document_id.clone(),
			revision_before: revision_before.clone(),
			revision_after: revision_before,
			outcome,
			detail,
			scope: extract_scope(method, params),
			history_delta: 0,
		});
	}

	pub(crate) fn candidate_accept_payload(&self, candidate_id: &str) -> Result<(String, Value), IpcError> {
		let candidate = self
			.snapshot
			.candidates
			.iter()
			.find(|c| c.id == candidate_id)
			.ok_or_else(|| IpcError::new("CandidateNotFound", format!("Unknown AI candidate: {candidate_id}")))?;
		if candidate.status == AiCandidateStatus::Rejected {
			return Err(IpcError::new("CandidateRejected", format!("AI candidate {candidate_id} was already rejected")));
		}
		let mut payload: Value = serde_json::from_str(&candidate.accept_payload_json)
			.map_err(|err| IpcError::new("InvalidCandidatePayload", format!("Invalid candidate accept payload: {err}")))?;
		let request_id = format!("ai-workbench-accept-{}", candidate.id);
		if let Some(obj) = payload.as_object_mut() {
			obj.entry("requestId").or_insert_with(|| Value::String(request_id.clone()));
		}
		Ok((request_id, payload))
	}

	pub(crate) fn record_candidate_error(&mut self, candidate_id: &str, err: &IpcError, revision_before: Option<String>) {
		let outcome = guard_outcome_for_code(&err.code);
		let detail = format!("{}: {}", err.code, err.message);
		let mut scope = AiScopeSummary::default();
		if let Some(candidate) = self.snapshot.candidates.iter_mut().find(|c| c.id == candidate_id) {
			candidate.last_error = Some(detail.clone());
			if outcome == AiGuardOutcome::StaleDocument {
				candidate.status = AiCandidateStatus::Stale;
			}
			scope.clip_id = Some(candidate.clip_id);
			scope.slot = Some(candidate.slot.clone());
			scope.start_tick = Some(candidate.start_tick);
			scope.tick = Some(candidate.tick);
			scope.end_tick = Some(candidate.end_tick);
		}
		if outcome == AiGuardOutcome::Busy {
			self.snapshot.editor_busy = true;
		}
		self.snapshot.last_guard = outcome;
		self.snapshot.last_guard_message = Some(detail.clone());
		self.push_activity(AiActivityEntry {
			sequence: self.next_sequence,
			method: "edit_timeline".to_string(),
			request_id: Some(format!("ai-workbench-accept-{candidate_id}")),
			document_id: self.snapshot.active_document_id.clone(),
			revision_before: revision_before.clone(),
			revision_after: revision_before,
			outcome,
			detail,
			scope,
			history_delta: 0,
		});
	}

	pub(crate) fn reject_candidate(&mut self, candidate_id: &str) -> Result<(), IpcError> {
		let candidate = self
			.snapshot
			.candidates
			.iter_mut()
			.find(|c| c.id == candidate_id)
			.ok_or_else(|| IpcError::new("CandidateNotFound", format!("Unknown AI candidate: {candidate_id}")))?;
		candidate.status = AiCandidateStatus::Rejected;
		candidate.last_error = None;
		let scope = AiScopeSummary {
			clip_id: Some(candidate.clip_id),
			slot: Some(candidate.slot.clone()),
			start_tick: Some(candidate.start_tick),
			tick: Some(candidate.tick),
			end_tick: Some(candidate.end_tick),
			..Default::default()
		};
		let detail = format!("rejected candidate {} @{}", candidate.slot, candidate.tick);
		self.snapshot.last_guard = AiGuardOutcome::Rejected;
		self.snapshot.last_guard_message = Some(detail.clone());
		self.push_activity(AiActivityEntry {
			sequence: self.next_sequence,
			method: "reject_inbetween".to_string(),
			request_id: None,
			document_id: self.snapshot.active_document_id.clone(),
			revision_before: self.snapshot.active_revision.clone(),
			revision_after: self.snapshot.active_revision.clone(),
			outcome: AiGuardOutcome::Rejected,
			detail,
			scope,
			history_delta: 0,
		});
		Ok(())
	}

	pub(crate) fn clear_activities(&mut self) {
		self.snapshot.activities.clear();
		self.snapshot.last_guard = AiGuardOutcome::None;
		self.snapshot.last_guard_message = None;
	}

	fn upsert_candidate(&mut self, candidate: AiCandidate) {
		if let Some(existing) = self.snapshot.candidates.iter_mut().find(|c| c.id == candidate.id) {
			*existing = candidate;
			return;
		}
		self.snapshot.candidates.insert(0, candidate);
		if self.snapshot.candidates.len() > MAX_CANDIDATES {
			self.snapshot.candidates.truncate(MAX_CANDIDATES);
		}
	}

	fn push_activity(&mut self, entry: AiActivityEntry) {
		self.next_sequence += 1;
		self.snapshot.activities.push(entry);
		if self.snapshot.activities.len() > MAX_ACTIVITIES {
			let overflow = self.snapshot.activities.len() - MAX_ACTIVITIES;
			self.snapshot.activities.drain(0..overflow);
		}
	}
}

fn guard_outcome_for_code(code: &str) -> AiGuardOutcome {
	match code {
		"Busy" => AiGuardOutcome::Busy,
		"StaleDocument" => AiGuardOutcome::StaleDocument,
		_ => AiGuardOutcome::Error,
	}
}

fn parse_inbetween_candidate(params: &Value, result: &Value, request_id: Option<String>) -> Option<AiCandidate> {
	let accept = result.get("accept")?;
	let accept_payload_json = serde_json::to_string(accept).ok()?;
	let document_id = result
		.get("documentId")
		.and_then(Value::as_str)
		.or_else(|| accept.get("documentId").and_then(Value::as_str))?
		.to_string();
	let revision = result
		.get("revision")
		.and_then(Value::as_str)
		.or_else(|| accept.get("revision").and_then(Value::as_str))?
		.to_string();
	let clip_id = params.get("clipId").and_then(Value::as_u64).unwrap_or(0);
	let slot = params
		.get("slot")
		.and_then(Value::as_str)
		.or_else(|| result.get("candidate").and_then(|c| c.get("id")).and_then(Value::as_str))
		.unwrap_or("slot")
		.to_string();
	let start_tick = result.get("startTick").and_then(Value::as_u64)? as u32;
	let tick = result.get("tick").and_then(Value::as_u64)? as u32;
	let end_tick = result.get("endTick").and_then(Value::as_u64)? as u32;
	let weight = result.get("weight").and_then(Value::as_f64).unwrap_or(0.5);
	let attachment_of = |key: &str| result.get(key).and_then(|v| v.get("attachment")).and_then(Value::as_str).map(str::to_owned);
	let preview_png = result.get("pngBase64").and_then(Value::as_str).and_then(|raw| BASE64_STANDARD.decode(raw).ok());
	let id = match request_id.as_deref().filter(|id| !id.is_empty()) {
		Some(req) => req.to_string(),
		None => format!("cand-{clip_id}-{slot}-{tick}"),
	};
	Some(AiCandidate {
		id,
		document_id,
		revision,
		request_id,
		clip_id,
		slot,
		start_tick,
		tick,
		end_tick,
		weight,
		start_attachment: attachment_of("start"),
		original_attachment: attachment_of("original"),
		candidate_attachment: attachment_of("candidate"),
		end_attachment: attachment_of("end"),
		accept_payload_json,
		preview_png,
		status: AiCandidateStatus::Pending,
		accepted_revision: None,
		last_error: None,
	})
}

fn push_unique_str(list: &mut Vec<String>, value: String) {
	if !list.contains(&value) {
		list.push(value);
	}
}

fn push_unique_u64(list: &mut Vec<u64>, value: u64) {
	if !list.contains(&value) {
		list.push(value);
	}
}

pub(crate) fn extract_scope(method: &str, params: &Value) -> AiScopeSummary {
	let mut scope = AiScopeSummary::default();
	match method {
		"edit_layers" | "edit_layer_parameters" => {
			if let Some(edits) = params.get("edits").and_then(Value::as_array) {
				for edit in edits {
					if let Some(id) = edit.get("layerId").and_then(Value::as_str) {
						push_unique_str(&mut scope.layers, id.to_string());
					} else if let Some(id) = edit.get("layerId").and_then(Value::as_u64) {
						push_unique_str(&mut scope.layers, id.to_string());
					}
				}
			}
			if let Some(id) = params.get("layerId").and_then(Value::as_str) {
				push_unique_str(&mut scope.layers, id.to_string());
			}
		}
		"delete_layers" | "duplicate_layers" | "group_layers" | "move_layers" | "boolean_layers" => {
			if let Some(ids) = params.get("layerIds").and_then(Value::as_array) {
				for id in ids {
					if let Some(s) = id.as_str() {
						push_unique_str(&mut scope.layers, s.to_string());
					} else if let Some(n) = id.as_u64() {
						push_unique_str(&mut scope.layers, n.to_string());
					}
				}
			}
		}
		"add_procedural_modifier" => {
			if let Some(id) = params.get("layerId").and_then(Value::as_str) {
				push_unique_str(&mut scope.layers, id.to_string());
			}
		}
		"create_shapes" => {
			if let Some(shapes) = params.get("shapes").and_then(Value::as_array) {
				for shape in shapes {
					if let Some(name) = shape.get("name").and_then(Value::as_str) {
						push_unique_str(&mut scope.layers, name.to_string());
					}
				}
			}
		}
		"edit_symbols" => {
			if let Some(op) = params.get("operation") {
				if let Some(id) = op.get("definitionId").and_then(Value::as_u64) {
					push_unique_u64(&mut scope.definitions, id);
				}
				if let Some(id) = op.get("instanceId").and_then(Value::as_u64) {
					push_unique_u64(&mut scope.instances, id);
				}
				if let Some(id) = op.get("layerId").and_then(Value::as_str) {
					push_unique_str(&mut scope.layers, id.to_string());
				}
			}
		}
		"edit_timeline" => {
			if let Some(ops) = params.get("operations").and_then(Value::as_array) {
				for op in ops {
					if let Some(id) = op.get("definitionId").and_then(Value::as_u64) {
						push_unique_u64(&mut scope.definitions, id);
					}
					if let Some(id) = op.get("instanceId").and_then(Value::as_u64) {
						push_unique_u64(&mut scope.instances, id);
					}
					if let Some(id) = op.get("clipId").and_then(Value::as_u64) {
						scope.clip_id = Some(id);
					}
					if let Some(slot) = op.get("slot").and_then(Value::as_str) {
						scope.slot = Some(slot.to_string());
					}
					if let Some(tick) = op.get("tick").and_then(Value::as_u64) {
						scope.tick = Some(tick as u32);
					}
				}
			}
		}
		"propose_inbetween" => {
			scope.clip_id = params.get("clipId").and_then(Value::as_u64);
			scope.slot = params.get("slot").and_then(Value::as_str).map(str::to_owned);
			scope.start_tick = params.get("startTick").and_then(Value::as_u64).map(|v| v as u32);
			scope.tick = params.get("tick").and_then(Value::as_u64).map(|v| v as u32);
			scope.end_tick = params.get("endTick").and_then(Value::as_u64).map(|v| v as u32);
		}
		"apply_document_batch" => {
			if let Some(ops) = params.get("operations").and_then(Value::as_array) {
				for op in ops {
					if let Some(name) = op.get("name").and_then(Value::as_str) {
						push_unique_str(&mut scope.layers, name.to_string());
					}
					if let Some(id) = op.get("layerId").and_then(Value::as_str) {
						push_unique_str(&mut scope.layers, id.to_string());
					}
				}
			}
		}
		_ => {}
	}
	scope
}

#[cfg(test)]
mod tests {
	use super::*;
	use serde_json::json;

	#[test]
	fn propose_inbetween_registers_candidate_and_tracks_stale_and_reject() {
		let mut host = AiWorkbenchHost::new(Some(PathBuf::from("/tmp/test.sock")));
		assert_eq!(host.snapshot().connection, AiConnectionState::Listening);

		let params = json!({
			"documentId": "1",
			"revision": "rev1",
			"requestId": "req-preview-1",
			"clipId": 101,
			"slot": "armArt",
			"startTick": 11000,
			"tick": 12000,
			"endTick": 13000,
		});
		let result = json!({
			"documentId": "1",
			"revision": "rev1",
			"replayed": false,
			"startTick": 11000,
			"tick": 12000,
			"endTick": 13000,
			"weight": 0.5,
			"start": {"attachment": "sleeve"},
			"original": {"attachment": "smear"},
			"candidate": {"attachment": "sleeve"},
			"end": {"attachment": "smear"},
			"accept": {"documentId": "1", "revision": "rev1", "operations": []},
		});
		host.record_success("propose_inbetween", Some("req-preview-1".into()), &params, &result, Some("rev1".into()), 0, None);
		assert_eq!(host.snapshot().connection, AiConnectionState::Connected);
		assert_eq!(host.snapshot().candidates.len(), 1);
		assert_eq!(host.snapshot().candidates[0].id, "req-preview-1");
		assert_eq!(host.snapshot().candidates[0].status, AiCandidateStatus::Pending);
		assert_eq!(host.snapshot().activities.last().unwrap().history_delta, 0);

		let (req_id, payload) = host.candidate_accept_payload("req-preview-1").unwrap();
		assert_eq!(req_id, "ai-workbench-accept-req-preview-1");
		assert_eq!(payload["requestId"], "ai-workbench-accept-req-preview-1");

		host.reject_candidate("req-preview-1").unwrap();
		assert_eq!(host.snapshot().candidates[0].status, AiCandidateStatus::Rejected);
		assert_eq!(host.snapshot().last_guard, AiGuardOutcome::Rejected);
		assert_eq!(host.snapshot().activities.last().unwrap().history_delta, 0);
	}

	#[test]
	fn busy_and_stale_errors_add_zero_history() {
		let mut host = AiWorkbenchHost::new(Some(PathBuf::from("/tmp/test.sock")));
		let params = json!({"edits": [{"layerId": "hilt_core", "fill": "#ff3366"}]});
		host.record_error("edit_layers", Some("b1".into()), &params, &IpcError::new("Busy", "dragging"), Some("rev1".into()));
		assert_eq!(host.snapshot().last_guard, AiGuardOutcome::Busy);
		assert!(host.snapshot().editor_busy);
		assert_eq!(host.snapshot().activities.last().unwrap().scope.layers, vec!["hilt_core"]);
		assert_eq!(host.snapshot().activities.last().unwrap().history_delta, 0);

		host.record_error("edit_layers", Some("s1".into()), &params, &IpcError::new("StaleDocument", "stale"), Some("rev2".into()));
		assert_eq!(host.snapshot().last_guard, AiGuardOutcome::StaleDocument);
		assert_eq!(host.snapshot().activities.last().unwrap().history_delta, 0);
	}
}
