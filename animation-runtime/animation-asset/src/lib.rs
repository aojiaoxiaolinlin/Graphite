//! Versioned interchange data. Decoding preserves source order. The player checks references.

mod binary;
mod geometry;

pub use binary::{Binary, BinaryError, Precision};
pub use geometry::*;

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const VERSION: u32 = 1;
pub type Tick = u32;
pub type Id = String;

/// A container codec produces the same model as the readable reference encoding.
pub trait AssetCodec {
	type Error;
	fn decode(bytes: &[u8]) -> Result<Asset, Self::Error>;
	fn encode(asset: &Asset) -> Result<Vec<u8>, Self::Error>;
}

pub struct Json;

impl AssetCodec for Json {
	type Error = serde_json::Error;

	fn decode(bytes: &[u8]) -> Result<Asset, Self::Error> {
		serde_json::from_slice(bytes)
	}

	fn encode(asset: &Asset) -> Result<Vec<u8>, Self::Error> {
		serde_json::to_vec_pretty(asset)
	}
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Asset {
	pub version: u32,
	pub ticks_per_second: u32,
	pub root: Id,
	pub definitions: Vec<Definition>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Definition {
	pub id: Id,
	#[serde(default, skip_serializing_if = "Rig::is_empty")]
	pub rig: Rig,
	#[serde(default)]
	pub parameters: Vec<Parameter>,
	#[serde(default)]
	pub joints: Vec<Joint>,
	#[serde(default)]
	pub sockets: Vec<Socket>,
	#[serde(default)]
	pub slots: Vec<Slot>,
	#[serde(default)]
	pub instances: Vec<Instance>,
	pub clips: Vec<Clip>,
}

/// Additional bindings are stored in a separate G2DA block, in definition order.
#[derive(Debug, Default, Serialize, Deserialize, borsh::BorshSerialize, borsh::BorshDeserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct Rig {
	pub two_bone_ik: Vec<TwoBoneIk>,
	pub skins: BTreeMap<Id, BTreeMap<Id, Id>>,
	pub layers: Vec<MotionLayer>,
}

impl Rig {
	pub fn is_empty(&self) -> bool {
		self.two_bone_ik.is_empty() && self.skins.is_empty() && self.layers.is_empty()
	}
}

#[derive(Debug, Serialize, Deserialize, borsh::BorshSerialize, borsh::BorshDeserialize)]
#[serde(deny_unknown_fields)]
pub struct TwoBoneIk {
	pub root: Id,
	pub mid: Id,
	pub tip: Id,
	pub clockwise: bool,
	pub target: IkTarget,
	#[serde(default = "normal_rate")]
	pub weight: f64,
}

#[derive(Debug, Serialize, Deserialize, borsh::BorshSerialize, borsh::BorshDeserialize)]
#[serde(deny_unknown_fields)]
pub struct IkTarget {
	pub x: Id,
	pub y: Id,
}

#[derive(Debug, Serialize, Deserialize, borsh::BorshSerialize, borsh::BorshDeserialize)]
#[serde(deny_unknown_fields)]
pub struct MotionLayer {
	pub id: Id,
	pub clip: Id,
	pub mask: Vec<Id>,
	pub weight: f64,
}

#[derive(Debug, Serialize, Deserialize, borsh::BorshSerialize, borsh::BorshDeserialize)]
#[serde(deny_unknown_fields)]
pub struct Parameter {
	pub name: Id,
	#[serde(rename = "type")]
	pub kind: ParameterType,
	pub default: Value,
	pub range: Option<[f64; 2]>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, borsh::BorshSerialize, borsh::BorshDeserialize)]
#[serde(rename_all = "snake_case")]
pub enum ParameterType {
	Scalar,
	Bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, borsh::BorshSerialize, borsh::BorshDeserialize)]
#[serde(untagged)]
pub enum Value {
	Scalar(f64),
	Bool(bool),
}

impl Parameter {
	pub fn accepts(&self, value: Value) -> bool {
		match (self.kind, value) {
			(ParameterType::Scalar, Value::Scalar(value)) => value.is_finite() && self.range.is_none_or(|[min, max]| min.is_finite() && max.is_finite() && (min..=max).contains(&value)),
			(ParameterType::Bool, Value::Bool(_)) => self.range.is_none(),
			_ => false,
		}
	}
}

fn unit_scale() -> [f64; 2] {
	[1., 1.]
}

/// Local TRS in design units, with positive clockwise angles in radians (Y down).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, borsh::BorshSerialize, borsh::BorshDeserialize)]
#[serde(deny_unknown_fields)]
pub struct Transform {
	#[serde(default)]
	pub translation: [f64; 2],
	#[serde(default)]
	pub rotation: f64,
	#[serde(default = "unit_scale")]
	pub scale: [f64; 2],
}

impl Default for Transform {
	fn default() -> Self {
		Self {
			translation: [0.; 2],
			rotation: 0.,
			scale: unit_scale(),
		}
	}
}

#[derive(Debug, Serialize, Deserialize, borsh::BorshSerialize, borsh::BorshDeserialize)]
#[serde(deny_unknown_fields)]
pub struct Joint {
	pub id: Id,
	pub parent: Option<Id>,
	#[serde(default)]
	pub rest: Transform,
}

