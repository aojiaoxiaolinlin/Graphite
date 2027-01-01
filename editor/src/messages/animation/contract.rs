//! Incremental message contracts for viewport rig gizmos, the timeline curve editor and
//! [definition, skin and symbol authoring](authoring).
//!
//! All subsystems follow the existing animation write discipline:
//! - Live drag updates (`Preview`) are transient and never enter document undo history.
//! - Release commits (`Commit`) carry [`EditTransactionHeader`] (`documentId`, `revision`, and
//!   optional `requestId`) so the editor can check `Busy` / `StaleDocument` / idempotency and
//!   apply the mutation as a single undoable GDD transaction.
//! - All curve interpolation and target types reuse [`document_format::animation`] directly so
//!   existing GDD/JSON serialization and G2DA v1 export stay untouched.

pub mod authoring;

use crate::messages::prelude::DocumentId;
use crate::selection::IdempotencyCache;
use document_format::animation::{ClipId, InstanceId, Interpolation, Target, Tick};
use serde::{Deserialize, Serialize};

/// Shared optimistic-lock and idempotency header for single-undo animation commits.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EditTransactionHeader {
	pub document_id: String,
	pub revision: String,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub request_id: Option<String>,
}

impl EditTransactionHeader {
	/// Validate document-independent lock and idempotency constraints.
	pub fn validate(&self) -> Result<(), String> {
		if self.document_id.trim().is_empty() || self.revision.trim().is_empty() {
			return Err("Supply nonempty documentId and revision".into());
		}
		IdempotencyCache::validate_request_id(self.request_id.as_deref()).map_err(|error| error.to_string())?;
		Ok(())
	}
}

/// Interactive viewport handle targeted by a rig gizmo drag.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", rename_all_fields = "camelCase", deny_unknown_fields)]
pub enum RigGizmoHandle {
	/// Direct local rotation handle on a rig joint.
	JointRotation { joint_id: String },
	/// 2-bone IK end-effector target handle (keyed by the IK chain's tip joint ID).
	TwoBoneIkTarget { tip_joint_id: String },
}

impl RigGizmoHandle {
	pub fn validate(&self) -> Result<(), String> {
		match self {
			Self::JointRotation { joint_id } if joint_id.trim().is_empty() => Err("Supply a nonempty jointId".into()),
			Self::TwoBoneIkTarget { tip_joint_id } if tip_joint_id.trim().is_empty() => Err("Supply a nonempty tipJointId".into()),
			_ => Ok(()),
		}
	}
}

/// Incremental pose delta produced by dragging a viewport rig gizmo.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", rename_all_fields = "camelCase", deny_unknown_fields)]
pub enum RigGizmoDelta {
	/// Local joint rotation in clockwise radians (Y-down definition space).
	JointRotation { joint_id: String, rotation_radians: f64 },
	/// 2-bone IK target position in definition-local design units, with optional blend weight in `[0, 1]`.
	TwoBoneIkTarget {
		tip_joint_id: String,
		target_local: [f64; 2],
		#[serde(default, skip_serializing_if = "Option::is_none")]
		weight: Option<f64>,
	},
}

impl RigGizmoDelta {
	pub fn validate(&self) -> Result<(), String> {
		match self {
			Self::JointRotation { joint_id, rotation_radians } => {
				if joint_id.trim().is_empty() {
					return Err("Supply a nonempty jointId".into());
				}
				if !rotation_radians.is_finite() {
					return Err("Joint rotation must be finite".into());
				}
			}
			Self::TwoBoneIkTarget {
				tip_joint_id,
				target_local: [x, y],
				weight,
			} => {
				if tip_joint_id.trim().is_empty() {
					return Err("Supply a nonempty tipJointId".into());
				}
				if !x.is_finite() || !y.is_finite() {
					return Err("IK target coordinates must be finite".into());
				}
				if let Some(weight) = weight
					&& (!weight.is_finite() || !(0.0..=1.0).contains(weight))
				{
					return Err("IK weight must be finite and within [0, 1]".into());
				}
			}
		}
		Ok(())
	}
}

