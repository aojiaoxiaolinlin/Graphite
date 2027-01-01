//! Flatten the editable curves only for the fill cache. Sweep horizontal bands using
//! the exporter's non-zero winding rule, so concavities and holes stay empty.
use super::ContourPose;
use glam::DVec2;
use kurbo::{BezPath, PathEl, Point, flatten};
use std::collections::BTreeMap;

pub(super) fn flatten_contours(points: &[DVec2], contours: &[ContourPose]) -> Vec<Vec<[f64; 2]>> {
	let point = |i: u32| Point::new(points[i as usize].x, points[i as usize].y);
	contours
		.iter()
		.map(|c| {
			let mut path = BezPath::new();
			path.move_to(point(c.start));
			for segment in &c.segments {
				match *segment.as_slice() {
					[to] => path.line_to(point(to)),
					[a, to] => path.quad_to(point(a), point(to)),
					[a, b, to] => path.curve_to(point(a), point(b), point(to)),
					_ => unreachable!("validated path"),
				}
			}
			let mut ring = Vec::new();
			flatten(path, 0.1, |el| {
				if let PathEl::MoveTo(p) | PathEl::LineTo(p) = el {
					ring.push([p.x, p.y]);
				}
			});
			if c.closed && ring.last() != ring.first() {
				ring.push(ring[0]);
			}
			ring
		})
		.collect()
}

#[derive(Clone, Copy)]
struct Edge {
	a: DVec2,
	b: DVec2,
	winding: i32,
}

impl Edge {
	fn at(self, y: f64) -> DVec2 {
		if y == self.a.y {
			return self.a;
		}
		if y == self.b.y {
			return self.b;
		}
		let t = (y - self.a.y) / (self.b.y - self.a.y);
		DVec2::new(self.a.x + (self.b.x - self.a.x) * t, y)
	}
}

// A bent sleeve can fold across itself. Split both edges at exactly the
// same point before scanning so their winding order can change at that level.
fn split_crossings(mut edges: Vec<Edge>) -> Vec<Edge> {
	edges.sort_by(|a, b| a.a.y.total_cmp(&b.a.y));
	let mut splits = vec![Vec::new(); edges.len()];
	for (i, first) in edges.iter().enumerate() {
		let r = first.b - first.a;
		for (j, second) in edges.iter().enumerate().skip(i + 1).take_while(|(_, e)| e.a.y < first.b.y) {
			let s = second.b - second.a;
			let det = r.perp_dot(s);
			if det == 0. {
				continue;
			}
			let offset = second.a - first.a;
			let t = offset.perp_dot(s) / det;
			let u = offset.perp_dot(r) / det;
			if t > 0. && t < 1. && u > 0. && u < 1. {
				let p = first.a + t * r;
				if p.y > second.a.y && p.y < first.b.y.min(second.b.y) {
					splits[i].push(p);
					splits[j].push(p);
				}
			}
		}
	}
	let mut pieces = Vec::with_capacity(edges.len());
	for (edge, mut knots) in edges.into_iter().zip(splits) {
		knots.sort_by(|a, b| a.y.total_cmp(&b.y));
		let mut a = edge.a;
		for b in knots.into_iter().chain([edge.b]) {
			if a.y < b.y {
				pieces.push(Edge { a, b, winding: edge.winding });
			}
			a = b;
		}
	}
	pieces
}

#[derive(Default)]
pub(super) struct Fill {
	pub vertices: Vec<[f64; 2]>,
	pub triangles: Vec<[u32; 3]>,
}

