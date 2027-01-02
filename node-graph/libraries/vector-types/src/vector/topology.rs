//! Planar intersection splitting and topology face-region extraction for [`Vector`].
//!
//! Splits crossing/self-crossing segments at all geometric intersections (including endpoint
//! touches and multi-way crossings), merges vertices within numerical tolerance, eliminates
//! degenerate/duplicate edges, and computes stable region boundaries with shared half-edges
//! so editing a shared anchor or handle keeps both neighboring regions strictly seamless.

use super::algorithms::consts::MAX_COINCIDENT_POINT_DISTANCE;
use super::algorithms::intersection::{filtered_all_segment_intersections, pathseg_self_intersections};
use super::flatten::WorkingVector;
use super::misc::{BezierHandles, HandleId, point_to_dvec2, segment_to_handles};
use super::path::Path;
use super::vector_attributes::{FaceId, FaceRegion, PointId, SegmentId};
use super::vector_modification::{VectorModification, VectorModificationType};
use super::vector_types::Vector;
use core_types::Color;
use core_types::list::List;
use glam::DVec2;
use kurbo::{ParamCurve, ParamCurveArclen, ParamCurveDeriv, PathSeg, Rect, Shape};
use rustc_hash::{FxHashMap, FxHashSet};
use std::collections::{BTreeMap, HashMap};

/// Default spatial merge tolerance (in local vector units) for intersection splitting.
pub const DEFAULT_TOPOLOGY_TOLERANCE: f64 = 1e-4;

/// Default small-gap auto-closing tolerance (in viewport/local units) for hand-drawn linework.
pub const DEFAULT_GAP_CLOSING_TOLERANCE: f64 = 12.0;

/// Minimum parametric separation between two interior split parameters on the same segment.
const PARAM_SPLIT_EPSILON: f64 = 1e-6;

/// Result of splitting a vector graph at all geometric intersections.
#[derive(Clone, Debug, Default)]
pub struct TopologySplitResult {
	/// Whether any segment was split, endpoint welded, or degenerate edge cleaned.
	pub modified: bool,
	/// Number of distinct intersection vertices created or welded.
	pub intersection_count: usize,
	/// Bounded planar regions found in the resulting topology.
	pub regions: Vec<FaceRegion>,
}

/// Result of bridging small gaps between open endpoints and constructing fillable planar regions.
#[derive(Clone, Debug, Default)]
pub struct GapClosingResult {
	/// Whether any gap bridge was added or topology was modified.
	pub modified: bool,
	/// Number of small gaps bridged (endpoint-to-endpoint or endpoint-to-segment).
	pub bridged_gap_count: usize,
	/// Number of distinct intersection vertices created or welded.
	pub intersection_count: usize,
	/// Bounded planar regions found in the resulting topology.
	pub regions: Vec<FaceRegion>,
}

/// Computes a conservative control-point bounding box expanded by `pad` for broad-phase filtering.
fn expanded_control_box(segment: PathSeg, pad: f64) -> Rect {
	let rect = match segment {
		PathSeg::Line(line) => Rect::from_points(line.p0, line.p1),
		PathSeg::Quad(quad) => Rect::from_points(quad.p0, quad.p1).union(Rect::from_points(quad.p1, quad.p2)),
		PathSeg::Cubic(cubic) => Rect::from_points(cubic.p0, cubic.p1).union(Rect::from_points(cubic.p2, cubic.p3)),
	};
	rect.inflate(pad, pad)
}

/// Evaluates whether a segment is finite and non-degenerate beyond `tolerance`.
fn is_degenerate_segment(segment: PathSeg, tolerance: f64) -> bool {
	let pts = match segment {
		PathSeg::Line(l) => vec![l.p0, l.p1],
		PathSeg::Quad(q) => vec![q.p0, q.p1, q.p2],
		PathSeg::Cubic(c) => vec![c.p0, c.p1, c.p2, c.p3],
	};
	if pts.iter().any(|p| !p.x.is_finite() || !p.y.is_finite()) {
		return true;
	}
	let start = point_to_dvec2(segment.start());
	let end = point_to_dvec2(segment.end());
	if start.distance(end) > tolerance {
		return false;
	}
	// A closed/zero-chord segment might still be a non-trivial loop if its handles extend past tolerance.
	let max_ctrl_dist = pts
		.iter()
		.map(|&p| point_to_dvec2(p).distance(start))
		.fold(0.0_f64, f64::max);
	if max_ctrl_dist <= tolerance {
		return true;
	}
	segment.arclen((tolerance * 0.1).min(1e-6)) <= tolerance
}

/// Computes an effective spatial tolerance that scales gracefully with coordinate magnitude
/// far from the origin (aligned with upstream `sweep_epsilon`), preventing hash/equality underflow.
fn effective_tolerance(working: &WorkingVector, requested_tol: f64) -> f64 {
	let base = if requested_tol.is_finite() && requested_tol > 0.0 {
		requested_tol
	} else {
		DEFAULT_TOPOLOGY_TOLERANCE
	};
	let max_coord = working
		.point_positions
		.iter()
		.filter(|p| p.is_finite())
		.fold(0.0_f64, |acc, p| acc.max(p.x.abs()).max(p.y.abs()));
	base.max(max_coord * f64::EPSILON * 64.0)
}

/// Builds a `PathSeg` from working endpoints and absolute handles.
fn working_segment(working: &WorkingVector, index: usize) -> Option<PathSeg> {
	let start = *working.point_positions.get(working.segment_start[index])?;
	let end = *working.point_positions.get(working.segment_end[index])?;
	if !start.is_finite() || !end.is_finite() {
		return None;
	}
	let p0 = kurbo::Point::new(start.x, start.y);
	let p3 = kurbo::Point::new(end.x, end.y);
	Some(match working.segment_handles[index] {
		BezierHandles::Linear => PathSeg::Line(kurbo::Line::new(p0, p3)),
		BezierHandles::Quadratic { handle } => {
			if !handle.is_finite() {
				return None;
			}
			PathSeg::Quad(kurbo::QuadBez::new(p0, kurbo::Point::new(handle.x, handle.y), p3))
		}
		BezierHandles::Cubic { handle_start, handle_end } => {
			if !handle_start.is_finite() || !handle_end.is_finite() {
				return None;
			}
			PathSeg::Cubic(kurbo::CubicBez::new(p0, kurbo::Point::new(handle_start.x, handle_start.y), kurbo::Point::new(handle_end.x, handle_end.y), p3))
		}
	})
}

/// Projects a point onto a `PathSeg` and returns the closest parameter `t` in `[0, 1]` and distance.
fn nearest_param_on_segment(segment: PathSeg, point: DVec2) -> (f64, f64) {
	use kurbo::ParamCurveNearest;
	let nearest = segment.nearest(kurbo::Point::new(point.x, point.y), 1e-6);
	(nearest.t.clamp(0.0, 1.0), nearest.distance_sq.sqrt())
}

/// Finds exact intersection parameter pairs `(t1, t2)` for two lines, handling endpoint touches
/// and colinear overlaps cleanly.
fn line_line_intersections_with_overlap(l1: kurbo::Line, l2: kurbo::Line, tol: f64) -> Vec<(f64, f64)> {
	let p = point_to_dvec2(l1.p0);
	let r = point_to_dvec2(l1.p1) - p;
	let q = point_to_dvec2(l2.p0);
	let s = point_to_dvec2(l2.p1) - q;
	let r_len_sq = r.length_squared();
	let s_len_sq = s.length_squared();
	if r_len_sq <= tol * tol || s_len_sq <= tol * tol {
		return Vec::new();
	}

	let rxs = r.perp_dot(s);
	let qmp = q - p;
	let scale = r_len_sq.sqrt() * s_len_sq.sqrt();
	if rxs.abs() > scale * 1e-10 {
		let t = qmp.perp_dot(s) / rxs;
		let u = qmp.perp_dot(r) / rxs;
		let t_tol = (tol / r_len_sq.sqrt()).min(0.25);
		let u_tol = (tol / s_len_sq.sqrt()).min(0.25);
		if t >= -t_tol && t <= 1.0 + t_tol && u >= -u_tol && u <= 1.0 + u_tol {
			let tc = t.clamp(0.0, 1.0);
			let uc = u.clamp(0.0, 1.0);
			let pt1 = p + r * tc;
			let pt2 = q + s * uc;
			if pt1.distance(pt2) <= tol.max(1e-6) * 2.0 {
				return vec![(tc, uc)];
			}
		}
		return Vec::new();
	}

	// Parallel or colinear: check perpendicular distance.
	let perp_dist = qmp.perp_dot(r).abs() / r_len_sq.sqrt();
	if perp_dist > tol {
		return Vec::new();
	}
	// Project endpoints of l2 onto l1 and endpoints of l1 onto l2.
	let mut hits = Vec::new();
	for (u, pt) in [(0.0, q), (1.0, q + s)] {
		let t = (pt - p).dot(r) / r_len_sq;
		if t > 0.0 && t < 1.0 && (p + r * t).distance(pt) <= tol {
			hits.push((t, u));
		}
	}
	for (t, pt) in [(0.0, p), (1.0, p + r)] {
		let u = (pt - q).dot(s) / s_len_sq;
		if u > 0.0 && u < 1.0 && (q + s * u).distance(pt) <= tol {
			hits.push((t, u));
		}
	}
	hits
}