#[derive(Debug, Serialize, Deserialize, borsh::BorshSerialize, borsh::BorshDeserialize)]
#[serde(deny_unknown_fields)]
pub struct Socket {
	pub id: Id,
	pub joint: Id,
	#[serde(default)]
	pub local: Transform,
}

#[derive(Debug, Serialize, Deserialize, borsh::BorshSerialize, borsh::BorshDeserialize)]
#[serde(deny_unknown_fields)]
pub struct Instance {
	pub id: Id,
	pub definition: Id,
	/// A joint or socket in the enclosing definition. Omit for its origin.
	pub parent: Option<Id>,
	#[serde(default)]
	pub local: Transform,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Slot {
	pub id: Id,
	pub joint: Option<Id>,
	#[serde(default)]
	pub local: Transform,
	pub default_attachment: Option<Id>,
	pub attachments: Vec<Attachment>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Attachment {
	pub id: Id,
	#[serde(default)]
	pub points: Vec<[f64; 2]>,
	#[serde(default)]
	pub morphs: Vec<Morph>,
	#[serde(default, skip_serializing_if = "Vec::is_empty")]
	pub paths: Vec<Path>,
	#[serde(default, skip_serializing_if = "Vec::is_empty")]
	pub surface_sockets: Vec<SurfaceSocket>,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub skin: Option<Skin>,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub mesh: Option<MeshCache>,
}

/// Attachments in one slot may use the same weight with different point pools.
#[derive(Debug, Serialize, Deserialize, borsh::BorshSerialize, borsh::BorshDeserialize)]
#[serde(deny_unknown_fields)]
pub struct Morph {
	pub name: Id,
	pub offsets: Vec<PointOffset>,
}

#[derive(Debug, Serialize, Deserialize, borsh::BorshSerialize, borsh::BorshDeserialize)]
#[serde(deny_unknown_fields)]
pub struct PointOffset {
	pub point: usize,
	pub delta: [f64; 2],
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Clip {
	pub name: Id,
	pub duration: Tick,
	#[serde(default)]
	pub samplers: Vec<Sampler>,
	#[serde(default)]
	pub channels: Vec<Channel>,
	#[serde(default)]
	pub exposures: Vec<Exposure>,
	#[serde(default)]
	pub children: Vec<Child>,
	#[serde(default)]
	pub markers: Vec<Marker>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Sampler {
	/// The reserved word "time" or a scalar parameter name.
	pub input: String,
	pub time_channel: Option<Id>,
	pub keys: Vec<Key>,
	pub values: Vec<f64>,
	pub interpolation: Interpolation,
	/// Two control points per segment, in normalized input and output coordinates.
	#[serde(default)]
	pub handles: Vec<[[f64; 2]; 2]>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Key {
	Tick(Tick),
	Scalar(f64),
}

impl Key {
	pub fn value(&self) -> f64 {
		match self {
			Self::Tick(tick) => f64::from(*tick),
			Self::Scalar(value) => *value,
		}
	}
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, borsh::BorshSerialize, borsh::BorshDeserialize)]
#[serde(rename_all = "snake_case")]
pub enum Interpolation {
	Hold,
	Linear,
	CubicBezier,
}

#[derive(Debug, Serialize, Deserialize, borsh::BorshSerialize, borsh::BorshDeserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Channel {
	pub sampler: Option<usize>,
	/// Direct binding, mutually exclusive with a sampler.
	pub parameter: Option<Id>,
	pub target: Id,
	pub property: Id,
	pub scale_by: Option<Id>,
}

#[derive(Debug, Serialize, Deserialize, borsh::BorshSerialize, borsh::BorshDeserialize)]
#[serde(deny_unknown_fields)]
pub struct Exposure {
	pub slot: Id,
	pub start: Tick,
	pub end: Tick,
	/// Explicit null hides the slot. A missing field is a decoding error.
	#[serde(deserialize_with = "Option::deserialize")]
	pub attachment: Option<Id>,
}

fn normal_rate() -> f64 {
	1.
}

#[derive(Debug, Serialize, Deserialize, borsh::BorshSerialize, borsh::BorshDeserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Child {
	pub instance: Id,
	pub clip: Id,
	#[serde(default)]
	pub start: Tick,
	pub end: Option<Tick>,
	#[serde(default)]
	pub offset: i32,
	#[serde(default = "normal_rate")]
	pub rate: f64,
	#[serde(default)]
	pub mode: Mode,
	pub time_channel: Option<Id>,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, borsh::BorshSerialize, borsh::BorshDeserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
	#[default]
	Once,
	Loop,
	Fixed,
}

#[derive(Debug, Serialize, Deserialize, borsh::BorshSerialize, borsh::BorshDeserialize)]
#[serde(deny_unknown_fields)]
pub struct Marker {
	pub time: Tick,
	pub name: Id,
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn exposure_requires_an_explicit_attachment_even_when_blank() {
		let blank = r#"{"slot":"arm","start":0,"end":1,"attachment":null}"#;
		assert_eq!(serde_json::from_str::<Exposure>(blank).unwrap().attachment, None);
		let missing = r#"{"slot":"arm","start":0,"end":1}"#;
		assert!(serde_json::from_str::<Exposure>(missing).is_err());
	}

	#[test]
	fn clip_rejects_unknown_fields() {
		let script = r#"{"name":"idle","duration":1,"script":"ignored?"}"#;
		assert!(serde_json::from_str::<Clip>(script).is_err());
	}
}
