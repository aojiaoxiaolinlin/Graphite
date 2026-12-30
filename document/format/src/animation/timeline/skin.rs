//! Indices refer to the editable point pool (including handles) and the rig's joint order.
//! Subdivision adds derived points only to the sampled/exported copy.
use super::TimelineError;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

mod split;
pub use split::BendPool;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Deformation {
	/// Check sparse indices even when the document graph isn't loaded.
	pub point_count: u32,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub skin: Option<Skin>,
	#[serde(default, skip_serializing_if = "Vec::is_empty")]
	pub morphs: Vec<Morph>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Morph {
	pub name: String,
	pub offsets: Vec<PointOffset>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PointOffset {
	pub point: u32,
	pub delta: [f64; 2],
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Skin {
	/// Attachment to joint space, affine columns [xx, xy, yx, yy, tx, ty].
	pub inverse_bind: Vec<[f64; 6]>,
	/// Explicit rows and a continuous bend field are mutually exclusive.
	#[serde(default, skip_serializing_if = "Vec::is_empty")]
	pub weights: Vec<Vec<Influence>>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub bend: Option<Bend>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub mesh: Option<SkinMesh>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Influence {
	pub joint: u32,
	pub weight: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Bend {
	pub joints: [u32; 2],
	pub from: [f64; 2],
	pub to: [f64; 2],
	/// Smoothstep eases into rigid ends. The manifest's original linear ramp is the default.
	#[serde(default)]
	pub smooth: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SkinMesh {
	pub vertices: Vec<[f64; 2]>,
	/// One group of triangles per path. The exporter checks the evaluated fill groups.
	pub triangles: Vec<Vec<[u32; 3]>>,
	/// One row per vertex. Omit for a bend to evaluate the same field on the mesh.
	#[serde(default, skip_serializing_if = "Vec::is_empty")]
	pub weights: Vec<Vec<Influence>>,
	pub scale_range: [f64; 2],
	#[serde(default, skip_serializing_if = "Vec::is_empty")]
	pub pose_ranges: Vec<PoseRange>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PoseRange {
	pub joint: u32,
	pub rotation: [f64; 2],
}

fn valid_rows(rows: &[Vec<Influence>], count: usize, joints: usize) -> bool {
	let mut seen = vec![None; joints];
	rows.len() == count
		&& rows.iter().enumerate().all(|(index, row)| {
			let mut sum = 0.;
			for influence in row {
				let Some(last) = seen.get_mut(influence.joint as usize) else { return false };
				if last.replace(index) == Some(index) || !influence.weight.is_finite() || influence.weight < 0. {
					return false;
				}
				sum += influence.weight;
			}
			(sum - 1.).abs() <= 1e-6
		})
}

impl SkinMesh {
	fn valid(&self, joints: usize, bend: bool) -> bool {
		let range = |[low, high]: [f64; 2]| low.is_finite() && high.is_finite() && low <= high;
		let mut seen = BTreeSet::new();
		if !range(self.scale_range)
			|| self.scale_range[0] <= 0.
			|| !self.pose_ranges.iter().all(|p| (p.joint as usize) < joints && seen.insert(p.joint) && range(p.rotation))
			|| !(bend && self.weights.is_empty() || valid_rows(&self.weights, self.vertices.len(), joints))
			|| !self.vertices.iter().flatten().all(|v| v.is_finite())
			|| self.triangles.iter().all(Vec::is_empty)
		{
			return false;
		}
		self.triangles.iter().flatten().all(|triangle| {
			let [Some([ax, ay]), Some([bx, by]), Some([cx, cy])] = triangle.map(|i| self.vertices.get(i as usize).copied()) else {
				return false;
			};
			let area = (bx - ax) * (cy - ay) - (by - ay) * (cx - ax);
			area.is_finite() && area != 0.
		})
	}
}

impl Deformation {
	pub fn check_point_count(&self, id: &str, count: usize) -> Result<(), TimelineError> {
		if count != self.point_count as usize {
			return Err(TimelineError::Deformation {
				attachment: id.into(),
				kind: "source point count",
			});
		}
		Ok(())
	}

	pub(super) fn validate(&self, id: &str, joints: usize) -> Result<(), TimelineError> {
		let invalid = |kind| TimelineError::Deformation { attachment: id.into(), kind };
		if self.point_count == 0 || (self.skin.is_none() && self.morphs.is_empty()) {
			return Err(invalid("empty deformation"));
		}
		let mut names = BTreeSet::new();
		for morph in &self.morphs {
			let mut seen = BTreeSet::new();
			if morph.name.trim().is_empty() || !names.insert(&morph.name) {
				return Err(invalid("morph name"));
			}
			for offset in &morph.offsets {
				if offset.point >= self.point_count || !seen.insert(offset.point) || !offset.delta.into_iter().all(f64::is_finite) {
					return Err(invalid("morph point or delta"));
				}
			}
		}
		let Some(skin) = &self.skin else { return Ok(()) };
		if skin.inverse_bind.len() != joints
			|| skin.inverse_bind.iter().any(|m| {
				let determinant = m[0] * m[3] - m[1] * m[2];
				!m.iter().all(|n| n.is_finite()) || !determinant.is_finite() || determinant == 0.
			}) {
			return Err(invalid("inverse bind matrix"));
		}
		if let Some(bend) = skin.bend {
			if !skin.weights.is_empty() || !bend.valid(joints) {
				return Err(invalid("bend"));
			}
		} else if !valid_rows(&skin.weights, self.point_count as usize, joints) {
			return Err(invalid("point weights"));
		}
		if skin.mesh.as_ref().is_some_and(|mesh| !mesh.valid(joints, skin.bend.is_some())) {
			return Err(invalid("skin mesh"));
		}
		Ok(())
	}
}