/// Finds all intersections between two segments, including interior crossings, T-junctions,
/// endpoint touches, and colinear line overlaps.
fn all_pair_intersections(seg1: PathSeg, seg2: PathSeg, tol: f64) -> Vec<(f64, f64)> {
	let mut results = match (seg1, seg2) {
		(PathSeg::Line(l1), PathSeg::Line(l2)) => line_line_intersections_with_overlap(l1, l2, tol),
		_ => filtered_all_segment_intersections(seg1, seg2, Some(PARAM_SPLIT_EPSILON)),
	};

	// Always check endpoint-to-interior proximity for T-junctions / grazing touches that
	// algebraic solvers can miss near t = 0 or t = 1.
	for (t1, pt) in [(0.0, point_to_dvec2(seg1.start())), (1.0, point_to_dvec2(seg1.end()))] {
		let (t2, dist) = nearest_param_on_segment(seg2, pt);
		if dist <= tol {
			results.push((t1, t2));
		}
	}
	for (t2, pt) in [(0.0, point_to_dvec2(seg2.start())), (1.0, point_to_dvec2(seg2.end()))] {
		let (t1, dist) = nearest_param_on_segment(seg1, pt);
		if dist <= tol {
			results.push((t1, t2));
		}
	}

	results.retain(|&(t1, t2)| t1.is_finite() && t2.is_finite() && t1 >= -1e-6 && t1 <= 1.0 + 1e-6 && t2 >= -1e-6 && t2 <= 1.0 + 1e-6);
	for (t1, t2) in &mut results {
		*t1 = t1.clamp(0.0, 1.0);
		*t2 = t2.clamp(0.0, 1.0);
	}
	results
}

/// Checks whether two segments represent the exact same curve (in either direction) within `tol`.
fn segments_coincide(a: PathSeg, b: PathSeg, tol: f64) -> bool {
	let tol_sq = tol * tol;
	let same_dir = point_to_dvec2(a.start()).distance_squared(point_to_dvec2(b.start())) <= tol_sq
		&& point_to_dvec2(a.end()).distance_squared(point_to_dvec2(b.end())) <= tol_sq;
	let rev_dir = point_to_dvec2(a.start()).distance_squared(point_to_dvec2(b.end())) <= tol_sq
		&& point_to_dvec2(a.end()).distance_squared(point_to_dvec2(b.start())) <= tol_sq;
	if !same_dir && !rev_dir {
		return false;
	}
	let b_oriented = if same_dir { b } else { b.reverse() };
	// Sample 3 interior points to verify geometric coincidence (distinguishes distinct arcs between the same two vertices).
	[0.25, 0.5, 0.75]
		.iter()
		.all(|&t| point_to_dvec2(a.eval(t)).distance_squared(point_to_dvec2(b_oriented.eval(t))) <= tol_sq * 4.0)
}

/// Spatial hash table for deduplicating vertices within `tolerance`.
struct SpatialVertexPool {
	tolerance: f64,
	cell_size: f64,
	ids: Vec<PointId>,
	positions: Vec<DVec2>,
	grid: FxHashMap<(i64, i64), Vec<usize>>,
}

impl SpatialVertexPool {
	fn new(tolerance: f64) -> Self {
		let tol = tolerance.max(MAX_COINCIDENT_POINT_DISTANCE);
		Self {
			tolerance: tol,
			cell_size: tol * 2.0,
			ids: Vec::new(),
			positions: Vec::new(),
			grid: FxHashMap::default(),
		}
	}

	fn cell(&self, position: DVec2) -> (i64, i64) {
		((position.x / self.cell_size).floor() as i64, (position.y / self.cell_size).floor() as i64)
	}

	/// Inserts an existing vertex (keeping its `PointId`) or merges into a nearby existing vertex.
	/// Returns `(vertex_index, was_merged)`.
	fn intern(&mut self, position: DVec2, preferred_id: Option<PointId>) -> (usize, bool) {
		let position = DVec2::new(
			if position.x == 0.0 { 0.0 } else { position.x },
			if position.y == 0.0 { 0.0 } else { position.y },
		);
		let (cx, cy) = self.cell(position);
		let tol_sq = self.tolerance * self.tolerance;
		let mut best: Option<(usize, f64)> = None;
		for dx in -1..=1 {
			for dy in -1..=1 {
				if let Some(bucket) = self.grid.get(&(cx.saturating_add(dx), cy.saturating_add(dy))) {
					for &idx in bucket {
						let d2 = self.positions[idx].distance_squared(position);
						if d2 <= tol_sq && best.is_none_or(|(_, best_d2)| d2 < best_d2) {
							best = Some((idx, d2));
						}
					}
				}
			}
		}
		if let Some((idx, _)) = best {
			return (idx, true);
		}

		let idx = self.positions.len();
		let id = preferred_id.filter(|&id| id != PointId::UNNAMED).unwrap_or_else(PointId::generate);
		self.ids.push(id);
		self.positions.push(position);
		self.grid.entry((cx, cy)).or_default().push(idx);
		(idx, false)
	}
}

/// Converts a `PathSeg`'s handles to `BezierHandles` snapped precisely onto the resolved vertex endpoints.
fn handles_for_subsegment(segment: PathSeg) -> BezierHandles {
	match segment {
		PathSeg::Line(_) => BezierHandles::Linear,
		PathSeg::Quad(quad) => {
			let p0 = point_to_dvec2(quad.p0);
			let p1 = point_to_dvec2(quad.p1);
			let p2 = point_to_dvec2(quad.p2);
			if p1.distance_squared(p0) <= 1e-18 || p1.distance_squared(p2) <= 1e-18 {
				BezierHandles::Linear
			} else {
				BezierHandles::Quadratic { handle: p1 }
			}
		}
		PathSeg::Cubic(cubic) => {
			let p0 = point_to_dvec2(cubic.p0);
			let p1 = point_to_dvec2(cubic.p1);
			let p2 = point_to_dvec2(cubic.p2);
			let p3 = point_to_dvec2(cubic.p3);
			if p1.distance_squared(p0) <= 1e-18 && p2.distance_squared(p3) <= 1e-18 {
				BezierHandles::Linear
			} else {
				BezierHandles::Cubic {
					handle_start: p1,
					handle_end: p2,
				}
			}
		}
	}
}

/// Adjusts a segment's handles smoothly when its start or end vertex snaps to a merged intersection point.
fn snap_handles_to_endpoints(handles: BezierHandles, old_start: DVec2, old_end: DVec2, new_start: DVec2, new_end: DVec2) -> BezierHandles {
	let d_start = new_start - old_start;
	let d_end = new_end - old_end;
	match handles {
		BezierHandles::Linear => BezierHandles::Linear,
		BezierHandles::Quadratic { handle } => BezierHandles::Quadratic {
			handle: handle + (d_start + d_end) * 0.5,
		},
		BezierHandles::Cubic { handle_start, handle_end } => BezierHandles::Cubic {
			handle_start: handle_start + d_start,
			handle_end: handle_end + d_end,
		},
	}
}

fn pathseg_deriv(seg: PathSeg, t: f64) -> DVec2 {
	match seg {
		PathSeg::Line(line) => point_to_dvec2(line.deriv().eval(t)),
		PathSeg::Quad(quad) => point_to_dvec2(quad.deriv().eval(t)),
		PathSeg::Cubic(cubic) => point_to_dvec2(cubic.deriv().eval(t)),
	}
}

/// Refines a curve-curve (or self-) intersection parameter pair `(ta, tb)` using 2D Newton-Raphson
/// so `seg_a.eval(ta)` and `seg_b.eval(tb)` converge to machine precision when the crossing is transverse.
fn refine_curve_intersection(seg_a: PathSeg, seg_b: PathSeg, mut ta: f64, mut tb: f64) -> (f64, f64) {
	let mut best_ta = ta;
	let mut best_tb = tb;
	let mut best_dist_sq = point_to_dvec2(seg_a.eval(ta)).distance_squared(point_to_dvec2(seg_b.eval(tb)));

	for _ in 0..8 {
		if best_dist_sq <= 1e-24 {
			break;
		}
		let f = point_to_dvec2(seg_a.eval(ta)) - point_to_dvec2(seg_b.eval(tb));
		let da = pathseg_deriv(seg_a, ta);
		let db = pathseg_deriv(seg_b, tb);
		// Solve [da, -db] * [dta, dtb]^T = -f
		let det = da.x * (-db.y) - (-db.x) * da.y;
		if !det.is_finite() || det.abs() < 1e-14 {
			break;
		}
		let dta = ((-f.x) * (-db.y) - (-db.x) * (-f.y)) / det;
		let dtb = (da.x * (-f.y) - (-f.x) * da.y) / det;
		let next_ta = (ta + dta).clamp(0.0, 1.0);
		let next_tb = (tb + dtb).clamp(0.0, 1.0);
		if !next_ta.is_finite() || !next_tb.is_finite() {
			break;
		}
		let dist_sq = point_to_dvec2(seg_a.eval(next_ta)).distance_squared(point_to_dvec2(seg_b.eval(next_tb)));
		if dist_sq < best_dist_sq {
			best_dist_sq = dist_sq;
			best_ta = next_ta;
			best_tb = next_tb;
			ta = next_ta;
			tb = next_tb;
		} else {
			break;
		}
	}
	(best_ta, best_tb)
}

/// Internal result of splitting a flattened [`WorkingVector`] at all geometric intersections.
struct SplitGraphOutput {
	intersection_count: usize,
	intersection_points: Vec<DVec2>,
	working: Option<WorkingVector>,
}

