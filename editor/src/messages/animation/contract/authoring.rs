//! Desktop authoring requests. These are editor messages, independent of the MCP and file schemas.
//!
//! Capture the panel's lock when a gesture starts. Previews replace the local draft, cancellation
//! drops it, and release submits **one** edit against that original lock. A brush stroke contains
//! the final sparse rows, including all touched vertices. Conversion includes both the hidden
//! definition and the first visible placement in the same graph transaction.
//!
//! Validation here is independent of the document. Resolve live references (including cycles,
//! source topology, clip duration and selection membership) only after Busy/replay/revision checks.
//! Pass the captured [`AuthoringCommit`] and the tool's mutation to
//! [`Editor::commit_authoring`](crate::application::Editor::commit_authoring). Never refresh a
//! delayed edit's revision at dispatch time.

pub use super::EditTransactionHeader;
pub use document_format::animation::{ClipId, DefinitionId, Exposure, IkTarget, Influence, InstanceId, Joint, LocalTransform, Marker, Tick, TwoBoneIk};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::num::NonZeroU32;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", rename_all_fields = "camelCase", deny_unknown_fields)]
pub enum AuthoringMessage {
	/// Transient replacement in the originating panel. Never stage document attributes.
	Preview {
		document_id: String,
		revision: String,
		edit: AuthoringEdit,
	},
	CancelPreview {
		document_id: String,
	},
	Commit(AuthoringCommit),
}

/// Only this payload may enter history. A compound operation has one lock and one request ID.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AuthoringCommit {
	#[serde(flatten)]
	pub transaction: EditTransactionHeader,
	pub edit: AuthoringEdit,
}

impl AuthoringMessage {
	pub fn validate(&self) -> Result<(), String> {
		match self {
			Self::Preview { document_id, revision, edit } => {
				required(document_id, "documentId")?;
				required(revision, "revision")?;
				edit.validate()
			}
			Self::CancelPreview { document_id } => required(document_id, "documentId"),
			Self::Commit(commit) => commit.validate(),
		}
	}

	/// Consumers must keep transient messages out of the undo and request caches.
	pub fn commit(&self) -> Option<&AuthoringCommit> {
		match self {
			Self::Commit(commit) => Some(commit),
			Self::Preview { .. } | Self::CancelPreview { .. } => None,
		}
	}
}

impl AuthoringCommit {
	pub fn validate(&self) -> Result<(), String> {
		self.transaction.validate()?;
		self.edit.validate()
	}
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "domain", rename_all = "snake_case", rename_all_fields = "camelCase", deny_unknown_fields)]
pub enum AuthoringEdit {
	/// Shared rest-space data. Posing an individual placement still uses RigGizmoMessage.
	Rig {
		definition_id: DefinitionId,
		operation: RigEdit,
	},
	Skin {
		definition_id: DefinitionId,
		binding: AttachmentRef,
		operation: SkinEdit,
	},
	/// Source network and animation metadata change together.
	Symbol {
		operation: SymbolEdit,
	},
	Timeline {
		operation: TimelineEdit,
	},
}

