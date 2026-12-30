use crate::Id;
use borsh::{BorshDeserialize, BorshSerialize};
use serde::{Deserialize, Serialize};

/// All contours share one paint and fill operation. Colors are straight RGBA8.
#[derive(Debug, PartialEq, Serialize, Deserialize, BorshSerialize, BorshDeserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Path {
	pub contours: Vec<Contour>,
	#[serde(default)]
	pub fill_rule: FillRule,
	pub fill: Option<[u8; 4]>,
	pub stroke: Option<Stroke>,
}

#[derive(Debug, PartialEq, Default, Serialize, Deserialize, BorshSerialize, BorshDeserialize)]
#[serde(rename_all = "snake_case")]
pub enum FillRule {
	#[default]
	NonZero,
	EvenOdd,
}

#[derive(Debug, PartialEq, Serialize, Deserialize, BorshSerialize, BorshDeserialize)]
#[serde(deny_unknown_fields)]
pub struct Stroke {
	pub color: [u8; 4],
	pub width: f64,
}

#[derive(Debug, PartialEq, Serialize, Deserialize, BorshSerialize, BorshDeserialize)]
#[serde(deny_unknown_fields)]
pub struct Contour {
	pub start: u32,
	pub segments: Vec<Segment>,
	pub closed: bool,
	/// Authored rest winding in Y-down coordinates. Keep segment order under deformation.
	pub winding: Winding,
}

#[derive(Debug, PartialEq, Serialize, Deserialize, BorshSerialize, BorshDeserialize)]
#[serde(rename_all = "snake_case")]
pub enum Winding {
	Clockwise,
	Counterclockwise,
}

/// Each segment starts at the preceding endpoint, or the contour start.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, BorshSerialize, BorshDeserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Segment {
	Line { to: u32 },
	Quadratic { control: u32, to: u32 },
	Cubic { control1: u32, control2: u32, to: u32 },
}

impl Segment {
	pub fn end(self) -> u32 {
		match self {
			Self::Line { to } | Self::Quadratic { to, .. } | Self::Cubic { to, .. } => to,
		}
	}
}

#[derive(Debug, Serialize, Deserialize, BorshSerialize, BorshDeserialize)]
#[serde(deny_unknown_fields)]
pub struct SurfaceSocket {
	pub id: Id,
	pub path: u32,
	pub contour: u32,
	pub segment: u32,
	pub t: f64,
}

#[derive(Debug, Serialize, Deserialize, BorshSerialize, BorshDeserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Skin {
	/// Attachment-to-joint affine columns [xx, xy, yx, yy, tx, ty] in definition joint order.
	pub inverse_bind: Vec<[f64; 6]>,
	/// One sparse row per shared point, including control handles and pre-split knots.
	pub weights: Vec<Vec<Influence>>,
}

#[derive(Debug, Serialize, Deserialize, BorshSerialize, BorshDeserialize)]
#[serde(deny_unknown_fields)]
pub struct Influence {
	pub joint: u32,
	pub weight: f64,
}

#[derive(Debug, Serialize, Deserialize, BorshSerialize, BorshDeserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MeshCache {
	pub vertices: Vec<[f64; 2]>,
	/// Fill triangles grouped by path in drawing order, indexing the shared rest vertices.
	pub triangles: Vec<Vec<[u32; 3]>>,
	/// Uses the vector skin's inverse binds. Empty for rigid attachments.
	#[serde(default)]
	pub weights: Vec<Vec<Influence>>,
	/// Inclusive display pixels per local unit.
	pub scale_range: [f64; 2],
	#[serde(default)]
	pub pose_ranges: Vec<PoseRange>,
}

#[derive(Debug, Serialize, Deserialize, BorshSerialize, BorshDeserialize)]
#[serde(deny_unknown_fields)]
pub struct PoseRange {
	pub joint: u32,
	/// Inclusive absolute local angle bounds, in radians.
	pub rotation: [f64; 2],
}