fn split_working_graph(working: &WorkingVector, tolerance: f64) -> SplitGraphOutput {
	let tol = effective_tolerance(working, tolerance);
	let seg_count = working.segment_ids.len();
	if seg_count == 0 {
		return SplitGraphOutput {
			intersection_count: 0,
			intersection_points: Vec::new(),
			working: None,
		};
	}

	// Assign a subpath index to each input segment so crossing classification can distinguish
	// true crossings/overlaps from a single subpath's own smooth degree-2 anchors.
	let mut segment_subpath: Vec<u32> = Vec::with_capacity(seg_count);
	let mut current_subpath: u32 = 0;
	for i in 0..seg_count {
		if i > 0 && working.segment_begins_path.get(i).copied().unwrap_or(false) {
			current_subpath = current_subpath.saturating_add(1);
		}
		segment_subpath.push(current_subpath);
	}

	let segments: Vec<Option<PathSeg>> = (0..seg_count).map(|i| working_segment(working, i)).collect();
	let bboxes: Vec<Option<Rect>> = segments.iter().map(|seg| seg.map(|s| expanded_control_box(s, tol))).collect();

	// Collect split t-parameters per segment.
	let mut split_params: Vec<Vec<f64>> = vec![Vec::new(); seg_count];

	// 1. Self-intersections on cubic segments.
	for (i, seg) in segments.iter().enumerate() {
		let Some(seg) = *seg else { continue };
		if is_degenerate_segment(seg, tol) {
			continue;
		}
		for (t1, t2) in pathseg_self_intersections(seg, Some(PARAM_SPLIT_EPSILON)) {
			let (t1, t2) = refine_curve_intersection(seg, seg, t1, t2);
			if t1.is_finite() && t1 > PARAM_SPLIT_EPSILON && t1 < 1.0 - PARAM_SPLIT_EPSILON {
				split_params[i].push(t1);
			}
			if t2.is_finite() && t2 > PARAM_SPLIT_EPSILON && t2 < 1.0 - PARAM_SPLIT_EPSILON {
				split_params[i].push(t2);
			}
		}
	}

	// 2. Pairwise intersections (broad-phase AABB filtered).
	for i in 0..seg_count {
		let (Some(seg_i), Some(box_i)) = (segments[i], bboxes[i]) else { continue };
		if is_degenerate_segment(seg_i, tol) {
			continue;
		}
		for j in (i + 1)..seg_count {
			let (Some(seg_j), Some(box_j)) = (segments[j], bboxes[j]) else { continue };
			if is_degenerate_segment(seg_j, tol) || !box_i.overlaps(box_j) {
				continue;
			}
			let hits = all_pair_intersections(seg_i, seg_j, tol);
			for (ti, tj) in hits {
				let (ti, tj) = refine_curve_intersection(seg_i, seg_j, ti, tj);
				let p_i = point_to_dvec2(seg_i.eval(ti));
				let p_j = point_to_dvec2(seg_j.eval(tj));
				if !p_i.is_finite() || !p_j.is_finite() || p_i.distance(p_j) > tol.max(1e-3) * 4.0 {
					continue;
				}
				if ti > PARAM_SPLIT_EPSILON && ti < 1.0 - PARAM_SPLIT_EPSILON {
					split_params[i].push(ti);
				}
				if tj > PARAM_SPLIT_EPSILON && tj < 1.0 - PARAM_SPLIT_EPSILON {
					split_params[j].push(tj);
				}
			}
		}
	}

	// Normalize & deduplicate per-segment split parameters, skipping splits that sit within `tol` of an endpoint or another split.
	let mut any_split = false;
	for (i, params) in split_params.iter_mut().enumerate() {
		let Some(seg) = segments[i] else {
			params.clear();
			continue;
		};
		params.sort_by(|a, b| a.total_cmp(b));
		let mut filtered: Vec<f64> = Vec::new();
		for &t in params.iter() {
			if t <= PARAM_SPLIT_EPSILON || t >= 1.0 - PARAM_SPLIT_EPSILON {
				continue;
			}
			let pos = point_to_dvec2(seg.eval(t));
			if !pos.is_finite() {
				continue;
			}
			// Only drop a split near an endpoint when the intervening subsegment is actually degenerate.
			if is_degenerate_segment(seg.subsegment(0.0..t), tol) || is_degenerate_segment(seg.subsegment(t..1.0), tol) {
				continue;
			}
			if let Some(&prev_t) = filtered.last() {
				if (t - prev_t).abs() <= PARAM_SPLIT_EPSILON || is_degenerate_segment(seg.subsegment(prev_t..t), tol) {
					continue;
				}
			}
			filtered.push(t);
		}
		if !filtered.is_empty() {
			any_split = true;
		}
		*params = filtered;
	}

	// Build unified spatial vertex pool: seed with existing anchors first so unmerged anchors keep their IDs.
	let mut pool = SpatialVertexPool::new(tol);
	let mut old_to_new_vertex: Vec<usize> = Vec::with_capacity(working.point_ids.len());
	let mut merged_vertices: usize = 0;
	for (idx, &pos) in working.point_positions.iter().enumerate() {
		if !pos.is_finite() {
			old_to_new_vertex.push(usize::MAX);
			continue;
		}
		let preferred = working.point_ids.get(idx).copied();
		let (new_idx, merged) = pool.intern(pos, preferred);
		if merged {
			merged_vertices += 1;
		}
		old_to_new_vertex.push(new_idx);
	}

	// Emit split and unsplit segments into a fresh WorkingVector, deduplicating coincident edges.
	let mut out_seg_ids: Vec<SegmentId> = Vec::new();
	let mut out_seg_starts: Vec<usize> = Vec::new();
	let mut out_seg_ends: Vec<usize> = Vec::new();
	let mut out_seg_handles: Vec<BezierHandles> = Vec::new();
	let mut out_seg_begins: Vec<bool> = Vec::new();
	let mut out_pathsegs: Vec<PathSeg> = Vec::new();
	// Subpath IDs (kept with repeats) running along each emitted edge, for crossing classification.
	let mut out_edge_subpaths: Vec<Vec<u32>> = Vec::new();
	// Map unordered endpoint pairs -> emitted segment indices for fast duplicate edge filtering.
	let mut edge_buckets: FxHashMap<(usize, usize), Vec<usize>> = FxHashMap::default();
	// Track old -> new segment IDs for smooth-pair preservation on unsplit ends.
	let mut first_piece_of: FxHashMap<SegmentId, SegmentId> = FxHashMap::default();
	let mut last_piece_of: FxHashMap<SegmentId, SegmentId> = FxHashMap::default();

	let mut created_intersections: FxHashSet<usize> = FxHashSet::default();
	let mut dropped_or_deduped = false;

	for i in 0..seg_count {
		let Some(seg) = segments[i] else {
			dropped_or_deduped = true;
			continue;
		};
		if is_degenerate_segment(seg, tol) {
			dropped_or_deduped = true;
			continue;
		}

		let orig_seg_id = working.segment_ids[i];
		let orig_begins = working.segment_begins_path.get(i).copied().unwrap_or(false);
		let orig_start_v = old_to_new_vertex[working.segment_start[i]];
		let orig_end_v = old_to_new_vertex[working.segment_end[i]];
		if orig_start_v == usize::MAX || orig_end_v == usize::MAX {
			dropped_or_deduped = true;
			continue;
		}

		let subpath_id = segment_subpath[i];
		let ts = &split_params[i];
		let piece_count = ts.len() + 1;
		let mut piece_ids: Vec<SegmentId> = Vec::with_capacity(piece_count);

		for piece_idx in 0..piece_count {
			let t0 = if piece_idx == 0 { 0.0 } else { ts[piece_idx - 1] };
			let t1 = if piece_idx == ts.len() { 1.0 } else { ts[piece_idx] };
			let sub = if piece_count == 1 { seg } else { seg.subsegment(t0..t1) };
			if is_degenerate_segment(sub, tol) {
				dropped_or_deduped = true;
				continue;
			}

			let sub_start_pos = point_to_dvec2(sub.start());
			let sub_end_pos = point_to_dvec2(sub.end());
			let start_v = if piece_idx == 0 {
				orig_start_v
			} else {
				let (v, _) = pool.intern(sub_start_pos, None);
				created_intersections.insert(v);
				v
			};
			let end_v = if piece_idx + 1 == piece_count {
				orig_end_v
			} else {
				let (v, _) = pool.intern(sub_end_pos, None);
				created_intersections.insert(v);
				v
			};

			let snapped_start = pool.positions[start_v];
			let snapped_end = pool.positions[end_v];
			let handles = snap_handles_to_endpoints(handles_for_subsegment(sub), sub_start_pos, sub_end_pos, snapped_start, snapped_end);

			// Reconstruct snapped PathSeg and verify it is neither degenerate nor a duplicate of an already-emitted edge.
			let p0 = kurbo::Point::new(snapped_start.x, snapped_start.y);
			let p3 = kurbo::Point::new(snapped_end.x, snapped_end.y);
			let snapped_seg = match handles {
				BezierHandles::Linear => PathSeg::Line(kurbo::Line::new(p0, p3)),
				BezierHandles::Quadratic { handle } => PathSeg::Quad(kurbo::QuadBez::new(p0, kurbo::Point::new(handle.x, handle.y), p3)),
				BezierHandles::Cubic { handle_start, handle_end } => PathSeg::Cubic(kurbo::CubicBez::new(
					p0,
					kurbo::Point::new(handle_start.x, handle_start.y),
					kurbo::Point::new(handle_end.x, handle_end.y),
					p3,
				)),
			};
			if is_degenerate_segment(snapped_seg, tol) {
				dropped_or_deduped = true;
				continue;
			}

			// Subdivide non-degenerate single-segment self-loops (start_v == end_v, e.g. from a cubic
			// self-intersection) at their parametric midpoint so every edge has distinct endpoints and
			// planar face tracing / manipulator editing handles the loop cleanly.
			let emit_parts: Vec<(usize, usize, PathSeg, BezierHandles)> = if start_v == end_v {
				let half_a = snapped_seg.subsegment(0.0..0.5);
				let half_b = snapped_seg.subsegment(0.5..1.0);
				let mid_pos = point_to_dvec2(half_a.end());
				let (mid_v, _) = pool.intern(mid_pos, None);
				let snapped_mid = pool.positions[mid_v];
				let ha = snap_handles_to_endpoints(handles_for_subsegment(half_a), snapped_start, mid_pos, snapped_start, snapped_mid);
				let hb = snap_handles_to_endpoints(handles_for_subsegment(half_b), mid_pos, snapped_end, snapped_mid, snapped_end);
				vec![(start_v, mid_v, half_a, ha), (mid_v, end_v, half_b, hb)]
			} else {
				vec![(start_v, end_v, snapped_seg, handles)]
			};

			for (part_idx, (part_start_v, part_end_v, part_seg, part_handles)) in emit_parts.into_iter().enumerate() {
				if is_degenerate_segment(part_seg, tol) {
					dropped_or_deduped = true;
					continue;
				}
				let key = if part_start_v <= part_end_v {
					(part_start_v, part_end_v)
				} else {
					(part_end_v, part_start_v)
				};
				if let Some(&existing_idx) = edge_buckets
					.get(&key)
					.and_then(|existing| existing.iter().find(|&&other| segments_coincide(out_pathsegs[other], part_seg, tol)))
				{
					out_edge_subpaths[existing_idx].push(subpath_id);
					dropped_or_deduped = true;
					continue;
				}

				let piece_id = if piece_count == 1 && part_idx == 0 && start_v != end_v {
					orig_seg_id
				} else {
					SegmentId::generate()
				};
				let out_idx = out_seg_ids.len();
				out_seg_ids.push(piece_id);
				out_seg_starts.push(part_start_v);
				out_seg_ends.push(part_end_v);
				out_seg_handles.push(part_handles);
				out_seg_begins.push(piece_idx == 0 && part_idx == 0 && orig_begins);
				out_pathsegs.push(part_seg);
				out_edge_subpaths.push(vec![subpath_id]);
				edge_buckets.entry(key).or_default().push(out_idx);
				piece_ids.push(piece_id);
			}
		}

		if let Some(&first) = piece_ids.first() {
			first_piece_of.insert(orig_seg_id, first);
		}
		if let Some(&last) = piece_ids.last() {
			last_piece_of.insert(orig_seg_id, last);
		}
	}

	// Classify true intersection points using the same topological criterion as upstream PR #5315:
	// a vertex is a crossing/touch/overlap endpoint when incident edges don't all belong to the same
	// subpath multiset, when more than 2 edge ends meet there, or when coincident subpaths terminate together.
	struct Meeting {
		position: DVec2,
		subpaths_of_first: Vec<u32>,
		all_alike: bool,
		pieces: usize,
	}
	let mut meetings: Vec<Option<Meeting>> = (0..pool.positions.len()).map(|_| None).collect();
	for (edge_idx, subpaths) in out_edge_subpaths.iter_mut().enumerate() {
		subpaths.sort_unstable();
		for &v in &[out_seg_starts[edge_idx], out_seg_ends[edge_idx]] {
			let entry = meetings[v].get_or_insert_with(|| Meeting {
				position: pool.positions[v],
				subpaths_of_first: subpaths.clone(),
				all_alike: true,
				pieces: 0,
			});
			entry.all_alike &= entry.subpaths_of_first == *subpaths;
			entry.pieces += 1;
		}
	}
	let mut intersection_points: Vec<DVec2> = meetings
		.into_iter()
		.flatten()
		.filter(|m| !m.all_alike || m.pieces > 2 || (m.pieces == 1 && m.subpaths_of_first.len() > 1))
		.map(|m| m.position)
		.collect();
	intersection_points.sort_by(|a, b| a.y.total_cmp(&b.y).then(a.x.total_cmp(&b.x)));

	let modified = any_split || merged_vertices > 0 || dropped_or_deduped;
	if !modified {
		return SplitGraphOutput {
			intersection_count: 0,
			intersection_points,
			working: None,
		};
	}

	// Prune unreferenced orphan vertices (e.g. from dropped degenerate segments or merged duplicates)
	// while keeping referenced vertices in stable index order.
	let mut referenced = vec![false; pool.positions.len()];
	for &v in out_seg_starts.iter().chain(&out_seg_ends) {
		referenced[v] = true;
	}
	let mut vertex_remap = vec![usize::MAX; pool.positions.len()];
	let mut final_point_ids = Vec::new();
	let mut final_point_positions = Vec::new();
	for idx in 0..pool.positions.len() {
		if referenced[idx] {
			vertex_remap[idx] = final_point_ids.len();
			final_point_ids.push(pool.ids[idx]);
			final_point_positions.push(pool.positions[idx]);
		}
	}
	for v in out_seg_starts.iter_mut().chain(&mut out_seg_ends) {
		*v = vertex_remap[*v];
	}

	// Remap smooth pairs across split endpoints.
	let remap_handle = |handle: HandleId| -> Option<HandleId> {
		let seg = match handle.ty {
			super::misc::HandleType::Primary => first_piece_of.get(&handle.segment).copied()?,
			super::misc::HandleType::End => last_piece_of.get(&handle.segment).copied()?,
		};
		Some(HandleId { segment: seg, ty: handle.ty })
	};
	let smooth_pairs: Vec<[HandleId; 2]> = working
		.smooth_pairs
		.iter()
		.filter_map(|&[a, b]| Some([remap_handle(a)?, remap_handle(b)?]))
		.collect();

	SplitGraphOutput {
		intersection_count: created_intersections.len() + merged_vertices,
		intersection_points,
		working: Some(WorkingVector {
			point_ids: final_point_ids,
			point_positions: final_point_positions,
			segment_ids: out_seg_ids,
			segment_start: out_seg_starts,
			segment_end: out_seg_ends,
			segment_handles: out_seg_handles,
			segment_begins_path: out_seg_begins,
			smooth_pairs,
		}),
	}
}

