//! Sweep-line planar cell / mesh extraction fused from upstream PR #5315 (`linesweeper`),
//! along with head-to-head comparison tests against local `vector_types::vector::topology`.

use crate::arrangement::{encloses_area, meet_exactly, quantized};
use crate::sparse_winding::SparseWinding;
use crate::{placed_curves, result_item, sweep_epsilon};
use core_types::list::List;
use glam::DAffine2;
use graphic_types::Vector;
use graphic_types::vector_types::vector::SetVectorPaths;
use graphic_types::vector_types::vector::algorithms::weld::WeldExt;
use linesweeper::topology::{Faces, Topology};
use vector_types::kurbo::BezPath;

/// What `planar_cells_from_vectors` produces from the edges dividing the plane.
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PlanarExtractionMode {
	/// One standalone closed `Vector` per bounded cell (holes included); adjacent cells duplicate shared edges.
	#[default]
	Cells,
	/// One branching `Vector` holding every edge once, welded at junctions, including dangling edges.
	Mesh,
}

/// Divides the plane along every path in `vectors`, producing either standalone closed cell items
/// (`PlanarExtractionMode::Cells`) or a single welded edge mesh (`PlanarExtractionMode::Mesh`).
pub fn planar_cells_from_vectors(vectors: &List<Vector>, mode: PlanarExtractionMode) -> List<Vector> {
	let Some(curves) = placed_curves(vectors) else {
		log::warn!("Planar Cells skipped content with coordinates that aren't finite");
		return List::new();
	};
	if curves.is_empty() {
		return List::new();
	}
	let mut edges: Vec<BezPath> = curves.iter().map(quantized).collect();

	// Like the Boolean Operation, the result takes the topmost shape's attributes, with its transform baked into the geometry
	let template = vectors.len().checked_sub(1).map(|top| result_item(vectors, top)).unwrap_or_default();
	let item_of = |loops: &[BezPath], weld_distance: Option<f64>| {
		let mut item = template.clone();
		let mut paths = List::new();
		item.element_mut().append_bezpaths(&mut paths, loops);
		if let Some(distance) = weld_distance {
			item.element_mut().weld_flow_ends(&mut paths, DAffine2::IDENTITY, distance);
		}
		item.set_paths(paths);
		item
	};

	let epsilon = sweep_epsilon(&edges);
	meet_exactly(&mut edges, epsilon);
	let topology = match Topology::<SparseWinding>::from_paths_and_curves(std::iter::empty(), edges.iter().zip(0..), epsilon) {
		Ok(topology) => topology,
		Err(error) => {
			log::error!("Planar Cells couldn't sweep the paths: {error}");
			return List::new();
		}
	};

	match mode {
		PlanarExtractionMode::Cells => {
			let faces = topology.faces();
			let unbounded = Faces::<SparseWinding>::UNBOUNDED;
			let outlines = topology.region_outlines(&faces, faces.count(), |face| (face != unbounded).then_some(face));

			outlines
				.into_iter()
				.map(|loops| loops.into_iter().filter(|outline| encloses_area(outline, epsilon)).collect::<Vec<_>>())
				.filter(|loops| !loops.is_empty())
				.map(|loops| item_of(&loops, None))
				.collect()
		}
		PlanarExtractionMode::Mesh => {
			// Each chain runs between junctions or open ends, so joining the chains' ends shares every junction among the edges meeting there
			let chains = topology.segment_chains(&topology.compute_positions(), |_| true).into_iter().map(|chain| chain.path).collect::<Vec<_>>();
			List::new_from_item(item_of(&chains, Some(epsilon)))
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::intersection_points::crossings;
	use core_types::Color;
	use core_types::list::{ATTR_PATHS, Item};
	use glam::DVec2;
	use graphic_types::vector_types::vector::misc::HandleId;
	use graphic_types::vector_types::vector::{
		DEFAULT_TOPOLOGY_TOLERANCE, Path, VectorModification, VectorModificationType, find_intersection_points, max_shared_boundary_gap, shared_boundary_segments, split_at_intersections,
	};
	use vector_types::kurbo::{Circle, ParamCurve, Point, Rect, Shape};

	fn vectors_from_paths(shapes: impl IntoIterator<Item = BezPath>) -> List<Vector> {
		shapes.into_iter().map(|shape| Vector::item_from_bezpath(&shape)).collect()
	}

	fn combined_vector(shapes: &[BezPath]) -> (Vector, List<Path>) {
		let mut combined = BezPath::new();
		for bez in shapes {
			for el in bez.elements() {
				combined.push(*el);
			}
		}
		Vector::from_bezpath(&combined)
	}

	fn polyline(points: &[(f64, f64)]) -> BezPath {
		let mut path = BezPath::new();
		path.move_to(points[0]);
		for &point in &points[1..] {
			path.line_to(point);
		}
		path
	}

	fn run(vectors: List<Vector>, mode: PlanarExtractionMode) -> Vec<Item<Vector>> {
		planar_cells_from_vectors(&vectors, mode).into_iter().collect()
	}

	fn subpaths(item: &Item<Vector>) -> Vec<BezPath> {
		let paths = item.attribute::<List<Path>>(ATTR_PATHS).cloned().unwrap_or_default();
		item.element().stroke_bezpath_iter(&paths).collect()
	}

	fn area(item: &Item<Vector>) -> f64 {
		subpaths(item).iter().map(Shape::area).sum::<f64>().abs()
	}

	fn venn_paths() -> [BezPath; 2] {
		[Circle::new((0., 0.), 50.).to_path(1e-6), Circle::new((60., 0.), 50.).to_path(1e-6)]
	}

	fn assert_point_sets_match(actual: &[DVec2], expected: &[DVec2], tol: f64, label: &str) {
		assert_eq!(actual.len(), expected.len(), "{label}: point count mismatch: actual={actual:?}, expected={expected:?}");
		let mut used = vec![false; expected.len()];
		for a in actual {
			let best = expected
				.iter()
				.enumerate()
				.filter(|(idx, _)| !used[*idx])
				.map(|(idx, e)| (idx, a.distance(*e)))
				.min_by(|(_, d1), (_, d2)| d1.total_cmp(d2));
			let Some((idx, dist)) = best else {
				panic!("{label}: unmatched point {a:?}");
			};
			assert!(dist <= tol, "{label}: point mismatch actual={a:?} vs nearest expected={:?} (dist={dist})", expected[idx]);
			used[idx] = true;
		}
	}

	#[test]
	fn two_overlapping_circles_make_three_cells() {
		let cells = run(vectors_from_paths(venn_paths()), PlanarExtractionMode::Cells);
		assert_eq!(cells.len(), 3);

		let circle_area = std::f64::consts::PI * 50_f64.powi(2);
		let total: f64 = cells.iter().map(area).sum();
		let union = 2. * circle_area - cells.iter().map(area).fold(f64::INFINITY, f64::min);
		assert!((total - union).abs() < 1e-2, "the cells tile the union without overlapping: {total} against {union}");
	}

	#[test]
	fn a_hole_is_its_own_cell_and_its_frame_keeps_it_as_a_hole() {
		let mut ring = Rect::new(0., 0., 300., 300.).to_path(1e-6);
		ring.extend(Rect::new(100., 100., 200., 200.).to_path(1e-6).reverse_subpaths());
		let cells = run(vectors_from_paths([ring]), PlanarExtractionMode::Cells);

		let mut areas: Vec<f64> = cells.iter().map(area).collect();
		areas.sort_by(f64::total_cmp);
		assert_eq!(areas.len(), 2);
		assert!((areas[0] - 10_000.).abs() < 1e-6 && (areas[1] - 80_000.).abs() < 1e-6, "{areas:?}");
	}

	#[test]
	fn a_line_across_a_square_splits_it_and_a_dangling_one_does_not() {
		let square = Rect::new(0., 0., 100., 100.).to_path(1e-6);
		let across = run(vectors_from_paths([square.clone(), polyline(&[(-50., 50.), (150., 50.)])]), PlanarExtractionMode::Cells);
		assert_eq!(across.len(), 2);
		assert!(across.iter().all(|cell| (area(cell) - 5_000.).abs() < 1e-6));

		let dangling = run(vectors_from_paths([square, polyline(&[(-50., 50.), (50., 50.)])]), PlanarExtractionMode::Cells);
		assert_eq!(dangling.len(), 1);
	}

	#[test]
	fn the_mesh_joins_edges_where_they_meet_and_keeps_dangling_ones() {
		let square = Rect::new(0., 0., 100., 100.).to_path(1e-6);
		let mesh = run(vectors_from_paths([square, polyline(&[(-50., 50.), (50., 50.)])]), PlanarExtractionMode::Mesh);
		assert_eq!(mesh.len(), 1);

		let item = &mesh[0];
		let paths = item.attribute::<List<Path>>(ATTR_PATHS).cloned().unwrap_or_default();
		assert!(item.element().is_branching(&paths), "edges meet at junctions where the line crosses the square and ends inside it");

		let length: f64 = subpaths(item)
			.iter()
			.flat_map(BezPath::segments)
			.map(|segment| vector_types::kurbo::ParamCurveArclen::arclen(&segment, 1e-9))
			.sum();
		assert!((length - 500.).abs() < 1e-6, "every edge appears once: the square's 400 and the line's 100");
		let points: std::collections::HashSet<(u64, u64)> = subpaths(item)
			.iter()
			.flat_map(BezPath::segments)
			.flat_map(|segment| [segment.start(), segment.end()])
			.map(|point| (point.x.to_bits(), point.y.to_bits()))
			.collect();
		assert_eq!(points.len(), 7, "the square's corners, the crossing, the line's two ends");
	}

	// ---- Head-to-head comparison benchmarks: Upstream PR #5315 (linesweeper) vs Local topology.rs ----

	#[test]
	fn compare_overlapping_rectangles_and_shared_edge_rectangles() {
		// Case 1a: Two overlapping rectangles [0,100]^2 and [50,150]x[0,100]
		let overlap = [Rect::new(0., 0., 100., 100.).to_path(1e-6), Rect::new(50., 0., 150., 100.).to_path(1e-6)];
		let upstream_pts = crossings(&overlap);
		let upstream_cells = run(vectors_from_paths(overlap.clone()), PlanarExtractionMode::Cells);

		let (mut local_vec, mut local_paths) = combined_vector(&overlap);
		let local_pts = find_intersection_points(&local_vec, &local_paths, DEFAULT_TOPOLOGY_TOLERANCE);
		let local_res = split_at_intersections(&mut local_vec, &mut local_paths, DEFAULT_TOPOLOGY_TOLERANCE);

		let expected_overlap_pts = vec![DVec2::new(50., 0.), DVec2::new(100., 0.), DVec2::new(50., 100.), DVec2::new(100., 100.)];
		assert_point_sets_match(&upstream_pts, &expected_overlap_pts, 1e-4, "upstream overlapping rects");
		assert_point_sets_match(&local_pts, &expected_overlap_pts, 1e-4, "local overlapping rects");
		assert_eq!(upstream_cells.len(), 3);
		assert_eq!(local_res.regions.len(), 3);
		assert!(max_shared_boundary_gap(&local_vec, &local_paths) < 1e-12);

		// Case 1b: Two rectangles sharing a partial colinear edge along y=100, x in [50,100]
		let touching = [Rect::new(0., 0., 100., 100.).to_path(1e-6), Rect::new(50., 100., 150., 200.).to_path(1e-6)];
		let expected_touch_pts = vec![DVec2::new(50., 100.), DVec2::new(100., 100.)];
		let (mut touch_vec, mut touch_paths) = combined_vector(&touching);
		let local_touch_pts = find_intersection_points(&touch_vec, &touch_paths, DEFAULT_TOPOLOGY_TOLERANCE);
		let local_touch_res = split_at_intersections(&mut touch_vec, &mut touch_paths, DEFAULT_TOPOLOGY_TOLERANCE);
		let upstream_touch_cells = run(vectors_from_paths(touching.clone()), PlanarExtractionMode::Cells);

		assert_point_sets_match(&crossings(&touching), &expected_touch_pts, 1e-4, "upstream touching rects");
		assert_point_sets_match(&local_touch_pts, &expected_touch_pts, 1e-4, "local touching rects");
		assert_eq!(upstream_touch_cells.len(), 2);
		assert_eq!(local_touch_res.regions.len(), 2);
		assert_eq!(shared_boundary_segments(&local_touch_res.regions[0], &local_touch_res.regions[1]).len(), 1);
		assert!(max_shared_boundary_gap(&touch_vec, &touch_paths) < 1e-12);
	}

	#[test]
	fn compare_figure_eight_self_intersection_polyline_and_cubic() {
		// Polyline figure-8
		let poly_fig8 = [polyline(&[(0., 0.), (100., 100.), (100., 0.), (0., 100.), (0., 0.)])];
		let up_pts = crossings(&poly_fig8);
		let up_cells = run(vectors_from_paths(poly_fig8.clone()), PlanarExtractionMode::Cells);

		let (mut loc_vec, mut loc_paths) = combined_vector(&poly_fig8);
		let loc_pts = find_intersection_points(&loc_vec, &loc_paths, DEFAULT_TOPOLOGY_TOLERANCE);
		let loc_res = split_at_intersections(&mut loc_vec, &mut loc_paths, DEFAULT_TOPOLOGY_TOLERANCE);

		assert_point_sets_match(&up_pts, &[DVec2::new(50., 50.)], 1e-4, "upstream polyline fig8");
		assert_point_sets_match(&loc_pts, &[DVec2::new(50., 50.)], 1e-4, "local polyline fig8");
		assert_eq!(up_cells.len(), 2);
		assert_eq!(loc_res.regions.len(), 2);
		assert!(max_shared_boundary_gap(&loc_vec, &loc_paths) < 1e-12);

		// Cubic Bézier figure-8
		let mut cubic_fig8 = BezPath::new();
		cubic_fig8.move_to(Point::new(0., 0.));
		cubic_fig8.curve_to(Point::new(150., 150.), Point::new(150., -50.), Point::new(0., 100.));
		cubic_fig8.close_path();

		let up_cubic_pts = crossings(&[cubic_fig8.clone()]);
		let up_cubic_cells = run(vectors_from_paths([cubic_fig8.clone()]), PlanarExtractionMode::Cells);

		let (mut loc_cvec, mut loc_cpaths) = combined_vector(&[cubic_fig8]);
		let loc_cubic_pts = find_intersection_points(&loc_cvec, &loc_cpaths, DEFAULT_TOPOLOGY_TOLERANCE);
		let loc_cubic_res = split_at_intersections(&mut loc_cvec, &mut loc_cpaths, DEFAULT_TOPOLOGY_TOLERANCE);

		assert_point_sets_match(&loc_cubic_pts, &up_cubic_pts, 1e-3, "cubic fig8 crossing point");
		assert_eq!(up_cubic_cells.len(), 2);
		assert_eq!(loc_cubic_res.regions.len(), 2);
		assert!(max_shared_boundary_gap(&loc_cvec, &loc_cpaths) < 1e-12);
	}

	#[test]
	fn compare_t_junctions_dangling_line_and_three_way_crossing() {
		// Square [0,100]^2 + H + V + diagonal meeting at (50,50) with T-junctions on all 4 sides
		let scene = [
			Rect::new(0., 0., 100., 100.).to_path(1e-6),
			polyline(&[(0., 50.), (100., 50.)]),
			polyline(&[(50., 0.), (50., 100.)]),
			polyline(&[(0., 0.), (100., 100.)]),
		];
		let up_pts = crossings(&scene);
		let up_cells = run(vectors_from_paths(scene.clone()), PlanarExtractionMode::Cells);

		let (mut loc_vec, mut loc_paths) = combined_vector(&scene);
		let loc_pts = find_intersection_points(&loc_vec, &loc_paths, DEFAULT_TOPOLOGY_TOLERANCE);
		let loc_res = split_at_intersections(&mut loc_vec, &mut loc_paths, DEFAULT_TOPOLOGY_TOLERANCE);

		// 7 junctions: (0,0), (50,0), (0,50), (50,50), (100,50), (50,100), (100,100)
		assert_eq!(up_pts.len(), 7);
		assert_point_sets_match(&loc_pts, &up_pts, 1e-4, "3-way + T-junctions");
		assert_eq!(up_cells.len(), 6);
		assert_eq!(loc_res.regions.len(), 6);
		assert!(max_shared_boundary_gap(&loc_vec, &loc_paths) < 1e-12);

		// Dangling line ending inside square: both yield 1 bounded face
		let dangling = [Rect::new(0., 0., 100., 100.).to_path(1e-6), polyline(&[(-50., 50.), (50., 50.)])];
		let up_dang_cells = run(vectors_from_paths(dangling.clone()), PlanarExtractionMode::Cells);
		let (mut dang_vec, mut dang_paths) = combined_vector(&dangling);
		let loc_dang_pts = find_intersection_points(&dang_vec, &dang_paths, DEFAULT_TOPOLOGY_TOLERANCE);
		let loc_dang_res = split_at_intersections(&mut dang_vec, &mut dang_paths, DEFAULT_TOPOLOGY_TOLERANCE);

		assert_point_sets_match(&loc_dang_pts, &crossings(&dangling), 1e-4, "dangling line crossing");
		assert_eq!(up_dang_cells.len(), 1);
		assert_eq!(loc_dang_res.regions.len(), 1);
	}

	#[test]
	fn compare_multi_curve_grid_and_overlapping_circles() {
		// 3x3 curved Bézier grid enclosed in [0,120]^2 -> 4x4 = 16 cells, 9 interior crossings + 12 border T-junctions = 21 crossings
		let mut grid = vec![Rect::new(0., 0., 120., 120.).to_path(1e-6)];
		for &x in &[30., 60., 90.] {
			let mut v = BezPath::new();
			v.move_to(Point::new(x, 0.));
			v.curve_to(Point::new(x + 8., 40.), Point::new(x - 8., 80.), Point::new(x, 120.));
			grid.push(v);
		}
		for &y in &[30., 60., 90.] {
			let mut h = BezPath::new();
			h.move_to(Point::new(0., y));
			h.curve_to(Point::new(40., y - 8.), Point::new(80., y + 8.), Point::new(120., y));
			grid.push(h);
		}

		let up_grid_pts = crossings(&grid);
		let up_grid_cells = run(vectors_from_paths(grid.clone()), PlanarExtractionMode::Cells);

		let (mut loc_vec, mut loc_paths) = combined_vector(&grid);
		let loc_grid_pts = find_intersection_points(&loc_vec, &loc_paths, DEFAULT_TOPOLOGY_TOLERANCE);
		let loc_grid_res = split_at_intersections(&mut loc_vec, &mut loc_paths, DEFAULT_TOPOLOGY_TOLERANCE);

		assert_eq!(up_grid_pts.len(), 21);
		assert_point_sets_match(&loc_grid_pts, &up_grid_pts, 1e-3, "3x3 curved grid crossings");
		assert_eq!(up_grid_cells.len(), 16);
		assert_eq!(loc_grid_res.regions.len(), 16);
		assert!(max_shared_boundary_gap(&loc_vec, &loc_paths) < 1e-12);

		// Two overlapping circles (Venn diagram)
		let venn = venn_paths();
		let up_venn_pts = crossings(&venn);
		let up_venn_cells = run(vectors_from_paths(venn.clone()), PlanarExtractionMode::Cells);

		let (mut loc_vvec, mut loc_vpaths) = combined_vector(&venn);
		let loc_venn_pts = find_intersection_points(&loc_vvec, &loc_vpaths, DEFAULT_TOPOLOGY_TOLERANCE);
		let loc_venn_res = split_at_intersections(&mut loc_vvec, &mut loc_vpaths, DEFAULT_TOPOLOGY_TOLERANCE);

		assert_eq!(up_venn_pts.len(), 2);
		assert_point_sets_match(&loc_venn_pts, &up_venn_pts, 1e-3, "Venn circles crossings");
		assert_eq!(up_venn_cells.len(), 3);
		assert_eq!(loc_venn_res.regions.len(), 3);
		assert!(max_shared_boundary_gap(&loc_vvec, &loc_vpaths) < 1e-12);
	}

	#[test]
	fn compare_far_from_origin_numerical_robustness_and_shared_boundary_edit() {
		// Small 10x10 square split in half, placed at (1e6, 1e6) where naive global area loses precision
		let offset = DVec2::new(1_000_000., 1_000_000.);
		let far_scene = [
			Rect::new(offset.x, offset.y, offset.x + 10., offset.y + 10.).to_path(1e-6),
			polyline(&[(offset.x + 5., offset.y - 2.), (offset.x + 5., offset.y + 12.)]),
		];
		let up_cells = run(vectors_from_paths(far_scene.clone()), PlanarExtractionMode::Cells);
		let (mut loc_vec, mut loc_paths) = combined_vector(&far_scene);
		let loc_res = split_at_intersections(&mut loc_vec, &mut loc_paths, DEFAULT_TOPOLOGY_TOLERANCE);

		assert_eq!(up_cells.len(), 2);
		assert_eq!(loc_res.regions.len(), 2);
		for region in &loc_res.regions {
			assert!((region.area - 50.0).abs() < 1e-6, "local_signed_area must remain accurate at (1e6, 1e6), got {}", region.area);
		}
		assert!(max_shared_boundary_gap(&loc_vec, &loc_paths) < 1e-12);

		// Drag the shared boundary on the local mesh -> zero gap & preserved FaceId + independent fills
		let shared = shared_boundary_segments(&loc_res.regions[0], &loc_res.regions[1]);
		assert_eq!(shared.len(), 1);
		let shared_seg = shared[0];
		let (start_pt, _, _) = loc_vec.segment_points_from_id(&loc_paths, shared_seg).unwrap();
		let (face_a, face_b) = (loc_res.regions[0].id, loc_res.regions[1].id);

		let mut modification = VectorModification::create_from_vector(&loc_vec, &loc_paths);
		modification.modify(&VectorModificationType::SetRegionFill { region: face_a, color: Some(Color::RED) });
		modification.modify(&VectorModificationType::SetRegionFill { region: face_b, color: Some(Color::BLUE) });
		modification.modify(&VectorModificationType::ApplyPointDelta {
			point: start_pt,
			delta: DVec2::new(1.5, -0.5),
		});
		modification.modify(&VectorModificationType::SetHandlePosition {
			handle: HandleId::primary(shared_seg),
			relative_position: DVec2::new(2.0, 3.0),
		});

		let mut edited_vec = Vector::default();
		let mut edited_paths = List::new();
		modification.apply(&mut edited_vec, &mut edited_paths);
		let edited_regions = edited_vec.construct_face_regions(&edited_paths);
		assert_eq!(edited_regions.len(), 2);
		assert!(edited_regions.iter().any(|r| r.id == face_a));
		assert!(edited_regions.iter().any(|r| r.id == face_b));
		assert!(max_shared_boundary_gap(&edited_vec, &edited_paths) < 1e-12);
	}

	#[test]
	fn compare_concentric_ring_hole_semantics() {
		// Outer [0,300]^2 + reverse-wound inner [100,200]^2:
		// - Upstream Planar Cells emits 2 standalone cells (inner hole 10,000 + outer frame 80,000).
		// - Local SegmentGraph treats a standalone reverse-wound inner loop as deliberate negative space
		//   and emits 1 fillable frame face (area 80,000 with the inner hole subtracted).
		let mut ring = Rect::new(0., 0., 300., 300.).to_path(1e-6);
		ring.extend(Rect::new(100., 100., 200., 200.).to_path(1e-6).reverse_subpaths());

		let up_cells = run(vectors_from_paths([ring.clone()]), PlanarExtractionMode::Cells);
		assert_eq!(up_cells.len(), 2);

		let (mut loc_vec, mut loc_paths) = combined_vector(&[ring]);
		let loc_res = split_at_intersections(&mut loc_vec, &mut loc_paths, DEFAULT_TOPOLOGY_TOLERANCE);
		assert_eq!(loc_res.regions.len(), 1);
		assert_eq!(loc_res.regions[0].path.winding(Point::new(150., 150.)), 0, "hole center must remain unfilled");
		assert_ne!(loc_res.regions[0].path.winding(Point::new(50., 50.)), 0, "frame interior must be filled");
	}
}