impl AuthoringEdit {
	pub fn validate(&self) -> Result<(), String> {
		match self {
			Self::Rig { operation, .. } => operation.validate(),
			Self::Skin { binding, operation, .. } => {
				binding.validate()?;
				operation.validate()
			}
			Self::Symbol { operation } => operation.validate(),
			Self::Timeline { operation } => operation.validate(),
		}
	}
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", rename_all_fields = "camelCase", deny_unknown_fields)]
pub enum RigEdit {
	CreateJoint {
		joint: Joint,
	},
	/// Explicit null detaches a joint to the root. Reject cycles before committing.
	ConnectJoint {
		joint: String,
		#[serde(deserialize_with = "Option::deserialize")]
		parent: Option<String>,
	},
	/// Rename references in the same step, preserving numeric skin indices.
	RenameJoint {
		joint: String,
		name: String,
	},
	DeleteJoint {
		joint: String,
	},
	/// Local to the parent, in design units and clockwise radians. Rebind in the same step.
	SetRestPose {
		joint: String,
		rest: LocalTransform,
	},
	/// The tip identifies the chain. Target axes name live scalar parameters. In Y-down
	/// definition space, clockwise selects the pole side. targetLocal initializes the axes.
	CreateIk {
		chain: TwoBoneIk,
		target_local: [f64; 2],
	},
	EditIk {
		tip: String,
		chain: TwoBoneIk,
		target_local: [f64; 2],
	},
	DeleteIk {
		tip: String,
	},
	CreateSocket {
		name: String,
		binding: SocketBinding,
	},
	EditSocket {
		name: String,
		binding: SocketBinding,
	},
	DeleteSocket {
		name: String,
	},
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SocketBinding {
	Transform {
		joint: String,
		local: LocalTransform,
	},
	/// Source curve indices before subdivision. t is the segment parameter in [0, 1].
	Surface {
		binding: AttachmentRef,
		path: u32,
		contour: u32,
		segment: u32,
		t: f64,
	},
}

impl RigEdit {
	fn validate(&self) -> Result<(), String> {
		match self {
			Self::CreateJoint { joint } => {
				validate_parent(&joint.id, joint.parent.as_deref())?;
				validate_transform(joint.rest)
			}
			Self::ConnectJoint { joint, parent } => validate_parent(joint, parent.as_deref()),
			Self::RenameJoint { joint, name } => {
				required(joint, "joint")?;
				required(name, "name")
			}
			Self::DeleteJoint { joint } => required(joint, "joint"),
			Self::SetRestPose { joint, rest } => {
				required(joint, "joint")?;
				validate_transform(*rest)
			}
			Self::CreateIk { chain, target_local } | Self::EditIk { chain, target_local, .. } => {
				if let Self::EditIk { tip, .. } = self {
					required(tip, "IK tip")?;
				}
				for id in [&chain.root, &chain.mid, &chain.tip, &chain.target.x, &chain.target.y] {
					required(id, "IK joint or target axis")?;
				}
				if chain.root == chain.mid || chain.root == chain.tip || chain.mid == chain.tip || chain.target.x == chain.target.y {
					return Err("Supply three distinct IK joints and two distinct target axes".into());
				}
				if !(0.0..=1.0).contains(&chain.weight) || !target_local.iter().all(|v| v.is_finite()) {
					return Err("Expected a finite target and IK weight in [0, 1]".into());
				}
				Ok(())
			}
			Self::DeleteIk { tip } => required(tip, "IK tip"),
			Self::CreateSocket { name, binding } | Self::EditSocket { name, binding } => {
				required(name, "socket name")?;
				match binding {
					SocketBinding::Transform { joint, local } => {
						required(joint, "joint")?;
						validate_transform(*local)
					}
					SocketBinding::Surface { binding, t, .. } => {
						binding.validate()?;
						if !(0.0..=1.0).contains(t) {
							return Err("Expected a curve parameter in [0, 1]".into());
						}
						Ok(())
					}
				}
			}
			Self::DeleteSocket { name } => required(name, "socket name"),
		}
	}
}

fn validate_parent(joint: &str, parent: Option<&str>) -> Result<(), String> {
	required(joint, "joint")?;
	if let Some(parent) = parent {
		required(parent, "parent")?;
		if parent == joint {
			return Err("A joint cannot be its own parent".into());
		}
	}
	Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AttachmentRef {
	pub slot: String,
	pub attachment: String,
}

impl AttachmentRef {
	fn validate(&self) -> Result<(), String> {
		required(&self.slot, "slot")?;
		required(&self.attachment, "attachment")
	}
}

/// Editable vector control points and tessellated vertices have independent index spaces.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WeightPool {
	ControlPoint,
	MeshVertex,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WeightRow {
	pub index: u32,
	/// Indices address the stored joint order, which may differ from the displayed hierarchy.
	pub influences: Vec<Influence>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", rename_all_fields = "camelCase", deny_unknown_fields)]
pub enum SkinEdit {
	BindLayer {
		layer_id: u64,
		make_default: bool,
	},
	/// Generate mesh, inverse binds and initial distance weights for the listed joints together.
	AutoSkin {
		joints: Vec<String>,
	},
	/// One row for a numeric edit, or the coalesced result of an entire brush stroke.
	SetWeights {
		pool: WeightPool,
		rows: Vec<WeightRow>,
	},
}

impl SkinEdit {
	fn validate(&self) -> Result<(), String> {
		match self {
			Self::BindLayer { layer_id, .. } => validate_layer(*layer_id),
			Self::AutoSkin { joints } => {
				let mut seen = BTreeSet::new();
				if joints.is_empty() || joints.iter().any(|j| j.trim().is_empty() || !seen.insert(j)) {
					return Err("Supply distinct, nonempty joints for automatic skinning".into());
				}
				Ok(())
			}
			Self::SetWeights { rows, .. } => {
				let mut indices = BTreeSet::new();
				if rows.is_empty() || rows.iter().any(|row| !indices.insert(row.index)) {
					return Err("Supply at least one unique weight row".into());
				}
				for row in rows {
					let mut joints = BTreeSet::new();
					let mut total = 0.;
					for influence in &row.influences {
						if !joints.insert(influence.joint) || !(0.0..=1.0).contains(&influence.weight) {
							return Err("Expected distinct joint indices with weights in [0, 1]".into());
						}
						total += influence.weight;
					}
					if (total - 1.).abs() > 1e-6 {
						return Err("Each weight row must sum to one".into());
					}
				}
				Ok(())
			}
		}
	}
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", rename_all_fields = "camelCase", deny_unknown_fields)]
pub enum SymbolEdit {
	/// Capture the selected layers in stacking order. Preserve appearance with the first instance.
	ConvertToSymbol { layer_ids: Vec<u64>, name: String, origin: [f64; 2] },
	/// Duplicate the placement and its overrides while sharing the original definition.
	DuplicateInstance { instance_id: InstanceId, transform: LocalTransform },
	/// A missing parent places the instance at the scene root.
	PlaceInstance {
		definition_id: DefinitionId,
		parent_layer_id: Option<u64>,
		transform: LocalTransform,
	},
}

impl SymbolEdit {
	fn validate(&self) -> Result<(), String> {
		match self {
			Self::ConvertToSymbol { layer_ids, name, origin } => {
				required(name, "symbol name")?;
				if !origin.iter().all(|v| v.is_finite()) {
					return Err("Expected a finite symbol origin".into());
				}
				let mut seen = BTreeSet::new();
				if layer_ids.is_empty() || layer_ids.iter().any(|id| !seen.insert(id)) {
					return Err("Supply distinct selected layers".into());
				}
				layer_ids.iter().copied().try_for_each(validate_layer)
			}
			Self::DuplicateInstance { transform, .. } => validate_transform(*transform),
			Self::PlaceInstance { parent_layer_id, transform, .. } => {
				if let Some(id) = parent_layer_id {
					validate_layer(*id)?;
				}
				validate_transform(*transform)
			}
		}
	}
}

/// Slots belong to definitions. Exposure ranges and marker times are local to a clip, in ticks.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", rename_all_fields = "camelCase", deny_unknown_fields)]
pub enum TimelineEdit {
	CreateClip {
		definition_id: DefinitionId,
		clip_id: ClipId,
		name: String,
		duration: NonZeroU32,
	},
	DeleteClip {
		clip_id: ClipId,
	},
	CreateSlot {
		definition_id: DefinitionId,
		slot: String,
		joint: Option<String>,
	},
	DeleteSlot {
		definition_id: DefinitionId,
		slot: String,
	},
	/// Replace [start, end), trimming overlaps. Explicit null hides the slot.
	SetExposure {
		clip_id: ClipId,
		exposure: Exposure,
	},
	/// Remove the exact span and restore fallback to the default attachment.
	RemoveExposure {
		clip_id: ClipId,
		slot: String,
		start: Tick,
		end: Tick,
	},
	CreateMarker {
		clip_id: ClipId,
		marker: Marker,
	},
	/// Original vector index at the locked revision, even when the panel sorts by time.
	DeleteMarker {
		clip_id: ClipId,
		source_index: usize,
	},
}

impl TimelineEdit {
	fn validate(&self) -> Result<(), String> {
		match self {
			Self::CreateClip { name, .. } => required(name, "clip name"),
			Self::CreateSlot { slot, joint, .. } => {
				required(slot, "slot")?;
				if let Some(joint) = joint {
					required(joint, "joint")?;
				}
				Ok(())
			}
			Self::DeleteSlot { slot, .. } => required(slot, "slot"),
			Self::SetExposure { exposure, .. } => {
				if let Some(attachment) = &exposure.attachment {
					required(attachment, "attachment")?;
				}
				validate_span(&exposure.slot, exposure.start, exposure.end)
			}
			Self::RemoveExposure { slot, start, end, .. } => validate_span(slot, *start, *end),
			Self::CreateMarker { marker, .. } => required(&marker.name, "marker name"),
			Self::DeleteClip { .. } | Self::DeleteMarker { .. } => Ok(()),
		}
	}
}

fn validate_span(slot: &str, start: Tick, end: Tick) -> Result<(), String> {
	required(slot, "slot")?;
	if start >= end {
		return Err("Expected start < end for an exposure".into());
	}
	Ok(())
}

fn required(value: &str, field: &str) -> Result<(), String> {
	if value.trim().is_empty() {
		return Err(format!("Supply a nonempty {field}"));
	}
	Ok(())
}

fn validate_layer(id: u64) -> Result<(), String> {
	if id == 0 || id == u64::MAX {
		return Err("Expected a document layer ID".into());
	}
	Ok(())
}

fn validate_transform(transform: LocalTransform) -> Result<(), String> {
	let determinant = transform.scale[0] * transform.scale[1];
	if !transform.rotation.is_finite() || !transform.translation.into_iter().all(f64::is_finite) || !determinant.is_finite() || determinant == 0. {
		return Err("Expected a finite, invertible local transform".into());
	}
	Ok(())
}

#[cfg(test)]
mod tests;