/// Lists all geometric intersection points (crossings, self-intersections, T-junctions, and
/// endpoints of overlapping stretches) in `(vector, paths)` in sweep order (top-to-bottom,
/// then left-to-right), without modifying the vector or counting a shape's own smooth corners.
pub fn find_intersection_points(vector: &Vector, paths: &List<Path>, tolerance: f64) -> Vec<DVec2> {
	let working = WorkingVector::flatten(vector, paths);
	split_working_graph(&working, tolerance).intersection_points
}

/// Splits all intersecting and self-intersecting segments in `(vector, paths)` into shared vertices
/// and shared edges so adjacent closed regions share exact half-edges.
///
/// - Handles curve-curve, line-line, line-curve, self-intersection, multi-way crossings, T-junctions,
///   and endpoint touches within `tolerance`.
/// - Preserves original `PointId`s for unmerged anchors and original `SegmentId`s for untouched segments.
/// - Never emits NaN/infinite coordinates, zero-length degenerate segments, or duplicate coincident edges.
pub fn split_at_intersections(vector: &mut Vector, paths: &mut List<Path>, tolerance: f64) -> TopologySplitResult {
	let working = WorkingVector::flatten(vector, paths);
	let split = split_working_graph(&working, tolerance);
	let Some(out_working) = split.working else {
		let regions = vector.construct_face_regions(paths);
		return TopologySplitResult {
			modified: false,
			intersection_count: 0,
			regions,
		};
	};

	out_working.reweave(vector, paths);

	// Normalize winding for simple loops so face construction is deterministic.
	if vector.use_face_fill(paths) {
		vector.normalize_winding_directions(paths);
	}

	let regions = vector.construct_face_regions(paths);
	TopologySplitResult {
		modified: true,
		intersection_count: split.intersection_count,
		regions,
	}
}

/// Builds a [`VectorModification`] that replaces the geometry of an empty-input Path node with
/// the split topology of `(vector, paths)`, preserving any existing `region_fills` whose `FaceId`
/// still exists (or mapping old region fills by interior sample point containment onto the new faces).
pub fn split_modification_from_vector(
	vector: &Vector,
	paths: &List<Path>,
	existing_region_fills: &HashMap<FaceId, Color>,
	tolerance: f64,
) -> (VectorModification, TopologySplitResult) {
	// Capture old face regions + colors so existing fills can be carried over by interior point containment.
	let old_regions_with_colors: Vec<(FaceRegion, Color)> = if existing_region_fills.is_empty() {
		Vec::new()
	} else {
		vector
			.construct_face_regions(paths)
			.into_iter()
			.filter_map(|region| existing_region_fills.get(&region.id).copied().map(|color| (region, color)))
			.collect()
	};

	let mut split_vector = vector.clone();
	let mut split_paths = paths.clone();
	let result = split_at_intersections(&mut split_vector, &mut split_paths, tolerance);

	let mut modification = VectorModification::create_from_vector(&split_vector, &split_paths);

	// Carry forward region fills: exact FaceId match first, then interior sample point containment.
	for new_region in &result.regions {
		if let Some(&color) = existing_region_fills.get(&new_region.id) {
			modification.modify(&VectorModificationType::SetRegionFill {
				region: new_region.id,
				color: Some(color),
			});
			continue;
		}
		let sample = kurbo::Point::new(new_region.interior_point.x, new_region.interior_point.y);
		if let Some((_, color)) = old_regions_with_colors.iter().find(|(old_region, _)| old_region.path.winding(sample) != 0) {
			modification.modify(&VectorModificationType::SetRegionFill {
				region: new_region.id,
				color: Some(*color),
			});
		}
	}

	(modification, result)
}

