use super::animation_message_handler::AnimationTimeMode;
use crate::messages::prelude::*;
use document_format::animation::{ClipId, FrameRate, Tick};

#[impl_message(Message, Animation)]
#[derive(PartialEq, Clone, Debug, serde::Serialize, serde::Deserialize)]
pub enum AnimationMessage {
	// Opt in once per frontend connection, including when rebuilding the UI after a restart.
	SubscribeView,
	// View-only changes never enter document history. Ignore commands from a tab that just lost focus.
	SetView { document_id: DocumentId, options: super::view::AnimationViewOptions },
	RefreshView,
	/// Enter definition editing from the Symbol Library panel (view-only, plus optional source layer selection).
	EnterSymbolEdit { document_id: DocumentId, path: super::view::SymbolEditPath },
	/// Pop a single breadcrumb, restoring the parent canvas when available.
	ReturnToParent { document_id: DocumentId },
	EditInstance { document_id: DocumentId, revision: String, path: super::view::SymbolEditPath, edit: super::view::InstanceEdit },
	/// Return from definition editing to the root scene timeline.
	ExitSymbolEdit { document_id: DocumentId },
	/// Single-frame redraw on a slot exposure (splits containing span or creates a 1-frame exposure; single undo step).
	RedrawFrame { clip_id: ClipId, slot: String, tick: u64, attachment: String },
	/// Set or replace an exposure interval `[start, end)` on a slot (trims overlapping spans; single undo step).
	SetExposure { clip_id: ClipId, slot: String, start: Tick, end: Tick, attachment: Option<String> },
	/// Remove an explicit exposure interval `[start, end)` on a slot (falls back to slot default; single undo step).
	RemoveExposure { clip_id: ClipId, slot: String, start: Tick, end: Tick },
	/// Incremental timeline curve editor preview, single-undo commit, or preview cancellation (Phase 5 contract).
	CurveEdit { message: super::contract::CurveEditorMessage },
	/// Viewport-local transform for a rest-pose overlay. Navigation does not edit the document.
	RequestRigCanvas {
		document_id: DocumentId,
		key: u64,
		center: [f64; 2],
		path: Vec<document_format::animation::InstanceId>,
		#[serde(default)]
		skin: Option<super::panel::SkinRequest>,
	},
	/// One mouse release or explicit apply. Previews remain local to the originating UI.
	CommitRig { commit: Box<super::contract::authoring::AuthoringCommit> },
	/// Revision-locked symbol and timeline tools share the same history boundary as rig edits.
	CommitAuthoring { commit: Box<super::contract::authoring::AuthoringCommit> },
	/// Convert selected artwork if needed, then skin the entire selection in one interaction.
	QuickBind {
		transaction: super::contract::EditTransactionHeader,
		definition_id: super::panel::DefinitionId,
		layer_ids: Vec<u64>,
		name: String,
	},
	/// Incremental viewport rig/IK gizmo drag, live preview, single-undo commit, or cancellation (Phase 5 contract).
	RigGizmo { message: super::contract::RigGizmoMessage },
	/// Register a versioned desktop viewport pose drag gesture with the kernel so concurrent MCP
	/// edits receive `Busy` while the user drags an egui rig/IK handle.
	BeginPoseGesture {
		document_id: DocumentId,
		gesture_id: u64,
		instance_path: Vec<document_format::animation::InstanceId>,
		clip_id: ClipId,
		tick: Tick,
		handle: super::contract::RigGizmoHandle,
	},
	/// Atomically verify and end a versioned desktop pose gesture, optionally committing a
	/// single-undo pose keyframe in the same handler without self-rejecting via `is_rig_dragging`.
	EndPoseGesture {
		document_id: DocumentId,
		gesture_id: u64,
		commit: Option<Box<super::contract::RigGizmoCommit>>,
		create_clip: bool,
		clip_name: String,
	},
	/// Cancel an active versioned desktop pose gesture on cancel, focus loss, or UI unmount.
	CancelPoseGesture {
		document_id: DocumentId,
		gesture_id: u64,
	},
	/// Animation workspace release or explicit "Record This Pose". Only create a clip for an unclipped definition.
	AutoKey {
		commit: Box<super::contract::RigGizmoCommit>,
		create_clip: bool,
		clip_name: String,
	},
	/// View-only hover target for viewport rig/IK gizmo highlighting (never enters undo history).
	SetRigGizmoHover {
		document_id: DocumentId,
		target: Option<(Vec<document_format::animation::InstanceId>, super::contract::RigGizmoHandle)>,
	},
	ToggleLivePreview,
	/// Preview transport preference for the active document only.
	SetLooping { looping: bool },
	EnableLivePreview,
	DisableLivePreview,
	RestartAnimation,
	SetTimebase { ticks_per_second: u32, fps: FrameRate },
	SetFrameRate { fps: FrameRate },
	SetTick { tick: u64 },
	/// Marks whether the user is actively dragging the timeline playhead on the active document (blocks concurrent MCP writes with `Busy`).
	SetScrubbing { scrubbing: bool },
	SetFrame { frame: u64 },
	SetFrameIndex { frame: f64 },
	SetTime { time: f64 },
	UpdateTime,
	IncrementFrameCounter,
	SetAnimationTimeMode { animation_time_mode: AnimationTimeMode },
}
