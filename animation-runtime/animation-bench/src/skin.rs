//! A closed sleeve. Both long edges run left to right in the point pool.
use animation_player::{DAffine2, DVec2, Frame};
use kurbo::{CubicBez, ParamCurve};
use lyon_tessellation::math::{Point, point};
use lyon_tessellation::{FillOptions, FillTessellator, VertexBuffers, geometry_builder::simple_builder};

pub const ANGLES: [u32; 5] = [0, 30, 60, 90, 120];
pub const SCALE: f64 = 9.6;
// Surface attachment 10 px past the pivot, between mesh vertices and cubic knots.
pub const PIN: f64 = 106. / 192.;

fn edges() -> [CubicBez; 2] {
	[
		CubicBez::new((-96., -12.), (-32., -12.), (32., -12.), (96., -12.)),
		CubicBez::new((-96., 12.), (-32., 28.), (32., 6.), (96., 12.)),
	]
}

#[derive(Clone, Copy)]
pub struct Bones {
	upper: DAffine2,
	lower: DAffine2,
}

impl Bones {
	pub fn bent(degrees: u32) -> Self {
		Self {
			upper: DAffine2::IDENTITY,
			lower: DAffine2::from_angle(f64::from(degrees).to_radians()),
		}
	}

	pub fn sampled(frame: &Frame) -> Self {
		let arm = frame.root().transform("arm").unwrap().world;
		let hand = frame.root().transform("hand").unwrap().world;
		// The bind-space origin is the hand joint. Both bones pivot there.
		Self {
			upper: DAffine2::from_mat2_translation(arm.matrix2, SCALE * hand.translation),
			lower: DAffine2::from_mat2_translation(hand.matrix2, SCALE * hand.translation),
		}
	}

	// Reference: evaluate the unmodified cubic first, then skin that material point.
	pub fn reference(self, side: usize, t: f64) -> DVec2 {
		Binding::new(edges()[side].eval(t)).deform(self)
	}
}

pub(super) struct Binding {
	pub(super) position: DVec2,
	pub(super) weight: f64,
}

impl Binding {
	fn new(p: kurbo::Point) -> Self {
		let u = ((p.x + 32.) / 64.).clamp(0., 1.);
		Self {
			position: DVec2::new(p.x, p.y),
			weight: u * u * (3. - 2. * u),
		}
	}

	fn deform(&self, bones: Bones) -> DVec2 {
		let a = bones.upper.transform_point2(self.position);
		let b = bones.lower.transform_point2(self.position);
		a.lerp(b, self.weight)
	}
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Method {
	Direct,
	Split,
	Mesh,
}

pub struct Sleeve {
	pub method: Method,
	pub(super) knots: Vec<f64>,
	pub(super) bindings: Vec<Binding>,
	pub(super) triangles: Vec<[u16; 3]>,
}

impl Sleeve {
	pub fn new(method: Method) -> Self {
		let knots = match method {
			Method::Direct => vec![0., 1.],
			// x(t) is linear. Subdivide only the non-rigid region [-32, 32].
			Method::Split => [0.].into_iter().chain((8..=16).map(|i| f64::from(i) / 24.)).chain([1.]).collect(),
			Method::Mesh => (0..=36).map(|i| f64::from(i) / 36.).collect(),
		};
		let mut bindings = Vec::new();
		for edge in edges() {
			bindings.push(Binding::new(edge.p0));
			for span in knots.windows(2) {
				let piece = edge.subsegment(span[0]..span[1]);
				if method != Method::Mesh {
					bindings.push(Binding::new(piece.p1));
					bindings.push(Binding::new(piece.p2));
				}
				bindings.push(Binding::new(piece.p3));
			}
		}
		let mut triangles = Vec::new();
		if method == Method::Mesh {
			let stride = knots.len() as u16;
			for i in 0..stride - 1 {
				let j = stride + i;
				triangles.extend([[i, i + 1, j], [j, i + 1, j + 1]]);
			}
		}
		Self { method, knots, bindings, triangles }
	}

	pub fn buffer(&self) -> Box<[Point]> {
		vec![Point::zero(); self.bindings.len()].into_boxed_slice()
	}

	pub fn skin(&self, bones: Bones, output: &mut [Point]) {
		assert_eq!(self.bindings.len(), output.len());
		for (binding, dest) in self.bindings.iter().zip(output) {
			let p = binding.deform(bones);
			*dest = point(p.x as f32, p.y as f32);
		}
	}

	pub fn eval(&self, output: &[Point], side: usize, t: f64) -> DVec2 {
		let start = side * (output.len() / 2);
		let i = self.knots.partition_point(|&k| k < t).saturating_sub(1);
		let u = (t - self.knots[i]) / (self.knots[i + 1] - self.knots[i]);
		let pos = |j: usize| {
			let p = output[start + j];
			DVec2::new(p.x.into(), p.y.into())
		};
		if self.method == Method::Mesh {
			return pos(i).lerp(pos(i + 1), u);
		}
		let j = 3 * i;
		let v = 1. - u;
		v.powi(3) * pos(j) + 3. * u * v * v * pos(j + 1) + 3. * u * u * v * pos(j + 2) + u.powi(3) * pos(j + 3)
	}

	pub fn faces(&self, output: &[Point]) -> impl Iterator<Item = ([Point; 3], bool)> {
		self.triangles.iter().map(|tri| {
			let [a, b, c] = tri.map(|i| output[i as usize]);
			([a, b, c], (b - a).cross(c - a) <= 0.)
		})
	}

