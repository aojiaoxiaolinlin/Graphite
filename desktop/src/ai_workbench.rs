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
			| "import_svg"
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
	pub(crate) fn new(socket_path: Option<PathBuf>, discovery_path: Option<PathBuf>, mcp_config_json: Option<String>) -> Self {
		let connection = if socket_path.is_some() {
			AiConnectionState::Listening
		} else {
			AiConnectionState::Offline
		};
		Self {
			snapshot: AiWorkbenchSnapshot {
				connection,
				socket_path: socket_path.map(|path| path.to_string_lossy().into_owned()),
				discovery_path: discovery_path.map(|path| path.to_string_lossy().into_owned()),
				mcp_config_json,
				..Default::default()
			},
			next_sequence: 1,
		}
	}

	pub(crate) fn set_ipc_running(&mut self, socket_path: PathBuf, discovery_path: Option<PathBuf>, mcp_config_json: String) {
		self.snapshot.connection = AiConnectionState::Listening;
		self.snapshot.socket_path = Some(socket_path.to_string_lossy().into_owned());
		self.snapshot.discovery_path = discovery_path.map(|path| path.to_string_lossy().into_owned());
		self.snapshot.mcp_config_json = Some(mcp_config_json);
		self.snapshot.status_notice = None;
	}

	pub(crate) fn set_ipc_stopped(&mut self, mcp_config_json: String) {
		self.snapshot.connection = AiConnectionState::Offline;
		self.snapshot.socket_path = None;
		self.snapshot.discovery_path = None;
		self.snapshot.mcp_config_json = Some(mcp_config_json);
		self.snapshot.status_notice = None;
	}

	pub(crate) fn set_mcp_config_copied(&mut self, mcp_config_json: String) {
		self.snapshot.mcp_config_json = Some(mcp_config_json);
		self.snapshot.status_notice = Some("copied".to_string());
	}

	pub(crate) fn set_status_notice(&mut self, notice: Option<String>) {
		self.snapshot.status_notice = notice;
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
				if candidate.is_svg_draft() {
					continue;
				}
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

		if method == "import_svg" {
			let root_layer_id = result.get("rootLayerId").and_then(Value::as_str).map(str::to_owned);
			let root_name = result
				.get("layerTree")
				.and_then(|tree| tree.get("name"))
				.and_then(Value::as_str)
				.filter(|s| !s.trim().is_empty())
				.or_else(|| params.get("name").and_then(Value::as_str).filter(|s| !s.trim().is_empty()))
				.unwrap_or("SVG")
				.to_string();
			let created_count = result.get("createdLayerIds").and_then(Value::as_array).map_or(0, Vec::len);
			let diagnostics = result.get("diagnostics");
			let path_count = diagnostics.and_then(|d| d.get("pathCount")).and_then(Value::as_u64).unwrap_or(0) as usize;
			let open_path_count = diagnostics
				.and_then(|d| d.get("openPaths"))
				.and_then(Value::as_array)
				.map_or(0, Vec::len);
			let skinning_friendly = diagnostics
				.and_then(|d| d.get("skinningFriendly"))
				.and_then(Value::as_bool)
				.unwrap_or(open_path_count == 0 && path_count > 0);

			push_unique_str(&mut scope.layers, root_name.clone());
			let suffix = if replayed { " (replayed)" } else { "" };
			detail = if open_path_count > 0 {
				format!("{root_name} · {created_count} layers, {path_count} paths, {open_path_count} open{suffix}")
			} else {
				format!("{root_name} · {created_count} layers, {path_count} paths, skinning-ready{suffix}")
			};

			self.snapshot.last_svg_root_layer_id = root_layer_id.clone();
			self.snapshot.last_svg_root_name = Some(root_name);
			self.snapshot.last_svg_created_count = created_count;
			self.snapshot.last_svg_path_count = path_count;
			self.snapshot.last_svg_open_path_count = open_path_count;
			self.snapshot.last_svg_skinning_friendly = skinning_friendly;

			if let Some(candidate_id) = accepted_candidate_id
				&& let Some(candidate) = self.snapshot.candidates.iter_mut().find(|c| c.id == candidate_id && c.is_svg_draft())
			{
				candidate.status = AiCandidateStatus::Accepted;
				candidate.accepted_revision = rev_after.clone();
				candidate.landed_root_layer_id = root_layer_id;
				candidate.svg_path_count = path_count;
				candidate.svg_open_path_count = open_path_count;
				candidate.svg_skinning_friendly = skinning_friendly;
				candidate.last_error = None;
			}
		} else if let Some(candidate_id) = accepted_candidate_id {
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
				if !candidate.is_svg_draft() && Some(candidate.id.as_str()) != accepted_candidate_id && candidate.status == AiCandidateStatus::Pending && candidate.revision != new_rev {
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

	pub(crate) fn propose_svg_candidates(&mut self, params: &Value) -> Result<usize, IpcError> {
		self.mark_connected();
		let items = params
			.get("candidates")
			.and_then(Value::as_array)
			.ok_or_else(|| IpcError::invalid_params("propose_svg_candidates requires a non-empty 'candidates' array"))?;
		if items.is_empty() {
			return Err(IpcError::invalid_params("propose_svg_candidates requires at least 1 candidate"));
		}
		if items.len() > 4 {
			return Err(IpcError::invalid_params("propose_svg_candidates supports at most 4 candidates per batch"));
		}

		let replace = params.get("replace").and_then(Value::as_bool).unwrap_or(false);
		let mut parsed = Vec::with_capacity(items.len());
		let mut scope = AiScopeSummary::default();

		for (idx, item) in items.iter().enumerate() {
			let svg = item
				.get("svg")
				.and_then(Value::as_str)
				.map(str::trim)
				.filter(|s| !s.is_empty())
				.ok_or_else(|| IpcError::invalid_params(format!("SVG candidate #{idx} is missing non-empty 'svg'")))?
				.to_string();
			let id = item
				.get("id")
				.and_then(Value::as_str)
				.map(str::trim)
				.filter(|s| !s.is_empty())
				.map(str::to_owned)
				.unwrap_or_else(|| format!("svg-draft-{}-{}", self.next_sequence, idx + 1));
			let title = item
				.get("title")
				.and_then(Value::as_str)
				.map(str::trim)
				.filter(|s| !s.is_empty())
				.map(str::to_owned);
			let name = item
				.get("name")
				.and_then(Value::as_str)
				.map(str::trim)
				.filter(|s| !s.is_empty())
				.map(str::to_owned)
				.or_else(|| title.clone());
			let preview_png = item
				.get("previewPngBase64")
				.and_then(Value::as_str)
				.and_then(|raw| BASE64_STANDARD.decode(raw).ok());

			let (fallback_paths, fallback_groups, fallback_open, fallback_skinning) = diagnose_svg_markup(&svg);
			let diag = item.get("diagnostics");
			let svg_path_count = diag.and_then(|d| d.get("pathCount")).and_then(Value::as_u64).map_or(fallback_paths, |v| v as usize);
			let svg_group_count = diag.and_then(|d| d.get("groupCount")).and_then(Value::as_u64).map_or(fallback_groups, |v| v as usize);
			let svg_open_path_count = diag
				.and_then(|d| d.get("openPathCount"))
				.and_then(Value::as_u64)
				.map(|v| v as usize)
				.or_else(|| diag.and_then(|d| d.get("openPaths")).and_then(Value::as_array).map(Vec::len))
				.unwrap_or(fallback_open);
			let svg_skinning_friendly = diag
				.and_then(|d| d.get("skinningFriendly"))
				.and_then(Value::as_bool)
				.unwrap_or(if diag.is_some() { svg_open_path_count == 0 && svg_path_count > 0 } else { fallback_skinning });

			let mut accept_obj = serde_json::Map::new();
			accept_obj.insert("svg".into(), Value::String(svg.clone()));
			if let Some(layer_name) = name.as_ref() {
				accept_obj.insert("name".into(), Value::String(layer_name.clone()));
				push_unique_str(&mut scope.layers, layer_name.clone());
			}
			if let Some(bounds) = item.get("targetBounds").filter(|v| !v.is_null()) {
				accept_obj.insert("targetBounds".into(), bounds.clone());
			}
			let accept_payload_json = serde_json::to_string(&Value::Object(accept_obj))
				.map_err(|e| IpcError::new("InternalError", e.to_string()))?;

			parsed.push(AiCandidate {
				id,
				document_id: self.snapshot.active_document_id.clone().unwrap_or_default(),
				revision: self.snapshot.active_revision.clone().unwrap_or_default(),
				request_id: item.get("requestId").and_then(Value::as_str).map(str::to_owned),
				slot: name.clone().unwrap_or_default(),
				accept_payload_json,
				preview_png,
				status: AiCandidateStatus::Pending,
				svg_source: Some(svg),
				title: title.or(name),
				svg_path_count,
				svg_group_count,
				svg_open_path_count,
				svg_skinning_friendly,
				..Default::default()
			});
		}

		if replace {
			self.snapshot.candidates.retain(|c| !c.is_svg_draft() || c.status != AiCandidateStatus::Pending);
		}
		let count = parsed.len();
		for candidate in parsed.into_iter().rev() {
			self.upsert_candidate(candidate);
		}

		let detail = format!("proposed {count} SVG draft candidate(s)");
		self.snapshot.last_guard = AiGuardOutcome::Applied;
		self.snapshot.last_guard_message = Some(detail.clone());
		self.push_activity(AiActivityEntry {
			sequence: self.next_sequence,
			method: "propose_svg_candidates".to_string(),
			request_id: params.get("requestId").and_then(Value::as_str).map(str::to_owned),
			document_id: self.snapshot.active_document_id.clone(),
			revision_before: self.snapshot.active_revision.clone(),
			revision_after: self.snapshot.active_revision.clone(),
			outcome: AiGuardOutcome::Applied,
			detail,
			scope,
			history_delta: 0,
		});
		Ok(count)
	}

	pub(crate) fn candidate_accept_payload(&self, candidate_id: &str, active_doc: Option<&ActiveDocumentState>) -> Result<(&'static str, String, Value), IpcError> {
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
		if candidate.is_svg_draft() {
			let state = active_doc.ok_or_else(|| IpcError::new("NoDocument", "No active document"))?;
			if let Some(obj) = payload.as_object_mut() {
				obj.insert("documentId".into(), Value::String(state.document_id.0.to_string()));
				obj.insert("revision".into(), Value::String(state.revision.clone()));
				obj.entry("requestId").or_insert_with(|| Value::String(request_id.clone()));
			}
			Ok(("import_svg", request_id, payload))
		} else {
			if let Some(obj) = payload.as_object_mut() {
				obj.entry("requestId").or_insert_with(|| Value::String(request_id.clone()));
			}
			Ok(("edit_timeline", request_id, payload))
		}
	}

	pub(crate) fn record_candidate_error(&mut self, candidate_id: &str, err: &IpcError, revision_before: Option<String>) {
		let outcome = guard_outcome_for_code(&err.code);
		let detail = format!("{}: {}", err.code, err.message);
		let mut scope = AiScopeSummary::default();
		let mut is_svg_draft = false;
		if let Some(candidate) = self.snapshot.candidates.iter_mut().find(|c| c.id == candidate_id) {
			is_svg_draft = candidate.is_svg_draft();
			candidate.last_error = Some(detail.clone());
			if !is_svg_draft && outcome == AiGuardOutcome::StaleDocument {
				candidate.status = AiCandidateStatus::Stale;
			}
			if is_svg_draft {
				push_unique_str(&mut scope.layers, candidate.display_title().to_string());
			} else {
				scope.clip_id = Some(candidate.clip_id);
				scope.slot = Some(candidate.slot.clone());
				scope.start_tick = Some(candidate.start_tick);
				scope.tick = Some(candidate.tick);
				scope.end_tick = Some(candidate.end_tick);
			}
		}
		if outcome == AiGuardOutcome::Busy {
			self.snapshot.editor_busy = true;
		}
		self.snapshot.last_guard = outcome;
		self.snapshot.last_guard_message = Some(detail.clone());
		self.push_activity(AiActivityEntry {
			sequence: self.next_sequence,
			method: if is_svg_draft { "import_svg" } else { "edit_timeline" }.to_string(),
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
		let (method, detail, scope) = if candidate.is_svg_draft() {
			let title = candidate.display_title().to_string();
			let mut scope = AiScopeSummary::default();
			push_unique_str(&mut scope.layers, title.clone());
			("reject_svg_candidate".to_string(), format!("rejected svg draft {title}"), scope)
		} else {
			let scope = AiScopeSummary {
				clip_id: Some(candidate.clip_id),
				slot: Some(candidate.slot.clone()),
				start_tick: Some(candidate.start_tick),
				tick: Some(candidate.tick),
				end_tick: Some(candidate.end_tick),
				..Default::default()
			};
			("reject_inbetween".to_string(), format!("rejected candidate {} @{}", candidate.slot, candidate.tick), scope)
		};
		self.snapshot.last_guard = AiGuardOutcome::Rejected;
		self.snapshot.last_guard_message = Some(detail.clone());
		self.push_activity(AiActivityEntry {
			sequence: self.next_sequence,
			method,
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
		..Default::default()
	})
}

/// Lightweight SVG markup inspection used when SVG draft candidates are pushed without precomputed diagnostics.
fn diagnose_svg_markup(svg: &str) -> (usize, usize, usize, bool) {
	let lower = svg.to_ascii_lowercase();
	let mut path_count = 0usize;
	let mut group_count = 0usize;
	let mut open_path_count = 0usize;

	let mut cursor = 0usize;
	while let Some(rel) = lower[cursor..].find('<') {
		let start = cursor + rel + 1;
		let Some(end_rel) = lower[start..].find('>') else { break };
		let tag = &lower[start..start + end_rel];
		cursor = start + end_rel + 1;
		let trimmed = tag.trim_start();
		if trimmed.starts_with('/') || trimmed.starts_with('!') || trimmed.starts_with('?') {
			continue;
		}
		let tag_name = trimmed.split(|c: char| c.is_ascii_whitespace() || c == '/').next().unwrap_or("");
		match tag_name {
			"g" => group_count += 1,
			"rect" | "circle" | "ellipse" | "polygon" => path_count += 1,
			"line" | "polyline" => {
				path_count += 1;
				open_path_count += 1;
			}
			"path" => {
				path_count += 1;
				if let Some(d_value) = extract_attr_value(&svg[start..start + end_rel], "d") {
					if !d_value.contains('Z') && !d_value.contains('z') {
						open_path_count += 1;
					}
				}
			}
			_ => {}
		}
	}

	let skinning_friendly = path_count > 0 && open_path_count == 0;
	(path_count, group_count, open_path_count, skinning_friendly)
}

fn extract_attr_value<'a>(tag: &'a str, attr: &str) -> Option<&'a str> {
	let bytes = tag.as_bytes();
	let mut i = 0;
	while i + attr.len() + 2 <= bytes.len() {
		let prev_is_ws = i > 0 && bytes[i - 1].is_ascii_whitespace();
		if prev_is_ws && tag[i..].starts_with(attr) {
			let mut j = i + attr.len();
			while j < bytes.len() && bytes[j].is_ascii_whitespace() {
				j += 1;
			}
			if j < bytes.len() && bytes[j] == b'=' {
				j += 1;
				while j < bytes.len() && bytes[j].is_ascii_whitespace() {
					j += 1;
				}
				if j < bytes.len() && (bytes[j] == b'"' || bytes[j] == b'\'') {
					let quote = bytes[j];
					let val_start = j + 1;
					if let Some(end) = tag[val_start..].find(quote as char) {
						return Some(&tag[val_start..val_start + end]);
					}
				}
			}
		}
		i += 1;
	}
	None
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
		"import_svg" => {
			if let Some(name) = params.get("name").and_then(Value::as_str).filter(|s| !s.trim().is_empty()) {
				push_unique_str(&mut scope.layers, name.to_string());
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
		let mut host = AiWorkbenchHost::new(Some(PathBuf::from("/tmp/test.sock")), None, None);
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

		let (method, req_id, payload) = host.candidate_accept_payload("req-preview-1", None).unwrap();
		assert_eq!(method, "edit_timeline");
		assert_eq!(req_id, "ai-workbench-accept-req-preview-1");
		assert_eq!(payload["requestId"], "ai-workbench-accept-req-preview-1");

		host.reject_candidate("req-preview-1").unwrap();
		assert_eq!(host.snapshot().candidates[0].status, AiCandidateStatus::Rejected);
		assert_eq!(host.snapshot().last_guard, AiGuardOutcome::Rejected);
		assert_eq!(host.snapshot().activities.last().unwrap().history_delta, 0);
	}

	#[test]
	fn busy_and_stale_errors_add_zero_history() {
		let mut host = AiWorkbenchHost::new(Some(PathBuf::from("/tmp/test.sock")), None, None);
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

	#[test]
	fn import_svg_activity_and_svg_draft_candidate_lifecycle() {
		use crate::wrapper::messages::DocumentId;

		let mut host = AiWorkbenchHost::new(None, None, None);
		assert_eq!(host.snapshot().connection, AiConnectionState::Offline);

		host.set_ipc_running(
			PathBuf::from("tcp://127.0.0.1:42000"),
			Some(PathBuf::from("D:/tmp/graphite-desktop.json")),
			r#"{"mcpServers":{"graphite":{"command":"graphite-mcp","args":["--connect","D:/tmp/graphite-desktop.json"]}}}"#.into(),
		);
		assert_eq!(host.snapshot().connection, AiConnectionState::Listening);
		assert_eq!(host.snapshot().discovery_path.as_deref(), Some("D:/tmp/graphite-desktop.json"));

		host.set_mcp_config_copied(host.snapshot().mcp_config_json.clone().unwrap());
		assert_eq!(host.snapshot().status_notice.as_deref(), Some("copied"));

		assert!(is_tracked_method("import_svg"));
		let active = ActiveDocumentState {
			document_id: DocumentId(7),
			revision: "rev-10".into(),
			geometry_pending: false,
			storage_ready: true,
			can_undo: false,
			can_redo: false,
			history_len: 1,
			transaction_active: false,
		};
		assert!(host.sync_document(Some(&active)));

		let count = host
			.propose_svg_candidates(&json!({
				"replace": true,
				"candidates": [
					{
						"id": "svg-a",
						"title": "骑士短剑·闭合版",
						"svg": "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 100 100'><g id='剑'><path d='M10 10 L90 10 L50 90 Z' fill='#88aacc'/></g></svg>",
					},
					{
						"id": "svg-b",
						"title": "骑士短剑·草图版",
						"svg": "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 100 100'><path d='M10 10 L90 90' stroke='#ffaa00'/></svg>",
					}
				]
			}))
			.unwrap();
		assert_eq!(count, 2);
		assert_eq!(host.snapshot().candidates.len(), 2);
		assert!(host.snapshot().candidates[0].is_svg_draft());
		assert_eq!(host.snapshot().candidates[0].svg_path_count, 1);
		assert_eq!(host.snapshot().candidates[0].svg_open_path_count, 0);
		assert!(host.snapshot().candidates[0].svg_skinning_friendly);
		assert_eq!(host.snapshot().candidates[1].svg_open_path_count, 1);
		assert!(!host.snapshot().candidates[1].svg_skinning_friendly);

		let (method, req_id, payload) = host.candidate_accept_payload("svg-a", Some(&active)).unwrap();
		assert_eq!(method, "import_svg");
		assert_eq!(req_id, "ai-workbench-accept-svg-a");
		assert_eq!(payload["documentId"], "7");
		assert_eq!(payload["revision"], "rev-10");

		let import_outcome = json!({
			"documentId": "7",
			"revision": "rev-11",
			"replayed": false,
			"rootLayerId": "9001",
			"createdLayerIds": ["9001", "9002"],
			"layerTree": { "id": "9001", "name": "骑士短剑·闭合版", "kind": "group", "children": [] },
			"diagnostics": { "pathCount": 1, "groupCount": 1, "totalAnchors": 3, "totalSegments": 3, "openPaths": [], "featureNotices": [], "skinningFriendly": true }
		});
		host.record_success("import_svg", Some(req_id), &payload, &import_outcome, Some("rev-10".into()), 1, Some("svg-a"));
		let snap = host.snapshot();
		assert_eq!(snap.candidates[0].status, AiCandidateStatus::Accepted);
		assert_eq!(snap.candidates[0].landed_root_layer_id.as_deref(), Some("9001"));
		// Remaining SVG draft candidate stays Pending (not Stale) so the artist can still compare or reject it.
		assert_eq!(snap.candidates[1].status, AiCandidateStatus::Pending);
		assert_eq!(snap.last_svg_root_layer_id.as_deref(), Some("9001"));
		assert_eq!(snap.last_svg_root_name.as_deref(), Some("骑士短剑·闭合版"));
		assert_eq!(snap.last_svg_created_count, 2);
		assert!(snap.last_svg_skinning_friendly);
		assert!(snap.activities.last().unwrap().detail.contains("骑士短剑·闭合版"));
		assert_eq!(snap.activities.last().unwrap().history_delta, 1);

		host.reject_candidate("svg-b").unwrap();
		assert_eq!(host.snapshot().candidates[1].status, AiCandidateStatus::Rejected);

		host.set_ipc_stopped("{}".into());
		assert_eq!(host.snapshot().connection, AiConnectionState::Offline);
		assert!(host.snapshot().socket_path.is_none());
	}
}