pub(super) fn tessellate(rings: &[Vec<[f64; 2]>]) -> Option<Fill> {
	let mut edges = Vec::new();
	let mut levels = Vec::new();
	let mut cuts = BTreeMap::<_, Vec<f64>>::new();
	let key = |v: f64| if v == 0. { 0 } else { v.to_bits() };
	for ring in rings {
		for pair in ring.windows(2) {
			let (a, b) = (DVec2::from(pair[0]), DVec2::from(pair[1]));
			if !a.is_finite() || !b.is_finite() {
				return None;
			}
			cuts.entry(key(a.y)).or_default().push(a.x);
			levels.push(a.y);
			if a.y == b.y {
				continue;
			}
			edges.push(if a.y < b.y { Edge { a, b, winding: 1 } } else { Edge { a: b, b: a, winding: -1 } });
		}
	}
	let mut edges = split_crossings(edges);
	for edge in &edges {
		levels.push(edge.a.y);
		cuts.entry(key(edge.a.y)).or_default().push(edge.a.x);
	}
	for xs in cuts.values_mut() {
		xs.sort_by(f64::total_cmp);
		xs.dedup();
	}
	levels.sort_by(f64::total_cmp);
	levels.dedup();
	edges.sort_by(|a, b| a.a.y.total_cmp(&b.a.y));
	let mut remaining = edges.as_slice();
	let mut active = Vec::<Edge>::new();
	let mut fill = Fill::default();
	let mut indices = BTreeMap::new();
	let mut index = |p: DVec2| {
		*indices.entry(p.to_array().map(key)).or_insert_with(|| {
			fill.vertices.push(p.to_array());
			(fill.vertices.len() - 1) as u32
		})
	};
	for band in levels.windows(2) {
		let (y0, y1) = (band[0], band[1]);
		active.retain(|edge| edge.b.y > y0);
		let count = remaining.partition_point(|e| e.a.y <= y0);
		active.extend_from_slice(&remaining[..count]);
		remaining = &remaining[count..];
		let x = |e: Edge| e.at(y0.midpoint(y1)).x;
		active.sort_by(|a, b| x(*a).total_cmp(&x(*b)));
		let mut winding = 0;
		for pair in active.windows(2) {
			let (left, right) = (pair[0], pair[1]);
			winding += left.winding;
			let [a, b, c, d] = [left.at(y0), right.at(y0), right.at(y1), left.at(y1)];
			// An edge crossing inside the band would produce an inverted triangle.
			if a.x > b.x || d.x > c.x {
				return None;
			}
			if winding == 0 {
				continue;
			}
			// Fan both halves of the trapezoid through every knot on the shared
			// horizontal edge, including hole starts and collinear painted anchors.
			// Adjacent bands must share indices even when the span count changes.
			for (start, end, apex, reverse) in [(a, b, c, false), (d, c, a, true)] {
				let xs = &cuts[&key(start.y)];
				let mut from = start;
				let first = xs.partition_point(|&x| x <= start.x);
				for x in xs[first..].iter().copied().take_while(|&x| x < end.x).chain([end.x]) {
					let to = DVec2::new(x, start.y);
					let area = (x - from.x) * (y1 - y0);
					if area.is_finite() && area > 0. {
						let triangle = if reverse { [to, from, apex] } else { [from, to, apex] };
						fill.triangles.push(triangle.map(&mut index));
					}
					from = to;
				}
			}
		}
	}
	(!fill.triangles.is_empty()).then_some(fill)
}

#[cfg(test)]
mod tests {
	use super::*;
	#[test]
	fn crossing_edges_share_a_single_vertex_on_a_fold() {
		let mesh = tessellate(&[vec![[0., 0.], [4., 4.], [0., 4.], [4., 0.], [0., 0.]]]).unwrap();
		assert_eq!(mesh.triangles.len(), 2);
		assert_eq!(mesh.vertices.iter().filter(|p| **p == [2., 2.]).count(), 1);
	}

	#[test]
	fn concave_outline_with_a_hole_has_welded_vertices_and_correct_area() {
		let mesh = tessellate(&[
			vec![[0., 0.], [6., 0.], [6., 3.], [4., 3.], [4., 6.], [0., 6.], [0., 0.]],
			vec![[1., 1.], [1., 2.], [2., 2.], [2., 1.], [1., 1.]],
		])
		.unwrap();
		let area: f64 = mesh
			.triangles
			.iter()
			.map(|tri| {
				let [a, b, c] = tri.map(|i| DVec2::from(mesh.vertices[i as usize]));
				(b - a).perp_dot(c - a) / 2.
			})
			.sum();
		assert_eq!(area, 29.);
		// Every internal edge is shared. No T junctions along the hole.
		let mut counts = BTreeMap::new();
		for tri in &mesh.triangles {
			for i in 0..3 {
				let mut edge = [tri[i], tri[(i + 1) % 3]];
				edge.sort();
				*counts.entry(edge).or_insert(0) += 1;
			}
		}
		let perimeter: f64 = counts
			.iter()
			.filter(|(_, n)| **n == 1)
			.map(|(edge, _)| {
				let [a, b] = edge.map(|i| DVec2::from(mesh.vertices[i as usize]));
				a.distance(b)
			})
			.sum();
		assert_eq!(perimeter, 28.);
		assert_eq!(mesh.vertices.iter().filter(|p| **p == [0., 2.]).count(), 1);
	}
}