	pub fn errors(&self, bones: Bones, output: &[Point]) -> Errors {
		let mut edge = [0_f64; 2];
		for (side, max) in edge.iter_mut().enumerate() {
			for i in 0..=3456 {
				let t = f64::from(i) / 3456.;
				let distance = bones.reference(side, t).distance(self.eval(output, side, t));
				assert!(distance.is_finite());
				*max = max.max(distance);
			}
		}
		let pin = bones.reference(0, PIN).distance(self.eval(output, 0, PIN));
		let flipped = self.faces(output).filter(|(_, flipped)| *flipped).count();
		Errors { edge, pin, flipped }
	}

	/// Sampled symmetric Hausdorff distance, allowing motion along the edge.
	pub fn contour_distance(&self, bones: Bones, output: &[Point]) -> f64 {
		let reference = outline(864, |side, t| bones.reference(side, t));
		let actual = outline(864, |side, t| self.eval(output, side, t));
		directed_distance(&reference, &actual).max(directed_distance(&actual, &reference))
	}
}

/// The straight caps coincide exactly, so only their endpoints need to be queried.
pub fn outline(steps: u32, sample: impl Fn(usize, f64) -> DVec2) -> Vec<DVec2> {
	let times = (0..=steps).map(|i| f64::from(i) / f64::from(steps));
	let top = times.clone().map(|t| sample(0, t));
	let bottom = times.rev().map(|t| sample(1, t));
	top.chain(bottom).chain([sample(0, 0.)]).collect()
}

fn directed_distance(points: &[DVec2], target: &[DVec2]) -> f64 {
	let mut max_squared = 0_f64;
	for &p in points {
		let mut nearest = f64::INFINITY;
		for &[a, b] in target.array_windows() {
			let edge = b - a;
			let t = (p - a).dot(edge) / edge.length_squared();
			nearest = nearest.min(p.distance_squared(a + t.clamp(0., 1.) * edge));
			if nearest <= max_squared {
				break;
			}
		}
		max_squared = max_squared.max(nearest);
	}
	max_squared.sqrt()
}

#[derive(Debug)]
pub struct Errors {
	pub edge: [f64; 2],
	pub pin: f64,
	pub flipped: usize,
}

pub type Mesh = VertexBuffers<Point, u16>;

/// Emit the two cubic chains with straight end caps, reversing the second chain.
pub fn tessellate(tess: &mut FillTessellator, path: &[Point], mesh: &mut Mesh) {
	mesh.clear();
	let options = FillOptions::default().with_tolerance(0.1);
	let mut output = simple_builder(mesh);
	let mut builder = tess.builder(&options, &mut output);
	let (top, bottom) = path.split_at(path.len() / 2);
	builder.begin(top[0]);
	for &[c1, c2, anchor] in top[1..].as_chunks::<3>().0 {
		builder.cubic_bezier_to(c1, c2, anchor);
	}
	builder.line_to(*bottom.last().unwrap());
	for &[anchor, c2, c1] in bottom[..bottom.len() - 1].as_chunks::<3>().0.iter().rev() {
		builder.cubic_bezier_to(c1, c2, anchor);
	}
	builder.end(true);
	builder.build().unwrap();
}

#[cfg(test)]
mod tests {
	use super::*;

	fn errors(method: Method, degrees: u32) -> Errors {
		let sleeve = Sleeve::new(method);
		let mut points = sleeve.buffer();
		let bones = Bones::bent(degrees);
		sleeve.skin(bones, &mut points);
		sleeve.errors(bones, &points)
	}

	#[test]
	fn splitting_preserves_rest_cubics_and_reduces_joint_drift() {
		let rest = errors(Method::Split, 0);
		assert!(rest.edge.into_iter().all(|e| e < 1e-5));
		let direct = errors(Method::Direct, 90);
		assert!((direct.edge[0] - 24. * 2_f64.sqrt()).abs() < 1e-5);
		assert!(direct.pin > 30.);
		let split = errors(Method::Split, 90);
		assert!(split.edge.into_iter().all(|e| e < 0.18));
		assert!(split.pin < 0.11);
	}

	#[test]
	fn a_close_mesh_outline_can_still_fold() {
		assert_eq!(errors(Method::Mesh, 90).flipped, 0);
		let folded = errors(Method::Mesh, 120);
		assert!(folded.edge.into_iter().all(|e| e < 0.3));
		assert_eq!(folded.flipped, 2);
	}

	#[test]
	fn contour_distance_uses_nearest_segments_and_both_directions() {
		let line = [DVec2::ZERO, DVec2::X * 2.];
		let notch = [line[0], DVec2::ONE, line[1]];
		assert_eq!(directed_distance(&line, &notch), 0.);
		assert_eq!(directed_distance(&notch, &line), 1.);
	}

	#[test]
	fn lyon_fills_the_closed_sleeve_and_replaces_previous_geometry() {
		let sleeve = Sleeve::new(Method::Split);
		let mut points = sleeve.buffer();
		let mut tess = FillTessellator::new();
		let mut mesh = Mesh::default();
		for angle in [120, 0] {
			sleeve.skin(Bones::bent(angle), &mut points);
			tessellate(&mut tess, &points, &mut mesh);
			assert!(!mesh.indices.is_empty() && mesh.indices.len().is_multiple_of(3));
		}
		let mut area = 0.;
		for tri in mesh.indices.as_chunks::<3>().0 {
			let [a, b, c] = tri.map(|i| mesh.vertices[i as usize]);
			area += (b - a).cross(c - a).abs() / 2.;
		}
		// Uniform x: the integral of a cubic's y is the mean of its four ordinates.
		let exact = 192. * (12. + (12. + 28. + 6. + 12.) / 4.);
		assert!((area - exact).abs() < 192. * 0.1);
	}
}