/// Transient viewport rig preview update (never enters undo history).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RigGizmoPreview {
	pub document_id: DocumentId,
	/// Root-to-target instance path identifying which placement is being posed.
	pub instance_path: Vec<InstanceId>,
	pub clip_id: ClipId,
	pub tick: Tick,
	pub delta: RigGizmoDelta,
}

impl RigGizmoPreview {
	pub fn validate(&self) -> Result<(), String> {
		if self.instance_path.is_empty() {
			return Err("Supply a nonempty instancePath".into());
		}
		self.delta.validate()
	}
}

/// Release commit for a viewport rig gizmo drag (single undo transaction).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RigGizmoCommit {
	#[serde(flatten)]
	pub transaction: EditTransactionHeader,
	/// Root-to-target instance path identifying which placement is being posed.
	pub instance_path: Vec<InstanceId>,
	pub clip_id: ClipId,
	pub tick: Tick,
	pub delta: RigGizmoDelta,
	/// When true, records/updates the keyframe at `tick` in the same undo step.
	pub record_keyframe: bool,
}

impl RigGizmoCommit {
	pub fn validate(&self) -> Result<(), String> {
		self.transaction.validate()?;
		if self.instance_path.is_empty() {
			return Err("Supply a nonempty instancePath".into());
		}
		self.delta.validate()
	}
}

/// Incremental message protocol between viewport rig gizmos (`feature/rig-gizmos`) and the editor.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", rename_all_fields = "camelCase", deny_unknown_fields)]
pub enum RigGizmoMessage {
	BeginDrag {
		document_id: DocumentId,
		instance_path: Vec<InstanceId>,
		clip_id: ClipId,
		tick: Tick,
		handle: RigGizmoHandle,
	},
	UpdatePreview(RigGizmoPreview),
	Commit(RigGizmoCommit),
	CancelDrag {
		document_id: DocumentId,
	},
}

impl RigGizmoMessage {
	pub fn validate(&self) -> Result<(), String> {
		match self {
			Self::BeginDrag { instance_path, handle, .. } => {
				if instance_path.is_empty() {
					return Err("Supply a nonempty instancePath".into());
				}
				handle.validate()
			}
			Self::UpdatePreview(preview) => preview.validate(),
			Self::Commit(commit) => commit.validate(),
			Self::CancelDrag { .. } => Ok(()),
		}
	}
}

/// Normalized cubic-Bezier easing handles for one segment between two adjacent keyframes.
///
/// Matches `document_format::animation::Sampler::handles` (`[[out_x, out_y], [in_x, in_y]]`):
/// horizontal time ratios `out_tangent[0]` and `in_tangent[0]` must stay within `[0.0, 1.0]`
/// so the curve remains a single-valued function of time, while vertical overshoot (`y`) may be
/// any finite value.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CubicBezierHandles {
	pub out_tangent: [f64; 2],
	pub in_tangent: [f64; 2],
}

impl CubicBezierHandles {
	pub const LINEAR: Self = Self {
		out_tangent: [1.0 / 3.0, 1.0 / 3.0],
		in_tangent: [2.0 / 3.0, 2.0 / 3.0],
	};

	pub const fn from_sampler_pair(pair: [[f64; 2]; 2]) -> Self {
		Self {
			out_tangent: pair[0],
			in_tangent: pair[1],
		}
	}

	pub const fn to_sampler_pair(self) -> [[f64; 2]; 2] {
		[self.out_tangent, self.in_tangent]
	}

	pub fn validate(&self) -> Result<(), String> {
		for [x, y] in [self.out_tangent, self.in_tangent] {
			if !x.is_finite() || !(0.0..=1.0).contains(&x) {
				return Err("Bezier handle x must be finite and within [0, 1]".into());
			}
			if !y.is_finite() {
				return Err("Bezier handle y must be finite".into());
			}
		}
		Ok(())
	}
}

