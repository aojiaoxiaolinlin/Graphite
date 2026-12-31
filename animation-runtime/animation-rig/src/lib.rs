//! Stateless rig controls and two-bone math shared by authoring and playback.
use glam::{DAffine2, DVec2};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::f64::consts::PI;

/// Host overrides for one placement. Keys are authored layer IDs and IK tip IDs.
#[derive(Clone, Debug, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields, bound(deserialize = "V: Deserialize<'de>"))]
pub struct RigInputs<V> {
	pub skin: Option<String>,
	pub layers: BTreeMap<String, LayerInput<V>>,
	pub ik_weights: BTreeMap<String, f64>,
}

impl<V> Default for RigInputs<V> {
	fn default() -> Self {
		Self {
			skin: None,
			layers: BTreeMap::new(),
			ik_weights: BTreeMap::new(),
		}
	}
}

#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields, bound(deserialize = "V: Deserialize<'de>"))]
pub struct LayerInput<V> {
	/// Independent local time. Omit to follow the placement's base clip.
	pub tick: Option<f64>,
	pub looping: bool,
	pub weight: Option<f64>,
	pub parameters: BTreeMap<String, V>,
}

impl<V> LayerInput<V> {
	pub fn valid(&self) -> bool {
		self.tick.is_none_or(f64::is_finite) && self.weight.is_none_or(|weight| (0.0..=1.).contains(&weight))
	}
}

impl<V> Default for LayerInput<V> {
	fn default() -> Self {
		Self {
			tick: None,
			looping: false,
			weight: None,
			parameters: BTreeMap::new(),
		}
	}
}

/// Local pose after continuous channels and all masked layers have been mixed.
#[derive(Clone, Copy)]
pub struct Bone {
	pub translation: DVec2,
	pub rotation: f64,
	pub scale: DVec2,
}

/// Both the target and the root's parent transform are in definition space. A
/// mirrored placement therefore mirrors the entire result, including the bend.
pub fn solve_two_bone(parent: DAffine2, root: Bone, mid: Bone, tip: DVec2, target: DVec2, clockwise: bool, weight: f64) -> [f64; 2] {
	let fk = [root.rotation, mid.rotation];
	let determinant = parent.matrix2.determinant() * root.scale.x * root.scale.y;
	let first = mid.translation;
	let second = mid.scale * tip;
	// An animated scale or translation may collapse an otherwise valid chain.
	if weight == 0. || determinant == 0. || !determinant.is_finite() || second.length_squared() == 0. {
		return fk;
	}
	let direction = parent.inverse().transform_point2(target) - root.translation;
	let sign = if clockwise == (determinant > 0.) { 1. } else { -1. };
	let Some(axis) = first.try_normalize() else { return fk };
	let aligned = axis * second.length();
	let bend = if root.scale.x.abs() == root.scale.y.abs() {
		let distance = direction.length() / root.scale.x.abs();
		let cosine = (distance * distance - first.length_squared() - second.length_squared()) / (2. * first.length() * second.length());
		cosine.clamp(-1., 1.).acos()
	} else {
		elliptical_bend(root.scale * first, root.scale * aligned, root.scale * aligned.perp() * sign, direction.length_squared())
	};
	let mid_angle = first.to_angle() - second.to_angle() + sign * bend;
	let reach = root.scale * (first + DVec2::from_angle(sign * bend).rotate(aligned));
	let root_angle = if direction == DVec2::ZERO { root.rotation } else { direction.to_angle() - reach.to_angle() };
	let mix = |from: f64, to: f64| {
		let delta = to - from;
		let shortest = (delta + PI).rem_euclid(2. * PI) - PI;
		// At a full fold both arcs are equally short. Preserve the requested bend.
		from + weight * if shortest == -PI { PI.copysign(delta) } else { shortest }
	};
	[mix(root.rotation, root_angle), mix(mid.rotation, mid_angle)]
}

// With nonuniform scale, reach is |center + x cos(angle) + y sin(angle)|.
// Split the chosen half ellipse at all radial extrema (t = tan(angle/2))
// to find the first reachable bend, or clamp to the closest limiting radius.
fn elliptical_bend(center: DVec2, x: DVec2, y: DVec2, squared: f64) -> f64 {
	let a = center.dot(x);
	let b = center.dot(y);
	let c = y.length_squared() - x.length_squared();
	let d = x.dot(y);
	let mut roots = kurbo::common::solve_quartic(b + d, 2. * (c - a), -6. * d, -2. * (a + c), d - b);
	roots.sort_by(f64::total_cmp);
	let error = |angle: f64| (center + x * angle.cos() + y * angle.sin()).length_squared() - squared;
	let mut start = 0.;
	let mut closest = 0.;
	for end in roots.into_iter().filter(|t| *t > 0.).map(|t| 2. * t.atan()).chain([PI]) {
		if error(end).abs() < error(closest).abs() {
			closest = end;
		}
		let below = error(start) < 0.;
		if below != (error(end) < 0.) {
			let mut high = end;
			for _ in 0..52 {
				let middle = (start + high) * 0.5;
				if (error(middle) < 0.) == below {
					start = middle;
				} else {
					high = middle;
				}
			}
			return high;
		}
		start = end;
	}
	closest
}