#[derive(Clone, Copy, Debug)]
enum GapBridgeKind {
	EndpointToEndpoint { u: usize, v: usize },
	EndpointToVertex { u: usize, target_v: usize },
	EndpointToSegment { u: usize, target_pos: DVec2 },
}

#[derive(Clone, Copy, Debug)]
struct GapBridgeCandidate {
	kind: GapBridgeKind,
	dist: f64,
	score: f64,
}

/// Automatically detects and bridges small gaps (`<= gap_tolerance`) between open endpoints
/// (endpoint-to-endpoint or endpoint-to-nearby-segment projection) and rebuilds planar face
/// regions while keeping existing closed shared boundaries strictly seamless (`< 1e-12`).
///
/// When `gap_tolerance <= 0.0` (or non-finite), leaves `(vector, paths)` 100% unchanged and
/// returns the exact existing [`FaceRegion`] list.
pub fn close_small_gaps(vector: &mut Vector, paths: &mut List<Path>, gap_tolerance: f64, topology_tolerance: f64) -> GapClosingResult {
	if !gap_tolerance.is_finite() || gap_tolerance <= 0.0 {
		return GapClosingResult {
			modified: false,
			bridged_gap_count: 0,
			intersection_count: 0,
			regions: vector.construct_face_regions(paths),
		};
	}

	let initial_working = WorkingVector::flatten(vector, paths);
	let initial_split = split_working_graph(&initial_working, topology_tolerance);
	let mut working = initial_split.working.unwrap_or(initial_working);
	let tol = effective_tolerance(&working, topology_tolerance);

	let seg_count = working.segment_ids.len();
	let point_count = working.point_positions.len();
	if seg_count == 0 || point_count == 0 {
		return GapClosingResult {
			modified: false,
			bridged_gap_count: 0,
			intersection_count: 0,
			regions: vector.construct_face_regions(paths),
		};
	}

	let segments: Vec<Option<PathSeg>> = (0..seg_count)
		.map(|i| working_segment(&working, i).filter(|&seg| !is_degenerate_segment(seg, tol)))
		.collect();

	// Count incident non-degenerate segments per vertex to identify open endpoints (degree == 1).
	let mut degree = vec![0_usize; point_count];
	let mut incident_seg = vec![usize::MAX; point_count];
	for (i, seg) in segments.iter().enumerate() {
		if seg.is_none() {
			continue;
		}
		let s = working.segment_start[i];
		let e = working.segment_end[i];
		if s < point_count {
			degree[s] += 1;
			incident_seg[s] = i;
		}
		if e < point_count && e != s {
			degree[e] += 1;
			incident_seg[e] = i;
		}
	}

	let open_endpoints: Vec<usize> = (0..point_count)
		.filter(|&v| degree[v] == 1 && working.point_positions[v].is_finite())
		.collect();
	if open_endpoints.is_empty() {
		return GapClosingResult {
			modified: false,
			bridged_gap_count: 0,
			intersection_count: 0,
			regions: vector.construct_face_regions(paths),
		};
	}

	let mut candidates: Vec<GapBridgeCandidate> = Vec::new();

	// 1. Endpoint-to-endpoint candidates (e.g. C-shaped gaps or multi-gap contours).
	for (idx_a, &u) in open_endpoints.iter().enumerate() {
		let pos_u = working.point_positions[u];
		let u_seg = incident_seg[u];
		for &v in &open_endpoints[(idx_a + 1)..] {
			let pos_v = working.point_positions[v];
			// Do not bridge the two ends of a single straight line segment (zero-area duplicate edge).
			if u_seg == incident_seg[v] && matches!(working.segment_handles.get(u_seg), Some(BezierHandles::Linear)) {
				continue;
			}
			let dist = pos_u.distance(pos_v);
			if dist > tol && dist <= gap_tolerance {
				candidates.push(GapBridgeCandidate {
					kind: GapBridgeKind::EndpointToEndpoint { u, v },
					dist,
					score: dist,
				});
			}
		}
	}

	// 2. Endpoint-to-segment projection candidates (e.g. T-junction micro-gaps).
	// Give endpoint-to-endpoint a mild 15% score preference so a C-gap closes cleanly between
	// its two open ends rather than creating a tiny spur onto an adjacent edge.
	const PROJECTION_SCORE_FACTOR: f64 = 1.15;
	let bboxes: Vec<Option<Rect>> = segments.iter().map(|seg| seg.map(|s| expanded_control_box(s, gap_tolerance))).collect();

	for &u in &open_endpoints {
		let pos_u = working.point_positions[u];
		let pt_u = kurbo::Point::new(pos_u.x, pos_u.y);
		let u_seg = incident_seg[u];
		let u_neighbor = if working.segment_start[u_seg] == u {
			working.segment_end[u_seg]
		} else {
			working.segment_start[u_seg]
		};

		for (seg_idx, seg_opt) in segments.iter().enumerate() {
			if seg_idx == u_seg {
				continue;
			}
			let (Some(seg), Some(bbox)) = (*seg_opt, bboxes[seg_idx]) else { continue };
			if !bbox.contains(pt_u) {
				continue;
			}
			let sv = working.segment_start[seg_idx];
			let ev = working.segment_end[seg_idx];
			if sv == u || ev == u {
				continue;
			}

			let (t, dist) = nearest_param_on_segment(seg, pos_u);
			if !dist.is_finite() || dist <= tol || dist > gap_tolerance {
				continue;
			}

			let proj = point_to_dvec2(seg.eval(t));
			if !proj.is_finite() {
				continue;
			}

			let dist_to_start = proj.distance(working.point_positions[sv]);
			let dist_to_end = proj.distance(working.point_positions[ev]);
			if t <= PARAM_SPLIT_EPSILON || dist_to_start <= tol {
				if degree[sv] != 1 && sv != u_neighbor {
					candidates.push(GapBridgeCandidate {
						kind: GapBridgeKind::EndpointToVertex { u, target_v: sv },
						dist,
						score: dist * PROJECTION_SCORE_FACTOR,
					});
				}
			} else if t >= 1.0 - PARAM_SPLIT_EPSILON || dist_to_end <= tol {
				if degree[ev] != 1 && ev != u_neighbor {
					candidates.push(GapBridgeCandidate {
						kind: GapBridgeKind::EndpointToVertex { u, target_v: ev },
						dist,
						score: dist * PROJECTION_SCORE_FACTOR,
					});
				}
			} else {
				candidates.push(GapBridgeCandidate {
					kind: GapBridgeKind::EndpointToSegment { u, target_pos: proj },
					dist,
					score: dist * PROJECTION_SCORE_FACTOR,
				});
			}
		}
	}

	candidates.sort_by(|a, b| a.score.total_cmp(&b.score).then(a.dist.total_cmp(&b.dist)));

	let mut bridged: FxHashSet<usize> = FxHashSet::default();
	let mut bridged_gap_count: usize = 0;

	for candidate in candidates {
		match candidate.kind {
			GapBridgeKind::EndpointToEndpoint { u, v } => {
				if bridged.contains(&u) || bridged.contains(&v) {
					continue;
				}
				working.segment_ids.push(SegmentId::generate());
				working.segment_start.push(u);
				working.segment_end.push(v);
				working.segment_handles.push(BezierHandles::Linear);
				working.segment_begins_path.push(true);
				bridged.insert(u);
				bridged.insert(v);
				bridged_gap_count += 1;
			}
			GapBridgeKind::EndpointToVertex { u, target_v } => {
				if bridged.contains(&u) {
					continue;
				}
				working.segment_ids.push(SegmentId::generate());
				working.segment_start.push(u);
				working.segment_end.push(target_v);
				working.segment_handles.push(BezierHandles::Linear);
				working.segment_begins_path.push(true);
				bridged.insert(u);
				bridged_gap_count += 1;
			}
			GapBridgeKind::EndpointToSegment { u, target_pos } => {
				if bridged.contains(&u) {
					continue;
				}
				let new_v = working.point_positions.len();
				working.point_ids.push(PointId::generate());
				working.point_positions.push(target_pos);
				working.segment_ids.push(SegmentId::generate());
				working.segment_start.push(u);
				working.segment_end.push(new_v);
				working.segment_handles.push(BezierHandles::Linear);
				working.segment_begins_path.push(true);
				bridged.insert(u);
				bridged_gap_count += 1;
			}
		}
	}

	if bridged_gap_count == 0 {
		return GapClosingResult {
			modified: false,
			bridged_gap_count: 0,
			intersection_count: 0,
			regions: vector.construct_face_regions(paths),
		};
	}

	// Split any target segments touched by T-junction bridges and weld shared vertices cleanly.
	let final_split = split_working_graph(&working, topology_tolerance);
	let final_working = final_split.working.unwrap_or(working);
	final_working.reweave(vector, paths);

	// Normalize simple loop winding so a newly closed C-gap contour is always fillable regardless
	// of whether the original open stroke was drawn clockwise or counter-clockwise.
	vector.normalize_winding_directions(paths);

	let regions = vector.construct_face_regions(paths);
	GapClosingResult {
		modified: true,
		bridged_gap_count,
		intersection_count: initial_split.intersection_count + final_split.intersection_count,
		regions,
	}
}

