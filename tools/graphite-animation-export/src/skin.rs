use crate::Result;
use animation_asset::{Attachment, Influence, Joint, Morph, PointOffset, Segment, Skin};
use animation_player::DVec2;
use serde::Deserialize;
use std::collections::HashMap;

/// Linear two-joint blend across a band in attachment space.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Bend {
	joints: [String; 2],
	from: [f64; 2],
	to: [f64; 2],
	inverse_bind: Vec<[f64; 6]>,
}

struct Band {
	joints: [u32; 2],
	start: DVec2,
	gradient: DVec2,
}

// De Casteljau is linear in its inputs. Apply each midpoint operation to the sparse morph deltas as well.
struct Pool<'a> {
	points: &'a mut Vec<[f64; 2]>,
	morphs: &'a mut [Morph],
	deltas: Vec<HashMap<usize, DVec2>>,
}

impl Pool<'_> {
	fn midpoint(&mut self, a: u32, b: u32) -> Result<u32> {
		let index = u32::try_from(self.points.len())?;
		let a = a as usize;
		let b = b as usize;
		let mid = (DVec2::from(self.points[a]) + DVec2::from(self.points[b])) * 0.5;
		self.points.push(mid.to_array());
		for (morph, offsets) in self.morphs.iter_mut().zip(&mut self.deltas) {
			let delta = (offsets.get(&a).copied().unwrap_or_default() + offsets.get(&b).copied().unwrap_or_default()) * 0.5;
			if delta != DVec2::ZERO {
				offsets.insert(index as usize, delta);
				morph.offsets.push(PointOffset {
					point: index as usize,
					delta: delta.to_array(),
				});
			}
		}
		Ok(index)
	}

	fn halve(&mut self, from: u32, segment: Segment) -> Result<[Segment; 2]> {
		use Segment::*;
		Ok(match segment {
			Line { to } => [Line { to: self.midpoint(from, to)? }, segment],
			Quadratic { control, to } => {
				let left = self.midpoint(from, control)?;
				let right = self.midpoint(control, to)?;
				[
					Quadratic {
						control: left,
						to: self.midpoint(left, right)?,
					},
					Quadratic { control: right, to },
				]
			}
			Cubic { control1, control2, to } => {
				let a = self.midpoint(from, control1)?;
				let b = self.midpoint(control1, control2)?;
				let c = self.midpoint(control2, to)?;
				let d = self.midpoint(a, b)?;
				let e = self.midpoint(b, c)?;
				[
					Cubic {
						control1: a,
						control2: d,
						to: self.midpoint(d, e)?,
					},
					Cubic { control1: e, control2: c, to },
				]
			}
		})
	}
}

impl Bend {
	pub fn bake(self, joints: &[Joint], art: &mut Attachment) -> Result<()> {
		let index = |name: &str| joints.iter().position(|j| j.id == name).map(|i| i as u32).ok_or_else(|| format!("unknown bend joint '{name}'"));
		let start = DVec2::from(self.from);
		let axis = DVec2::from(self.to) - start;
		if self.joints[0] == self.joints[1] || !axis.length_squared().is_normal() {
			return Err("a bend requires two distinct joints and a finite, nonempty band".into());
		}
		let band = Band {
			joints: [index(&self.joints[0])?, index(&self.joints[1])?],
			start,
			gradient: axis / axis.length_squared(),
		};
		let mut deltas = Vec::new();
		for morph in &art.morphs {
			if morph.offsets.iter().any(|o| o.point >= art.points.len()) {
				return Err(format!("{}: unknown source morph point", morph.name).into());
			}
			deltas.push(morph.offsets.iter().map(|o| (o.point, DVec2::from(o.delta))).collect());
		}
		let mut pool = Pool {
			points: &mut art.points,
			morphs: &mut art.morphs,
			deltas,
		};
		for (p, path) in art.paths.iter_mut().enumerate() {
			for (c, contour) in path.contours.iter_mut().enumerate() {
				let mut from = contour.start;
				let mut knots = Vec::new();
				for segment in std::mem::take(&mut contour.segments) {
					let first = contour.segments.len();
					let mut ends = Vec::new();
					band.split(&mut pool, from, segment, [0., 1.], &mut contour.segments, &mut ends)?;
					knots.push((first, ends));
					from = segment.end();
				}
				for socket in art.surface_sockets.iter_mut().filter(|s| s.path as usize == p && s.contour as usize == c) {
					let (first, ends) = knots.get(socket.segment as usize).ok_or("invalid source socket segment")?;
					let i = ends.partition_point(|&end| end < socket.t);
					let end = ends.get(i).ok_or("invalid source socket parameter")?;
					let start = if i == 0 { 0. } else { ends[i - 1] };
					socket.segment = u32::try_from(first + i)?;
					socket.t = (socket.t - start) / (end - start);
				}
			}
		}
		art.skin = Some(Skin {
			inverse_bind: self.inverse_bind,
			weights: band.weights(&art.points),
		});
		if let Some(mesh) = &mut art.mesh
			&& mesh.weights.is_empty()
		{
			mesh.weights = band.weights(&mesh.vertices);
		}
		Ok(())
	}
}

impl Band {
	fn project(&self, point: [f64; 2]) -> f64 {
		(DVec2::from(point) - self.start).dot(self.gradient)
	}

	fn weights(&self, points: &[[f64; 2]]) -> Vec<Vec<Influence>> {
		points
			.iter()
			.map(|&p| {
				let weight = self.project(p).clamp(0., 1.);
				self.joints
					.into_iter()
					.zip([1. - weight, weight])
					.filter(|(_, w)| *w > 0.)
					.map(|(joint, weight)| Influence { joint, weight })
					.collect()
			})
			.collect()
	}

	// The control hull bounds the entire curve. Subdivide until each piece spans at most 1/8 of the band, up to 12 levels.
	fn split(&self, pool: &mut Pool, from: u32, segment: Segment, [start, end]: [f64; 2], out: &mut Vec<Segment>, ends: &mut Vec<f64>) -> Result<()> {
		let mut low = self.project(pool.points[from as usize]);
		let mut high = low;
		let mut include = |i: u32| {
			let t = self.project(pool.points[i as usize]);
			low = low.min(t);
			high = high.max(t);
		};
		include(segment.end());
		match segment {
			Segment::Cubic { control1, control2, .. } => {
				include(control1);
				include(control2);
			}
			Segment::Quadratic { control, .. } => include(control),
			Segment::Line { .. } => (),
		}
		if high > 0. && low < 1. && high - low > 0.125 && end - start > 1. / 4096. {
			let [left, right] = pool.halve(from, segment)?;
			let mid = (start + end) * 0.5;
			self.split(pool, from, left, [start, mid], out, ends)?;
			self.split(pool, left.end(), right, [mid, end], out, ends)?;
		} else {
			out.push(segment);
			ends.push(end);
		}
		Ok(())
	}
}
