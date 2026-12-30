//! One de Casteljau subdivision for editor poses, embedded exports and manifest bends.
use super::{Bend, Influence, PointOffset};
use std::collections::HashMap;

impl Bend {
	fn axis(self) -> ([f64; 2], f64) {
		let x = self.to[0] - self.from[0];
		let y = self.to[1] - self.from[1];
		([x, y], x * x + y * y)
	}

	pub fn valid(self, joint_count: usize) -> bool {
		self.joints[0] != self.joints[1] && self.joints.iter().all(|&i| (i as usize) < joint_count) && self.axis().1.is_normal()
	}

	fn project(self, point: [f64; 2]) -> f64 {
		let ([x, y], length_squared) = self.axis();
		(point[0] - self.from[0]) * (x / length_squared) + (point[1] - self.from[1]) * (y / length_squared)
	}

	pub fn influences(self, point: [f64; 2]) -> impl Iterator<Item = Influence> {
		let t = self.project(point).clamp(0., 1.);
		let weight = if self.smooth { t * t * (3. - 2. * t) } else { t };
		self.joints
			.into_iter()
			.zip([1. - weight, weight])
			.filter(|(_, w)| *w > 0.)
			.map(|(joint, weight)| Influence { joint, weight })
	}
}

fn average([ax, ay]: [f64; 2], [bx, by]: [f64; 2]) -> [f64; 2] {
	[(ax + bx) * 0.5, (ay + by) * 0.5]
}

/// Each appended point remembers its parents so sparse morphs follow exactly the same splits.
pub struct BendPool<'a> {
	bend: Bend,
	points: &'a mut Vec<[f64; 2]>,
	parents: Vec<(u32, u32)>,
}

impl<'a> BendPool<'a> {
	pub fn new(bend: Bend, points: &'a mut Vec<[f64; 2]>) -> Self {
		Self { bend, points, parents: Vec::new() }
	}

	pub fn new_offsets(&self, source: impl Iterator<Item = PointOffset>) -> Vec<PointOffset> {
		let mut offsets: HashMap<_, _> = source.map(|o| (o.point, o.delta)).collect();
		let mut added = Vec::new();
		let first = self.points.len() - self.parents.len();
		for (i, &(a, b)) in self.parents.iter().enumerate() {
			let delta = average(offsets.get(&a).copied().unwrap_or_default(), offsets.get(&b).copied().unwrap_or_default());
			if delta != [0.; 2] {
				let point = (first + i) as u32;
				offsets.insert(point, delta);
				added.push(PointOffset { point, delta });
			}
		}
		added
	}

	/// Input contains both endpoints and zero to two handles. Emit each piece without its
	/// starting anchor, with the original end parameter for surface attachment remapping.
	pub fn split(&mut self, curve: &[u32], mut emit: impl FnMut(&[u32], f64)) -> Result<(), &'static str> {
		if !(2..=4).contains(&curve.len()) || curve.iter().any(|&i| i as usize >= self.points.len()) {
			return Err("invalid bend segment");
		}
		self.subdivide(curve, 0., 1., &mut emit)
	}

	fn subdivide(&mut self, curve: &[u32], start: f64, end: f64, emit: &mut impl FnMut(&[u32], f64)) -> Result<(), &'static str> {
		let mut low = f64::INFINITY;
		let mut high = f64::NEG_INFINITY;
		for &i in curve {
			let t = self.bend.project(self.points[i as usize]);
			low = low.min(t);
			high = high.max(t);
		}
		// The control hull bounds the entire curve. Keep rigid spans intact and bound recursion to 12 levels.
		if high <= 0. || low >= 1. || high - low <= 0.125 || end - start <= 1. / 4096. {
			emit(&curve[1..], end);
			return Ok(());
		}
		let degree = curve.len() - 1;
		let mut left = [0; 4];
		let mut right = [0; 4];
		right[..curve.len()].copy_from_slice(curve);
		left[0] = curve[0];
		for depth in 1..=degree {
			for i in 0..=degree - depth {
				let (a, b) = (right[i], right[i + 1]);
				right[i] = u32::try_from(self.points.len()).map_err(|_| "too many bend points")?;
				self.points.push(average(self.points[a as usize], self.points[b as usize]));
				self.parents.push((a, b));
			}
			left[depth] = right[0];
		}
		let mid = (start + end) * 0.5;
		self.subdivide(&left[..curve.len()], start, mid, emit)?;
		self.subdivide(&right[..curve.len()], mid, end, emit)
	}
}