/// Non-destructively computes fillable planar [`FaceRegion`]s after closing small gaps within
/// `gap_tolerance`. When `gap_tolerance <= 0.0`, delegates directly to `vector.construct_face_regions`.
pub fn construct_face_regions_with_gap_closing(vector: &Vector, paths: &List<Path>, gap_tolerance: f64, topology_tolerance: f64) -> Vec<FaceRegion> {
	if !gap_tolerance.is_finite() || gap_tolerance <= 0.0 {
		return vector.construct_face_regions(paths);
	}
	let mut cloned_vector = vector.clone();
	let mut cloned_paths = paths.clone();
	close_small_gaps(&mut cloned_vector, &mut cloned_paths, gap_tolerance, topology_tolerance).regions
}

/// Non-destructively finds the smallest-area bounded [`FaceRegion`] containing `point` after
/// closing small gaps within `gap_tolerance`, returning `(region, bridged_gap_count)`.
pub fn face_region_at_point_with_gap_closing(
	vector: &Vector,
	paths: &List<Path>,
	point: DVec2,
	gap_tolerance: f64,
	topology_tolerance: f64,
) -> Option<(FaceRegion, usize)> {
	if !point.is_finite() {
		return None;
	}
	let pt = kurbo::Point::new(point.x, point.y);
	if !gap_tolerance.is_finite() || gap_tolerance <= 0.0 {
		return vector
			.construct_face_regions(paths)
			.into_iter()
			.filter(|region| kurbo::Shape::winding(&region.path, pt) != 0)
			.min_by(|a, b| a.area.total_cmp(&b.area))
			.map(|region| (region, 0));
	}
	let mut cloned_vector = vector.clone();
	let mut cloned_paths = paths.clone();
	let result = close_small_gaps(&mut cloned_vector, &mut cloned_paths, gap_tolerance, topology_tolerance);
	let bridged = result.bridged_gap_count;
	result
		.regions
		.into_iter()
		.filter(|region| kurbo::Shape::winding(&region.path, pt) != 0)
		.min_by(|a, b| a.area.total_cmp(&b.area))
		.map(|region| (region, bridged))
}

/// Builds a [`VectorModification`] that closes small gaps within `gap_tolerance` and preserves
/// any existing `region_fills` (by exact [`FaceId`] or interior sample point containment).
pub fn close_gaps_modification_from_vector(
	vector: &Vector,
	paths: &List<Path>,
	existing_region_fills: &HashMap<FaceId, Color>,
	gap_tolerance: f64,
	topology_tolerance: f64,
) -> (VectorModification, GapClosingResult) {
	let old_regions_with_colors: Vec<(FaceRegion, Color)> = if existing_region_fills.is_empty() {
		Vec::new()
	} else {
		vector
			.construct_face_regions(paths)
			.into_iter()
			.filter_map(|region| existing_region_fills.get(&region.id).copied().map(|color| (region, color)))
			.collect()
	};

	let mut closed_vector = vector.clone();
	let mut closed_paths = paths.clone();
	let result = close_small_gaps(&mut closed_vector, &mut closed_paths, gap_tolerance, topology_tolerance);

	let mut modification = VectorModification::create_from_vector(&closed_vector, &closed_paths);

	for new_region in &result.regions {
		if let Some(&color) = existing_region_fills.get(&new_region.id) {
			modification.modify(&VectorModificationType::SetRegionFill {
				region: new_region.id,
				color: Some(color),
			});
			continue;
		}
		let sample = kurbo::Point::new(new_region.interior_point.x, new_region.interior_point.y);
		if let Some((_, color)) = old_regions_with_colors.iter().find(|(old_region, _)| old_region.path.winding(sample) != 0) {
			modification.modify(&VectorModificationType::SetRegionFill {
				region: new_region.id,
				color: Some(*color),
			});
		}
	}

	(modification, result)
}

/// Computes an interior point strictly inside a bounded closed `BezPath` (with optional holes),
/// suitable for stable region-fill carry-over and hit testing.
pub(crate) fn compute_face_interior_point(path: &kurbo::BezPath) -> DVec2 {
	let bbox = path.bounding_box();
	if !bbox.x0.is_finite() || !bbox.y0.is_finite() || !bbox.x1.is_finite() || !bbox.y1.is_finite() {
		return DVec2::ZERO;
	}
	let center = bbox.center();
	if path.winding(center) != 0 {
		return point_to_dvec2(center);
	}

	// Probe an odd-spaced grid inside the bounding box.
	for divs in [4_usize, 8, 16] {
		for ix in 1..divs {
			let u = ix as f64 / divs as f64;
			let x = bbox.x0 + (bbox.x1 - bbox.x0) * u;
			for iy in 1..divs {
				let v = iy as f64 / divs as f64;
				let y = bbox.y0 + (bbox.y1 - bbox.y0) * v;
				let pt = kurbo::Point::new(x, y);
				if path.winding(pt) != 0 {
					return DVec2::new(x, y);
				}
			}
		}
	}

	// Offset slightly inward from the first segment's midpoint along its left/right normal.
	if let Some(seg) = path.segments().next() {
		let mid = point_to_dvec2(seg.eval(0.5));
		let tan = point_to_dvec2(seg.eval(0.55)) - point_to_dvec2(seg.eval(0.45));
		if let Some(dir) = tan.try_normalize() {
			let normal = DVec2::new(-dir.y, dir.x);
			let step = (bbox.width().hypot(bbox.height()) * 1e-3).max(1e-3);
			for sign in [1.0, -1.0] {
				let candidate = mid + normal * (step * sign);
				if path.winding(kurbo::Point::new(candidate.x, candidate.y)) != 0 {
					return candidate;
				}
			}
		}
		return mid;
	}
	point_to_dvec2(center)
}

/// Returns the shared segments (by `SegmentId`) between two face regions.
pub fn shared_boundary_segments(a: &FaceRegion, b: &FaceRegion) -> Vec<SegmentId> {
	let b_segs: FxHashSet<SegmentId> = b.boundary_segments.iter().copied().collect();
	let mut shared: Vec<SegmentId> = a.boundary_segments.iter().copied().filter(|id| b_segs.contains(id)).collect();
	shared.sort();
	shared.dedup();
	shared
}

/// Verifies that every shared boundary segment between adjacent face regions evaluates to the
/// exact same curve geometry (identical endpoints and control points up to direction reversal),
/// returning the maximum deviation in local units.
pub fn max_shared_boundary_gap(vector: &Vector, paths: &List<Path>) -> f64 {
	let regions = vector.construct_face_regions(paths);
	let mut seg_to_face_curves: BTreeMap<SegmentId, Vec<PathSeg>> = BTreeMap::new();
	for region in &regions {
		for (&seg_id, &seg) in region.boundary_segments.iter().zip(&region.boundary_curves) {
			seg_to_face_curves.entry(seg_id).or_default().push(seg);
		}
	}

	let mut max_gap = 0.0_f64;
	for curves in seg_to_face_curves.values() {
		if curves.len() < 2 {
			continue;
		}
		let reference = curves[0];
		for &other in &curves[1..] {
			let d_same = point_to_dvec2(reference.start()).distance(point_to_dvec2(other.start()))
				+ point_to_dvec2(reference.end()).distance(point_to_dvec2(other.end()));
			let d_rev = point_to_dvec2(reference.start()).distance(point_to_dvec2(other.end()))
				+ point_to_dvec2(reference.end()).distance(point_to_dvec2(other.start()));
			let oriented = if d_same <= d_rev { other } else { other.reverse() };
			for step in 0..=8 {
				let t = step as f64 / 8.0;
				let gap = point_to_dvec2(reference.eval(t)).distance(point_to_dvec2(oriented.eval(t)));
				max_gap = max_gap.max(gap);
			}
		}
	}
	max_gap
}