/// Single incremental edit operation on a continuous timeline channel sampler.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", rename_all_fields = "camelCase", deny_unknown_fields)]
pub enum CurveEditOperation {
	/// Switch channel interpolation mode (`hold`, `linear`, or `cubic_bezier`).
	SetInterpolation { interpolation: Interpolation },
	/// Edit the cubic-Bezier control handles of segment `segment_index` (between key `i` and `i + 1`).
	SetSegmentHandles { segment_index: usize, handles: CubicBezierHandles },
	/// Move an existing keyframe to a new tick and value.
	MoveKeyframe { key_index: usize, tick: Tick, value: f64 },
	/// Insert a new keyframe at `tick` with `value`.
	InsertKeyframe { tick: Tick, value: f64 },
	/// Delete an existing keyframe by index.
	DeleteKeyframe { key_index: usize },
}

impl CurveEditOperation {
	pub fn validate(&self) -> Result<(), String> {
		match self {
			Self::SetInterpolation { .. } | Self::DeleteKeyframe { .. } => Ok(()),
			Self::SetSegmentHandles { handles, .. } => handles.validate(),
			Self::MoveKeyframe { value, .. } | Self::InsertKeyframe { value, .. } => {
				if !value.is_finite() {
					return Err("Keyframe value must be finite".into());
				}
				Ok(())
			}
		}
	}
}

/// Transient preview update while dragging a keyframe or Bezier handle in the curve editor.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CurveEditPreview {
	pub document_id: DocumentId,
	pub clip_id: ClipId,
	pub target: Target,
	pub operation: CurveEditOperation,
}

impl CurveEditPreview {
	pub fn validate(&self) -> Result<(), String> {
		self.operation.validate()
	}
}

/// Single-undo commit for one or more curve editor operations on a channel.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CurveEditCommit {
	#[serde(flatten)]
	pub transaction: EditTransactionHeader,
	pub clip_id: ClipId,
	pub target: Target,
	pub operations: Vec<CurveEditOperation>,
}

impl CurveEditCommit {
	pub fn validate(&self) -> Result<(), String> {
		self.transaction.validate()?;
		if self.operations.is_empty() {
			return Err("Supply at least one curve edit operation".into());
		}
		for operation in &self.operations {
			operation.validate()?;
		}
		Ok(())
	}
}

/// Incremental message protocol between the timeline curve editor (`feature/curve-editor`) and the editor.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", rename_all_fields = "camelCase", deny_unknown_fields)]
pub enum CurveEditorMessage {
	Preview(CurveEditPreview),
	Commit(CurveEditCommit),
	CancelPreview { document_id: DocumentId },
}

