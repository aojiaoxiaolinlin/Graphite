//! Optional v1 authoring fields. All lengths and key times share the document timebase.

use super::{Animation, Clip, ClipId, DefinitionId, InstanceId, LocalTransform, Tick};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::hash::{Hash, Hasher};

mod hash;
mod skin;
pub use skin::*;
#[cfg(test)]
mod tests;
mod validate;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Rig {
	pub parameters: BTreeMap<String, Parameter>,
	pub joints: Vec<Joint>,
	/// Named terminal transforms, indexed by their joint ID. A surface binding additionally
	/// describes the source curve, before deformation and adaptive subdivision.
	#[serde(skip_serializing_if = "BTreeMap::is_empty")]
	pub sockets: BTreeMap<String, Option<SurfaceSocket>>,
	/// Drawing order, including slots with no visible attachment.
	pub slots: Vec<Slot>,
	#[serde(rename = "twoBoneIk", skip_serializing_if = "Vec::is_empty")]
	pub two_bone_ik: Vec<TwoBoneIk>,
	/// Skin name → slot ID → attachment in that slot. Missing entries inherit the original drawing.
	#[serde(skip_serializing_if = "BTreeMap::is_empty")]
	pub skins: BTreeMap<String, BTreeMap<String, String>>,
	/// Applied in order over the instance's base pose, with later layers taking precedence.
	#[serde(skip_serializing_if = "Vec::is_empty")]
	pub layers: Vec<MotionLayer>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SurfaceSocket {
	pub slot: String,
	pub attachment: String,
	pub path: u32,
	pub contour: u32,
	pub segment: u32,
	pub t: f64,
}

impl Rig {
	pub(super) fn is_empty(&self) -> bool {
		self.parameters.is_empty() && self.joints.is_empty() && self.sockets.is_empty() && self.slots.is_empty() && !self.has_advanced_bindings()
	}

	/// The exporter emits the G2DA v1 advanced rig block only for assets using these bindings.
	pub fn has_advanced_bindings(&self) -> bool {
		!self.two_bone_ik.is_empty() || !self.skins.is_empty() || !self.layers.is_empty()
	}
}

/// Two consecutive bones. The tip is the end effector, with the bend measured in Y-down definition space.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TwoBoneIk {
	pub root: String,
	pub mid: String,
	pub tip: String,
	pub clockwise: bool,
	pub target: IkTarget,
	/// Fraction of the shortest local rotation from the blended pose to the IK solution.
	#[serde(default = "normal_rate")]
	pub weight: f64,
}