/// Helper to build a vector & paths from a list of `PathSeg` contours for testing/convenience.
#[allow(dead_code)]
pub(crate) fn segment_handles_relative(segment: &PathSeg) -> [Option<DVec2>; 2] {
	let handles = segment_to_handles(segment);
	let start = point_to_dvec2(segment.start());
	let end = point_to_dvec2(segment.end());
	[handles.start().map(|h| h - start), handles.end().map(|h| h - end)]
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::vector::VectorModificationType;
	use core_types::Color;
	use kurbo::{BezPath, Point};

	fn build_vector_from_paths(paths: &[BezPath]) -> (Vector, List<Path>) {
		let mut combined = BezPath::new();
		for bez in paths {
			for el in bez.elements() {
				combined.push(*el);
			}
		}
		Vector::from_bezpath(&combined)
	}

	fn rect_path(x0: f64, y0: f64, x1: f64, y1: f64) -> BezPath {
		let mut p = BezPath::new();
		p.move_to(Point::new(x0, y0));
		p.line_to(Point::new(x1, y0));
		p.line_to(Point::new(x1, y1));
		p.line_to(Point::new(x0, y1));
		p.close_path();
		p
	}

	fn line_path(x0: f64, y0: f64, x1: f64, y1: f64) -> BezPath {
		let mut p = BezPath::new();
		p.move_to(Point::new(x0, y0));
		p.line_to(Point::new(x1, y1));
		p
	}

	#[test]
	fn rect_with_crossing_chord_splits_into_two_adjacent_faces_with_shared_boundary() {
		// Square [0,100]^2 crossed by a vertical line x=50 from y=-20 to y=120
		let (mut vector, mut paths) = build_vector_from_paths(&[rect_path(0., 0., 100., 100.), line_path(50., -20., 50., 120.)]);
		let result = split_at_intersections(&mut vector, &mut paths, DEFAULT_TOPOLOGY_TOLERANCE);

		assert!(result.modified, "crossing chord should modify topology");
		assert!(result.intersection_count >= 2, "expected at least 2 intersections, got {}", result.intersection_count);
		assert_eq!(result.regions.len(), 2, "expected 2 adjacent planar regions");

		let shared = shared_boundary_segments(&result.regions[0], &result.regions[1]);
		assert_eq!(shared.len(), 1, "two halves must share exactly one interior boundary segment");
		assert!(max_shared_boundary_gap(&vector, &paths) < 1e-12, "shared boundary must have zero gap");
		assert!(vector.anchor_positions(&paths).iter().all(|p| p.is_finite()), "no NaN anchors");
		assert!(vector.segment_iter(&paths).all(|(_, seg, _, _)| seg.start().is_finite() && seg.end().is_finite()));
	}

	#[test]
	fn moving_shared_anchor_and_handle_keeps_zero_gap_and_preserves_face_ids() {
		// Square [0,100]^2 split by vertical chord at x=50
		let (mut vector, mut paths) = build_vector_from_paths(&[rect_path(0., 0., 100., 100.), line_path(50., 0., 50., 100.)]);
		let result = split_at_intersections(&mut vector, &mut paths, DEFAULT_TOPOLOGY_TOLERANCE);
		assert_eq!(result.regions.len(), 2);

		let shared = shared_boundary_segments(&result.regions[0], &result.regions[1]);
		assert_eq!(shared.len(), 1);
		let shared_seg = shared[0];
		let (start_pt, end_pt, _) = vector.segment_points_from_id(&paths, shared_seg).expect("shared segment endpoints");

		let face_a_id = result.regions[0].id;
		let face_b_id = result.regions[1].id;
		assert_ne!(face_a_id, face_b_id);

		// Apply anchor move + handle bend on the shared boundary via VectorModification
		let mut modification = VectorModification::create_from_vector(&vector, &paths);
		modification.modify(&VectorModificationType::SetRegionFill {
			region: face_a_id,
			color: Some(Color::RED),
		});
		modification.modify(&VectorModificationType::SetRegionFill {
			region: face_b_id,
			color: Some(Color::BLUE),
		});
		modification.modify(&VectorModificationType::ApplyPointDelta {
			point: start_pt,
			delta: DVec2::new(12.0, -4.0),
		});
		modification.modify(&VectorModificationType::SetHandlePosition {
			handle: HandleId::primary(shared_seg),
			relative_position: DVec2::new(25.0, 30.0),
		});
		modification.modify(&VectorModificationType::SetHandlePosition {
			handle: HandleId::end(shared_seg),
			relative_position: DVec2::new(-20.0, -25.0),
		});

		let mut edited_vector = Vector::default();
		let mut edited_paths = List::new();
		modification.apply(&mut edited_vector, &mut edited_paths);

		let edited_regions = edited_vector.construct_face_regions(&edited_paths);
		assert_eq!(edited_regions.len(), 2, "dragging shared boundary must keep both regions closed");
		assert!(edited_regions.iter().any(|r| r.id == face_a_id), "Face A ID must stay stable");
		assert!(edited_regions.iter().any(|r| r.id == face_b_id), "Face B ID must stay stable");
		assert!(
			max_shared_boundary_gap(&edited_vector, &edited_paths) < 1e-12,
			"curved shared boundary must remain strictly seamless with zero gap"
		);

		// Verify the shared anchor actually moved and end_pt stayed connected
		let moved_start = edited_vector
			.index_of_point_id(start_pt)
			.and_then(|idx| edited_vector.position(idx as usize))
			.unwrap();
		assert!(moved_start.abs_diff_eq(DVec2::new(62.0, -4.0), 1e-6) || moved_start.abs_diff_eq(DVec2::new(62.0, 96.0), 1e-6));
		assert!(edited_vector.index_of_point_id(end_pt).is_some());
	}

	#[test]
	fn overlapping_rectangles_produce_three_regions_with_shared_boundaries() {
		let (mut vector, mut paths) = build_vector_from_paths(&[rect_path(0., 0., 100., 100.), rect_path(50., 0., 150., 100.)]);
		let result = split_at_intersections(&mut vector, &mut paths, DEFAULT_TOPOLOGY_TOLERANCE);
		assert!(result.modified);
		assert_eq!(result.regions.len(), 3, "two overlapping rectangles form left, middle, right regions");
		assert!(max_shared_boundary_gap(&vector, &paths) < 1e-12);
	}

	#[test]
	fn cubic_self_intersection_figure_eight_splits_into_two_faces() {
		// Closed cubic loop that crosses itself to form a figure-8
		let mut p = BezPath::new();
		p.move_to(Point::new(0.0, 0.0));
		p.curve_to(Point::new(150.0, 150.0), Point::new(150.0, -50.0), Point::new(0.0, 100.0));
		p.close_path();

		let (mut vector, mut paths) = build_vector_from_paths(&[p]);
		let result = split_at_intersections(&mut vector, &mut paths, DEFAULT_TOPOLOGY_TOLERANCE);
		assert!(result.modified, "figure-8 self-intersection should split");
		assert!(result.regions.len() >= 2, "figure-8 should produce at least 2 closed regions, got {}", result.regions.len());
		assert!(max_shared_boundary_gap(&vector, &paths) < 1e-12);
	}

	#[test]
	fn multi_way_three_lines_crossing_at_one_point_and_t_junctions() {
		// Square crossed by horizontal, vertical, and diagonal all meeting at (50, 50)
		let (mut vector, mut paths) = build_vector_from_paths(&[
			rect_path(0., 0., 100., 100.),
			line_path(0., 50., 100., 50.),
			line_path(50., 0., 50., 100.),
			line_path(0., 0., 100., 100.),
		]);
		let result = split_at_intersections(&mut vector, &mut paths, DEFAULT_TOPOLOGY_TOLERANCE);
		assert!(result.modified);
		assert_eq!(result.regions.len(), 6, "square split by H + V + diagonal should yield 6 regions");
		assert!(max_shared_boundary_gap(&vector, &paths) < 1e-12);
		assert!(vector.anchor_positions(&paths).iter().all(|p| p.is_finite()));
	}

	#[test]
	fn curved_bezier_crossing_and_serde_round_trip() {
		let mut curve = BezPath::new();
		curve.move_to(Point::new(50., -10.));
		curve.curve_to(Point::new(80., 30.), Point::new(20., 70.), Point::new(50., 110.));
		let (vector, paths) = build_vector_from_paths(&[rect_path(0., 0., 100., 100.), curve]);
		let (mut modification, result) = split_modification_from_vector(&vector, &paths, &HashMap::new(), DEFAULT_TOPOLOGY_TOLERANCE);
		assert_eq!(result.regions.len(), 2, "curved S-stroke across square should yield 2 regions");

		modification.modify(&VectorModificationType::SetRegionFill {
			region: result.regions[0].id,
			color: Some(Color::GREEN),
		});
		modification.modify(&VectorModificationType::SetRegionFill {
			region: result.regions[1].id,
			color: Some(Color::YELLOW),
		});

		// Round-trip through serde JSON (same format used in legacy JSON and TaggedValue)
		let json = serde_json::to_string(&modification).expect("serialize VectorModification");
		let restored: VectorModification = serde_json::from_str(&json).expect("deserialize VectorModification");
		assert_eq!(restored.region_fills().len(), 2);
		assert_eq!(restored.region_fills().get(&result.regions[0].id), Some(&Color::GREEN));
		assert_eq!(restored.region_fills().get(&result.regions[1].id), Some(&Color::YELLOW));

		let mut restored_vector = Vector::default();
		let mut restored_paths = List::new();
		restored.apply(&mut restored_vector, &mut restored_paths);
		assert_eq!(restored_vector.construct_face_regions(&restored_paths).len(), 2);
		assert!(max_shared_boundary_gap(&restored_vector, &restored_paths) < 1e-12);
	}

	#[test]
	fn find_intersection_points_matches_crossing_and_overlap_semantics() {
		// Shape's own anchors are not crossings
		let (rect_vec, rect_paths) = build_vector_from_paths(&[rect_path(0., 0., 100., 100.)]);
		assert!(find_intersection_points(&rect_vec, &rect_paths, DEFAULT_TOPOLOGY_TOLERANCE).is_empty());

		// Two crossing lines
		let (cross_vec, cross_paths) = build_vector_from_paths(&[line_path(0., 0., 100., 100.), line_path(0., 100., 100., 0.)]);
		let pts = find_intersection_points(&cross_vec, &cross_paths, DEFAULT_TOPOLOGY_TOLERANCE);
		assert_eq!(pts.len(), 1);
		assert!(pts[0].distance(DVec2::new(50., 50.)) < 1e-6);

		// Coincident open lines return the two ends of the shared stretch
		let (coinc_vec, coinc_paths) = build_vector_from_paths(&[line_path(0., 0., 100., 0.), line_path(0., 0., 50., 0.)]);
		let pts = find_intersection_points(&coinc_vec, &coinc_paths, DEFAULT_TOPOLOGY_TOLERANCE);
		assert_eq!(pts.len(), 2);
		assert!(pts[0].distance(DVec2::new(0., 0.)) < 1e-6 && pts[1].distance(DVec2::new(50., 0.)) < 1e-6);

		// Path running along itself lists the two ends of the overlapped stretch
		let mut self_overlap = BezPath::new();
		self_overlap.move_to(Point::new(30., 0.));
		self_overlap.line_to(Point::new(100., 0.));
		self_overlap.line_to(Point::new(100., 50.));
		self_overlap.line_to(Point::new(0., 50.));
		self_overlap.line_to(Point::new(0., 0.));
		self_overlap.line_to(Point::new(70., 0.));
		let (so_vec, so_paths) = build_vector_from_paths(&[self_overlap]);
		let pts = find_intersection_points(&so_vec, &so_paths, DEFAULT_TOPOLOGY_TOLERANCE);
		assert_eq!(pts.len(), 2, "expected 2 overlap-stretch endpoints, got {pts:?}");
		assert!(pts[0].distance(DVec2::new(30., 0.)) < 1e-6 && pts[1].distance(DVec2::new(70., 0.)) < 1e-6);

		// T-junction
		let (tj_vec, tj_paths) = build_vector_from_paths(&[line_path(0., 0., 100., 0.), line_path(50., 0., 50., 50.)]);
		let pts = find_intersection_points(&tj_vec, &tj_paths, DEFAULT_TOPOLOGY_TOLERANCE);
		assert_eq!(pts.len(), 1);
		assert!(pts[0].distance(DVec2::new(50., 0.)) < 1e-6);
	}

	#[test]
	fn far_from_origin_split_preserves_local_area_accuracy_and_zero_gap() {
		let ox = 1_000_000.0;
		let oy = 1_000_000.0;
		let (mut vector, mut paths) = build_vector_from_paths(&[rect_path(ox, oy, ox + 10., oy + 10.), line_path(ox + 5., oy - 2., ox + 5., oy + 12.)]);
		let result = split_at_intersections(&mut vector, &mut paths, DEFAULT_TOPOLOGY_TOLERANCE);
		assert!(result.modified);
		assert_eq!(result.regions.len(), 2);
		for region in &result.regions {
			assert!((region.area - 50.0).abs() < 1e-6, "expected area 50.0, got {}", region.area);
		}
		assert!(max_shared_boundary_gap(&vector, &paths) < 1e-12);
	}

	#[test]
	fn close_small_gaps_endpoint_to_endpoint_c_shape() {
		// Open C-shaped rectangle missing a 5-unit gap along the left edge: (0,5) -> (0,0) -> (100,0) -> (100,100) -> (0,100) -> (0,10)
		let mut c_shape = BezPath::new();
		c_shape.move_to(Point::new(0., 5.));
		c_shape.line_to(Point::new(0., 0.));
		c_shape.line_to(Point::new(100., 0.));
		c_shape.line_to(Point::new(100., 100.));
		c_shape.line_to(Point::new(0., 100.));
		c_shape.line_to(Point::new(0., 10.));

		let (mut vector, mut paths) = build_vector_from_paths(&[c_shape]);
		assert!(vector.construct_face_regions(&paths).is_empty(), "open C-shape should have no fillable face initially");

		// gap_tolerance = 0 must keep exact topology unchanged
		let zero_res = close_small_gaps(&mut vector, &mut paths, 0.0, DEFAULT_TOPOLOGY_TOLERANCE);
		assert!(!zero_res.modified);
		assert_eq!(zero_res.bridged_gap_count, 0);
		assert!(zero_res.regions.is_empty());

		// gap_tolerance = 8.0 bridges the 5-unit gap and yields 1 fillable region
		let res = close_small_gaps(&mut vector, &mut paths, 8.0, DEFAULT_TOPOLOGY_TOLERANCE);
		assert!(res.modified);
		assert_eq!(res.bridged_gap_count, 1);
		assert_eq!(res.regions.len(), 1, "bridged C-shape should produce 1 fillable face region");
		assert!((res.regions[0].area - 10_000.0).abs() < 1e-4, "expected area 10000, got {}", res.regions[0].area);
		assert_ne!(res.regions[0].path.winding(Point::new(50., 50.)), 0, "interior point (50,50) must be inside closed region");
	}

	#[test]
	fn close_small_gaps_endpoint_to_edge_t_junction() {
		// Closed square [0,100]^2 with an interior vertical divider x=50 that stops 4 units short of the bottom edge (y=96)
		let (mut vector, mut paths) = build_vector_from_paths(&[rect_path(0., 0., 100., 100.), line_path(50., 0., 50., 96.)]);
		let res = close_small_gaps(&mut vector, &mut paths, 8.0, DEFAULT_TOPOLOGY_TOLERANCE);

		assert!(res.modified);
		assert_eq!(res.bridged_gap_count, 1);
		assert_eq!(res.regions.len(), 2, "T-gap closure should split rectangle into 2 fillable halves");
		let shared = shared_boundary_segments(&res.regions[0], &res.regions[1]);
		assert!(!shared.is_empty(), "adjacent halves must share boundary segments");
		assert!(max_shared_boundary_gap(&vector, &paths) < 1e-12, "shared boundary must remain seamless");
	}

	#[test]
	fn close_small_gaps_double_gap_closure() {
		// Two separate U-halves of a [0,100]^2 square with 4-unit gaps at both top (x=48..52) and bottom (x=48..52)
		let mut left_half = BezPath::new();
		left_half.move_to(Point::new(48., 0.));
		left_half.line_to(Point::new(0., 0.));
		left_half.line_to(Point::new(0., 100.));
		left_half.line_to(Point::new(48., 100.));

		let mut right_half = BezPath::new();
		right_half.move_to(Point::new(52., 0.));
		right_half.line_to(Point::new(100., 0.));
		right_half.line_to(Point::new(100., 100.));
		right_half.line_to(Point::new(52., 100.));

		let (mut vector, mut paths) = build_vector_from_paths(&[left_half, right_half]);
		assert!(vector.construct_face_regions(&paths).is_empty());

		let res = close_small_gaps(&mut vector, &mut paths, 6.0, DEFAULT_TOPOLOGY_TOLERANCE);
		assert!(res.modified);
		assert_eq!(res.bridged_gap_count, 2, "both 4-unit gaps should be bridged");
		assert_eq!(res.regions.len(), 1);
		assert!((res.regions[0].area - 10_000.0).abs() < 1e-4);
	}

	#[test]
	fn close_small_gaps_exceeding_tolerance_does_not_connect() {
		// Open C-shape with a 20-unit gap
		let mut c_shape = BezPath::new();
		c_shape.move_to(Point::new(0., 10.));
		c_shape.line_to(Point::new(0., 0.));
		c_shape.line_to(Point::new(100., 0.));
		c_shape.line_to(Point::new(100., 100.));
		c_shape.line_to(Point::new(0., 100.));
		c_shape.line_to(Point::new(0., 30.));

		let (mut vector, mut paths) = build_vector_from_paths(&[c_shape]);
		let res = close_small_gaps(&mut vector, &mut paths, 10.0, DEFAULT_TOPOLOGY_TOLERANCE);
		assert!(!res.modified, "gap of 20 > tolerance 10 must not be bridged");
		assert_eq!(res.bridged_gap_count, 0);
		assert!(res.regions.is_empty());
	}

	#[test]
	fn close_small_gaps_preserves_existing_closed_shared_boundary_and_zero_tolerance() {
		// Already-split two-half rectangle + a nearby open C-shape with a 4-unit gap
		let mut open_c = BezPath::new();
		open_c.move_to(Point::new(120., 2.));
		open_c.line_to(Point::new(120., 0.));
		open_c.line_to(Point::new(180., 0.));
		open_c.line_to(Point::new(180., 60.));
		open_c.line_to(Point::new(120., 60.));
		open_c.line_to(Point::new(120., 6.));

		let (mut vector, mut paths) = build_vector_from_paths(&[rect_path(0., 0., 100., 100.), line_path(50., 0., 50., 100.), open_c]);
		let split_res = split_at_intersections(&mut vector, &mut paths, DEFAULT_TOPOLOGY_TOLERANCE);
		assert_eq!(split_res.regions.len(), 2);
		assert!(max_shared_boundary_gap(&vector, &paths) < 1e-12);

		// gap_tolerance = 0 keeps exact 2 regions
		let zero_regions = construct_face_regions_with_gap_closing(&vector, &paths, 0.0, DEFAULT_TOPOLOGY_TOLERANCE);
		assert_eq!(zero_regions.len(), 2);

		// Closing the 4-unit gap adds the 3rd region without disturbing the existing shared boundary
		let res = close_small_gaps(&mut vector, &mut paths, 8.0, DEFAULT_TOPOLOGY_TOLERANCE);
		assert!(res.modified);
		assert_eq!(res.bridged_gap_count, 1);
		assert_eq!(res.regions.len(), 3);
		assert!(max_shared_boundary_gap(&vector, &paths) < 1e-12, "existing shared boundary gap must remain < 1e-12");
	}
}
