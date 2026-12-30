use super::metric::{SCALE, STEPS, delivered, directed, polyline};
use super::reference::Slot;
use animation_player::{DVec2, SlotPose};
use bevy::mesh::{Indices, Mesh, VertexAttributeValues};
use kurbo::{BezPath, Shape};
use std::collections::BTreeMap;

type Edge = [DVec2; 2];

// Interior edges have two incident triangles. Work from the actual f32 Bevy
// buffers, including the Lyon result on the 120-degree frame.
fn boundary(mesh: &Mesh) -> Vec<Edge> {
	let Some(VertexAttributeValues::Float32x3(vertices)) = mesh.attribute(Mesh::ATTRIBUTE_POSITION) else {
		panic!("missing positions")
	};
	let Some(Indices::U32(indices)) = mesh.indices() else { panic!("missing indices") };
	assert!(!indices.is_empty() && indices.len().is_multiple_of(3));
	let mut edges = BTreeMap::new();
	for triangle in indices.as_chunks::<3>().0 {
		for i in 0..3 {
			let a = triangle[i];
			let b = triangle[(i + 1) % 3];
			let count = edges.entry([a.min(b), a.max(b)]).or_insert(0);
			*count += 1;
			assert!(*count <= 2);
		}
	}
	edges
		.into_iter()
		.filter(|(_, n)| *n == 1)
		.map(|(edge, _)| {
			edge.map(|index| {
				let [x, y, _] = vertices[index as usize];
				assert!(x.is_finite() && y.is_finite());
				DVec2::new(x.into(), y.into()) * SCALE
			})
		})
		.collect()
}

fn nearest(p: DVec2, edges: &[Edge]) -> f64 {
	let mut best = f64::INFINITY;
	for &[a, b] in edges {
		let d = b - a;
		let t = if a == b { 0. } else { ((p - a).dot(d) / d.length_squared()).clamp(0., 1.) };
		best = best.min(p.distance_squared(a + t * d));
	}
	best.sqrt()
}

fn mesh_distance(outline: &[DVec2], edges: &[Edge], samples: &[DVec2]) -> f64 {
	// Only the source needs subdivisions for straight edges. Never insert a
	// fictitious segment between consecutive (unordered) mesh edges.
	let to_mesh = outline.iter().map(|&p| nearest(p, edges)).fold(0., f64::max);
	to_mesh.max(directed(samples, outline))
}

// The 120° sleeve has one transverse self-intersection. Its inner loop
// separates winding 1 from 2, so it is not a boundary of the NonZero fill.
// Find the crossing on the 864-step polyline independently of the Bevy mesh.
fn visible_fold(points: &[DVec2]) -> Vec<DVec2> {
	let mut starts: Vec<_> = (0..points.len() - 1).collect();
	let min_x = |i: usize| points[i].x.min(points[i + 1].x);
	starts.sort_unstable_by(|&i, &j| min_x(i).total_cmp(&min_x(j)));
	let mut crossings = Vec::new();
	for (k, &i) in starts.iter().enumerate() {
		let a = points[i];
		let r = points[i + 1] - a;
		for &j in &starts[k + 1..] {
			if min_x(j) > a.x.max(points[i + 1].x) {
				break;
			}
			if i.abs_diff(j) == 1 || i.abs_diff(j) == points.len() - 2 {
				continue;
			}
			let s = points[j + 1] - points[j];
			let delta = points[j] - a;
			let det = r.perp_dot(s);
			let t = delta.perp_dot(s) / det;
			let u = delta.perp_dot(r) / det;
			if t > 0. && t < 1. && u > 0. && u < 1. {
				crossings.push((i.min(j), i.max(j), a + t * r));
			}
		}
	}
	let [(start, end, crossing)] = crossings[..] else {
		panic!("expected one inner fold, got {crossings:?}")
	};
	let mut exterior = points[..=start].to_vec();
	exterior.push(crossing);
	exterior.extend_from_slice(&points[end + 1..]);
	let mut outline = BezPath::new();
	outline.move_to((exterior[0].x, exterior[0].y));
	for p in &exterior[1..] {
		outline.line_to((p.x, p.y));
	}
	outline.close_path();
	let inside = points[(start + end).div_ceil(2)];
	let winding = outline.winding((inside.x, inside.y).into());
	let mut area = 0.;
	for edge in points[start + 1..=end].windows(2) {
		area += (edge[0] - crossing).perp_dot(edge[1] - crossing);
	}
	assert!(f64::from(winding) * area > 0., "fold must be contained and wound in the same direction");
	exterior
}

#[derive(Default)]
pub struct Errors {
	pub contours: usize,
	pub editor_player: f64,
	pub editor_bevy: f64,
	pub player_bevy: f64,
}

impl Errors {
	pub fn compare(&mut self, slot: &Slot, art: &SlotPose, mesh: &Mesh) {
		let curves: Vec<_> = art.paths.iter().flat_map(|p| &p.contours).collect();
		assert_eq!(curves.len(), slot.contours.len());
		let edges = boundary(mesh);
		// Only the five disjoint rectangular wraps share one slot. Assign each
		// edge to its nearest band before comparing contours individually.
		let centers: Vec<_> = slot
			.contours
			.iter()
			.map(|contour| {
				use kurbo::ParamCurve;
				contour
					.iter()
					.map(|edge| {
						let p = edge.start();
						DVec2::new(p.x, p.y)
					})
					.sum::<DVec2>() * SCALE
					/ contour.len() as f64
			})
			.collect();
		let mut groups = vec![Vec::new(); centers.len()];
		for [a, b] in edges {
			let mid = (a + b) * 0.5;
			let index = centers.iter().map(|center| center.distance_squared(mid)).enumerate().min_by(|a, b| a.1.total_cmp(&b.1)).unwrap().0;
			groups[index].push([a, b]);
		}
		for ((source, curve), edges) in slot.contours.iter().zip(curves).zip(groups) {
			assert!(!edges.is_empty());
			let editor = polyline(source.iter().copied());
			let player = delivered(curve, &art.points);
			let samples: Vec<_> = edges.iter().flat_map(|&[a, b]| (0..=STEPS).map(move |i| a.lerp(b, i as f64 / STEPS as f64))).collect();
			let (editor, player) = if matches!(art.mesh, animation_player::MeshPose::Retessellate(animation_player::MeshFallback::FlippedOrDegenerate)) {
				assert_eq!(art.paths[0].fill_rule, animation_asset::FillRule::NonZero);
				assert!(directed(&editor, &player).max(directed(&player, &editor)) < 0.5);
				(visible_fold(&editor), visible_fold(&player))
			} else {
				(editor, player)
			};
			let ep = directed(&editor, &player).max(directed(&player, &editor));
			let eb = mesh_distance(&editor, &edges, &samples);
			let pb = mesh_distance(&player, &edges, &samples);
			assert!(
				ep < 0.5 && eb < 0.5 && pb < 0.5,
				"{:?} editor/player {ep}, editor/mesh {eb}, player/mesh {pb} px, first {:?}/{:?}",
				slot.attachment,
				editor[0],
				player[0]
			);
			self.editor_player = self.editor_player.max(ep);
			self.editor_bevy = self.editor_bevy.max(eb);
			self.player_bevy = self.player_bevy.max(pb);
			self.contours += 1;
		}
	}
}
