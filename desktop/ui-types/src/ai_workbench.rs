use serde::{Deserialize, Serialize};

/// Connection state of the local desktop MCP IPC collaboration channel.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AiConnectionState {
	#[default]
	Offline,
	Listening,
	Connected,
}

/// Outcome of the most recent AI collaboration transaction or guard check.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AiGuardOutcome {
	#[default]
	None,
	Applied,
	Replayed,
	Busy,
	StaleDocument,
	Rejected,
	Error,
}

/// Summary of the document/animation scope touched by an AI operation or candidate.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiScopeSummary {
	pub layers: Vec<String>,
	pub definitions: Vec<u64>,
	pub instances: Vec<u64>,
	pub clip_id: Option<u64>,
	pub slot: Option<String>,
	pub start_tick: Option<u32>,
	pub tick: Option<u32>,
	pub end_tick: Option<u32>,
}

impl AiScopeSummary {
	pub fn is_empty(&self) -> bool {
		self.layers.is_empty()
			&& self.definitions.is_empty()
			&& self.instances.is_empty()
			&& self.clip_id.is_none()
			&& self.slot.is_none()
			&& self.start_tick.is_none()
			&& self.tick.is_none()
			&& self.end_tick.is_none()
	}
}

/// Lifecycle state of an inbetween candidate proposal shown in the AI workbench.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AiCandidateStatus {
	#[default]
	Pending,
	Accepted,
	Rejected,
	Stale,
}

/// A candidate proposed in the AI workbench: either an inbetween proposal from
/// `propose_inbetween` or a vector SVG draft proposal (`svg_source.is_some()`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiCandidate {
	pub id: String,
	pub document_id: String,
	pub revision: String,
	pub request_id: Option<String>,
	pub clip_id: u64,
	pub slot: String,
	pub start_tick: u32,
	pub tick: u32,
	pub end_tick: u32,
	pub weight: f64,
	pub start_attachment: Option<String>,
	pub original_attachment: Option<String>,
	pub candidate_attachment: Option<String>,
	pub end_attachment: Option<String>,
	/// Serialized `EditTimeline` or `ImportSvg` JSON payload.
	pub accept_payload_json: String,
	/// Optional PNG preview bytes rendered by `propose_inbetween` or provided for an SVG draft.
	#[serde(default, skip_serializing)]
	pub preview_png: Option<Vec<u8>>,
	pub status: AiCandidateStatus,
	pub accepted_revision: Option<String>,
	pub last_error: Option<String>,
	/// Raw SVG markup when this candidate represents an AI vector SVG draft.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub svg_source: Option<String>,
	/// Human-readable title for an SVG draft candidate.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub title: Option<String>,
	/// Path count diagnosed for an SVG draft candidate.
	#[serde(default)]
	pub svg_path_count: usize,
	/// Group count diagnosed for an SVG draft candidate.
	#[serde(default)]
	pub svg_group_count: usize,
	/// Number of open paths diagnosed for an SVG draft candidate.
	#[serde(default)]
	pub svg_open_path_count: usize,
	/// Whether the SVG draft candidate is skinning-friendly (all vector paths closed).
	#[serde(default)]
	pub svg_skinning_friendly: bool,
	/// Root layer ID created after an SVG draft candidate is adopted onto the canvas.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub landed_root_layer_id: Option<String>,
}

impl AiCandidate {
	pub fn is_svg_draft(&self) -> bool {
		self.svg_source.is_some()
	}

	pub fn display_title(&self) -> &str {
		self.title
			.as_deref()
			.filter(|t| !t.trim().is_empty())
			.or_else(|| (!self.slot.trim().is_empty()).then_some(self.slot.as_str()))
			.unwrap_or(self.id.as_str())
	}
}

/// Recorded AI collaboration operation and guard outcome.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiActivityEntry {
	pub sequence: u64,
	pub method: String,
	pub request_id: Option<String>,
	pub document_id: Option<String>,
	pub revision_before: Option<String>,
	pub revision_after: Option<String>,
	pub outcome: AiGuardOutcome,
	pub detail: String,
	pub scope: AiScopeSummary,
	pub history_delta: i32,
}

/// Snapshot pushed from the desktop host to the egui AI collaboration workbench.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiWorkbenchSnapshot {
	pub connection: AiConnectionState,
	pub socket_path: Option<String>,
	#[serde(default)]
	pub discovery_path: Option<String>,
	#[serde(default)]
	pub mcp_config_json: Option<String>,
	#[serde(default)]
	pub status_notice: Option<String>,
	pub active_document_id: Option<String>,
	pub active_revision: Option<String>,
	pub editor_busy: bool,
	pub last_guard: AiGuardOutcome,
	pub last_guard_message: Option<String>,
	#[serde(default)]
	pub last_svg_root_layer_id: Option<String>,
	#[serde(default)]
	pub last_svg_root_name: Option<String>,
	#[serde(default)]
	pub last_svg_created_count: usize,
	#[serde(default)]
	pub last_svg_path_count: usize,
	#[serde(default)]
	pub last_svg_open_path_count: usize,
	#[serde(default)]
	pub last_svg_skinning_friendly: bool,
	pub candidates: Vec<AiCandidate>,
	pub activities: Vec<AiActivityEntry>,
}

impl AiWorkbenchSnapshot {
	pub fn pending_candidate_count(&self) -> usize {
		self.candidates.iter().filter(|candidate| candidate.status == AiCandidateStatus::Pending).count()
	}
}

/// User actions emitted from the egui AI collaboration workbench back to the desktop host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AiWorkbenchAction {
	StartMcpIpc,
	StopMcpIpc,
	CopyMcpConfig,
	ImportSvg {
		svg: String,
		name: Option<String>,
	},
	AcceptCandidate { candidate_id: String },
	RejectCandidate { candidate_id: String },
	ClearActivities,
}