/// Names of live scalar parameters in definition-local design units. Instance overrides use the existing ranges.
#[derive(Debug, Clone, PartialEq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IkTarget {
	pub x: String,
	pub y: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MotionLayer {
	pub id: String,
	pub clip_id: ClipId,
	/// Explicit joint IDs. A weight of 0 preserves the previous pose, 1 replaces all masked joints.
	pub mask: Vec<String>,
	pub weight: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", deny_unknown_fields)]
pub enum Parameter {
	Scalar { default: f64, range: Option<[f64; 2]> },
	Bool { default: bool },
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ParameterValue {
	Scalar(f64),
	Bool(bool),
}

impl Parameter {
	pub fn default_value(self) -> ParameterValue {
		match self {
			Self::Scalar { default, .. } => ParameterValue::Scalar(default),
			Self::Bool { default } => ParameterValue::Bool(default),
		}
	}

	pub fn accepts(self, value: ParameterValue) -> bool {
		match (self, value) {
			(Self::Scalar { range, .. }, ParameterValue::Scalar(v)) => v.is_finite() && range.is_none_or(|[min, max]| min.is_finite() && max.is_finite() && (min..=max).contains(&v)),
			(Self::Bool { .. }, ParameterValue::Bool(_)) => true,
			_ => false,
		}
	}
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Joint {
	pub id: String,
	pub parent: Option<String>,
	#[serde(default)]
	pub rest: LocalTransform,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Slot {
	pub id: String,
	pub joint: Option<String>,
	pub default_attachment: Option<String>,
	/// Attachment name to editable layer ID. A null layer represents a logical drawing.
	pub attachments: BTreeMap<String, Option<u64>>,
	/// Keyed by attachment, since a replacement drawing can have entirely different topology.
	#[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
	pub deformations: BTreeMap<String, Deformation>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Overrides {
	pub parameters: BTreeMap<String, ParameterValue>,
	/// Root-relative paths distinguish two placements of the same nested definition.
	pub offsets: Vec<OffsetOverride>,
}

impl Overrides {
	pub(super) fn is_empty(&self) -> bool {
		self.parameters.is_empty() && self.offsets.is_empty()
	}
}

#[derive(Debug, Clone, PartialEq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OffsetOverride {
	pub path: Vec<InstanceId>,
	pub offset: i32,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Timeline {
	#[serde(skip_serializing_if = "Vec::is_empty")]
	pub samplers: Vec<Sampler>,
	#[serde(skip_serializing_if = "Vec::is_empty")]
	pub channels: Vec<Channel>,
	#[serde(skip_serializing_if = "Vec::is_empty")]
	pub exposures: Vec<Exposure>,
	#[serde(skip_serializing_if = "Vec::is_empty")]
	pub children: Vec<Child>,
	#[serde(skip_serializing_if = "Vec::is_empty")]
	pub markers: Vec<Marker>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Sampler {
	pub keys: Vec<Tick>,
	pub values: Vec<f64>,
	pub interpolation: Interpolation,
	/// Two normalized control points per cubic segment.
	#[serde(default, skip_serializing_if = "Vec::is_empty")]
	pub handles: Vec<[[f64; 2]; 2]>,
	pub time_channel: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Hash, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Interpolation {
	Hold,
	Linear,
	CubicBezier,
}

#[derive(Debug, Clone, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Channel {
	pub source: Source,
	pub target: Target,
	pub scale_by: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Source {
	Sampler(usize),
	Parameter(String),
}

#[derive(Debug, Clone, PartialEq, Hash, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum Target {
	Joint { joint: String, property: Property },
	Instance { instance: InstanceId, property: Property },
	Parameter { instance: InstanceId, name: String },
	Morph { slot: String, name: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Hash, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Property {
	X,
	Y,
	Rotation,
	ScaleX,
	ScaleY,
}

#[derive(Debug, Clone, PartialEq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Exposure {
	pub slot: String,
	pub start: Tick,
	pub end: Tick,
	/// Explicit null hides the slot. Omitting the field is an error.
	#[serde(deserialize_with = "Option::deserialize")]
	pub attachment: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Child {
	pub instance: InstanceId,
	pub clip: ClipId,
	pub joint: Option<String>,
	#[serde(default)]
	pub start: Tick,
	pub end: Option<Tick>,
	#[serde(default)]
	pub offset: i32,
	#[serde(default = "normal_rate")]
	pub rate: f64,
	#[serde(default)]
	pub mode: Mode,
	pub time_channel: Option<String>,
}

fn normal_rate() -> f64 {
	1.
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Hash, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
	#[default]
	Once,
	Loop,
	Fixed,
}

#[derive(Debug, Clone, PartialEq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Marker {
	pub time: Tick,
	pub name: String,
}

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum TimelineError {
	#[error("Missing or incompatible {kind}: {id}")]
	Reference { kind: &'static str, id: String },
	#[error("Empty or duplicate {kind}: {id}")]
	Duplicate { kind: &'static str, id: String },
	#[error("Joint cycle in definition {0:?}")]
	JointCycle(DefinitionId),
	#[error("Invalid transform for {0}")]
	Transform(String),
	#[error("Invalid parameter: {0}")]
	Parameter(String),
	#[error("Invalid IK weight for tip {0}")]
	IkWeight(String),
	#[error("Invalid blend weight for motion layer {0}")]
	LayerWeight(String),
	#[error("Invalid sampler {1} in {0:?}")]
	Sampler(ClipId, usize),
	#[error("Invalid or overlapping exposure in {clip:?} for {slot}: [{start}, {end})")]
	Exposure { clip: ClipId, slot: String, start: Tick, end: Tick },
	#[error("Invalid child mapping in {0:?} for {1:?}")]
	Mapping(ClipId, InstanceId),
	#[error("Invalid marker {1} in {0:?}")]
	Marker(ClipId, String),
	#[error("Invalid {kind} for attachment '{attachment}'")]
	Deformation { attachment: String, kind: &'static str },
}

impl TimelineError {
	pub fn reference(kind: &'static str, id: impl ToString) -> Self {
		Self::Reference { kind, id: id.to_string() }
	}
}