impl CurveEditorMessage {
	pub fn validate(&self) -> Result<(), String> {
		match self {
			Self::Preview(preview) => preview.validate(),
			Self::Commit(commit) => commit.validate(),
			Self::CancelPreview { .. } => Ok(()),
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use document_format::animation::Property;

	#[test]
	fn rig_gizmo_preview_and_commit_round_trip_and_validate() {
		let preview = RigGizmoMessage::UpdatePreview(RigGizmoPreview {
			document_id: DocumentId(7),
			instance_path: vec![InstanceId(1)],
			clip_id: ClipId(2),
			tick: 4_000,
			delta: RigGizmoDelta::TwoBoneIkTarget {
				tip_joint_id: "sword_tip".into(),
				target_local: [120.5, -45.0],
				weight: Some(0.85),
			},
		});
		preview.validate().unwrap();
		let json = serde_json::to_value(&preview).unwrap();
		assert_eq!(json["op"], "update_preview");
		assert_eq!(json["delta"]["kind"], "two_bone_ik_target");
		let decoded: RigGizmoMessage = serde_json::from_value(json).unwrap();
		assert_eq!(decoded, preview);

		let commit = RigGizmoMessage::Commit(RigGizmoCommit {
			transaction: EditTransactionHeader {
				document_id: "doc-7".into(),
				revision: "rev-42".into(),
				request_id: Some("req-ik-001".into()),
			},
			instance_path: vec![InstanceId(1)],
			clip_id: ClipId(2),
			tick: 4_000,
			delta: RigGizmoDelta::JointRotation {
				joint_id: "arm".into(),
				rotation_radians: 0.75,
			},
			record_keyframe: true,
		});
		commit.validate().unwrap();
		let commit_json = serde_json::to_value(&commit).unwrap();
		assert_eq!(commit_json["documentId"], "doc-7");
		assert_eq!(commit_json["revision"], "rev-42");
		assert_eq!(commit_json["requestId"], "req-ik-001");
		assert_eq!(commit_json["recordKeyframe"], true);
		let decoded_commit: RigGizmoMessage = serde_json::from_value(commit_json).unwrap();
		assert_eq!(decoded_commit, commit);

		// Invalid cases must be rejected.
		let bad_weight = RigGizmoDelta::TwoBoneIkTarget {
			tip_joint_id: "tip".into(),
			target_local: [10.0, 20.0],
			weight: Some(1.5),
		};
		assert!(bad_weight.validate().is_err());

		let bad_header = EditTransactionHeader {
			document_id: " ".into(),
			revision: "rev-1".into(),
			request_id: None,
		};
		assert!(bad_header.validate().is_err());
	}

	#[test]
	fn curve_editor_interpolations_handles_and_commit_round_trip() {
		for (interpolation, expected) in [
			(Interpolation::Hold, "hold"),
			(Interpolation::Linear, "linear"),
			(Interpolation::CubicBezier, "cubic_bezier"),
		] {
			let op = CurveEditOperation::SetInterpolation { interpolation };
			let value = serde_json::to_value(&op).unwrap();
			assert_eq!(value["interpolation"], expected);
			let decoded: CurveEditOperation = serde_json::from_value(value).unwrap();
			assert_eq!(decoded, op);
		}

		let handles = CubicBezierHandles {
			out_tangent: [0.25, 0.1],
			in_tangent: [0.75, 1.25], // vertical overshoot is allowed
		};
		handles.validate().unwrap();
		assert_eq!(CubicBezierHandles::from_sampler_pair(handles.to_sampler_pair()), handles);

		let commit = CurveEditorMessage::Commit(CurveEditCommit {
			transaction: EditTransactionHeader {
				document_id: "doc-7".into(),
				revision: "rev-43".into(),
				request_id: Some("req-curve-001".into()),
			},
			clip_id: ClipId(2),
			target: Target::Joint {
				joint: "arm".into(),
				property: Property::Rotation,
			},
			operations: vec![
				CurveEditOperation::SetInterpolation {
					interpolation: Interpolation::CubicBezier,
				},
				CurveEditOperation::SetSegmentHandles { segment_index: 0, handles },
				CurveEditOperation::MoveKeyframe {
					key_index: 1,
					tick: 8_000,
					value: 1.25,
				},
			],
		});
		commit.validate().unwrap();
		let encoded = serde_json::to_value(&commit).unwrap();
		assert_eq!(encoded["op"], "commit");
		assert_eq!(encoded["documentId"], "doc-7");
		assert_eq!(encoded["revision"], "rev-43");
		let decoded: CurveEditorMessage = serde_json::from_value(encoded).unwrap();
		assert_eq!(decoded, commit);

		// Out-of-range horizontal handle x or empty operations must fail validation.
		let bad_handles = CubicBezierHandles {
			out_tangent: [1.2, 0.5],
			in_tangent: [0.5, 0.5],
		};
		assert!(bad_handles.validate().is_err());

		let empty_commit = CurveEditCommit {
			transaction: EditTransactionHeader {
				document_id: "doc-7".into(),
				revision: "rev-43".into(),
				request_id: None,
			},
			clip_id: ClipId(2),
			target: Target::Joint {
				joint: "arm".into(),
				property: Property::Rotation,
			},
			operations: Vec::new(),
		};
		assert!(empty_commit.validate().is_err());
	}
}
