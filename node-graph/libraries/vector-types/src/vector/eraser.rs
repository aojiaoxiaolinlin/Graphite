//! Pure-Rust geometric vector path eraser (capsule/disk stroke trimming & Bézier splitting).
//!
//! Intersects an eraser brush trajectory (polyline of sample points + radius) against every
//! segment in a [`Vector`], removing portions inside the eraser capsules and splitting affected
//! segments cleanly at exact boundary intersections into editable Bézier subsegments.

use super::flatten::WorkingVector;
use super::misc::{BezierHandles, HandleId, HandleType, point_to_dvec2};
use super::path::Path;
use super::vector_attributes::{FaceId, FaceRegion, PointId, SegmentId};
use super::vector_modification::{VectorModification, VectorModificationType};
use super::vector_types::Vector;
use core_types::Color;
use core_types::list::List;
use glam::DVec2;
use kurbo::{ParamCurve, ParamCurveArclen, PathSeg, Rect, Shape};
use rustc_hash::FxHashMap;
use std::collections::HashMap;

/// Minimum parametric gap below which two adjacent erased intervals are merged.
const MERGE_INTERVAL_EPSILON: f64 = 1e-7;

/// Minimum kept subsegment chord/arc length (in local units) to avoid emitting zero-length slivers.
const MIN_KEPT_SEGMENT_LEN: f64 = 1e-5;

/// Result of erasing vector paths with a brush stroke.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VectorEraseResult {
	/// Whether any segment was trimmed or removed.
	pub modified: bool,
	/// Number of original segments that were partially trimmed or completely removed.
	pub erased_segment_count: usize,
	/// Number of segments remaining after erasure.
	pub remaining_segment_count: usize,
}

#[derive(Clone, Copy, Debug)]
struct Capsule {
	a: DVec2,
	b: DVec2,
	radius: f64,
	radius_sq: f64,
	bbox: Rect,
}

impl Capsule {
	fn new(a: DVec2, b: DVec2, radius: f64) -> Self {
		let bbox = Rect::from_points(kurbo::Point::new(a.x, a.y), kurbo::Point::new(b.x, b.y)).inflate(radius, radius);
		Self {
			a,
			b,
			radius,
			radius_sq: radius * radius,
			bbox,
		}
	}

	/// Squared distance from point `p` to the capsule's spine segment `[a, b]`.
	#[inline]
	fn distance_sq_to_spine(&self, p: DVec2) -> f64 {
		let ab = self.b - self.a;
		let len_sq = ab.length_squared();
		if len_sq <= 1e-24 {
			return p.distance_squared(self.a);
		}
		let u = ((p - self.a).dot(ab) / len_sq).clamp(0.0, 1.0);
		let closest = self.a + ab * u;
		p.distance_squared(closest)
	}

	/// Signed distance to the capsule boundary (`<= 0.0` inside, `> 0.0` outside).
	#[inline]
	fn signed_distance(&self, p: DVec2) -> f64 {
		self.distance_sq_to_spine(p).sqrt() - self.radius
	}
}

fn build_capsules(stroke: &[DVec2], radius: f64) -> Vec<Capsule> {
	let finite_pts: Vec<DVec2> = stroke.iter().copied().filter(|p| p.is_finite()).collect();
	if finite_pts.is_empty() {
		return Vec::new();
	}
	if finite_pts.len() == 1 {
		return vec![Capsule::new(finite_pts[0], finite_pts[0], radius)];
	}
	let mut capsules = Vec::with_capacity(finite_pts.len() - 1);
	for pair in finite_pts.windows(2) {
		capsules.push(Capsule::new(pair[0], pair[1], radius));
	}
	capsules
}

fn segment_control_bbox(segment: PathSeg) -> Rect {
	match segment {
		PathSeg::Line(l) => Rect::from_points(l.p0, l.p1),
		PathSeg::Quad(q) => Rect::from_points(q.p0, q.p1).union(Rect::from_points(q.p1, q.p2)),
		PathSeg::Cubic(c) => Rect::from_points(c.p0, c.p1).union(Rect::from_points(c.p2, c.p3)),
	}
}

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
			PathSeg::Cubic(kurbo::CubicBez::new(
				p0,
				kurbo::Point::new(handle_start.x, handle_start.y),
				kurbo::Point::new(handle_end.x, handle_end.y),
				p3,
			))
		}
	})
}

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

fn is_tiny_subsegment(segment: PathSeg) -> bool {
	let start = point_to_dvec2(segment.start());
	let end = point_to_dvec2(segment.end());
	if !start.is_finite() || !end.is_finite() {
		return true;
	}
	if start.distance(end) > MIN_KEPT_SEGMENT_LEN {
		return false;
	}
	segment.arclen(1e-5) <= MIN_KEPT_SEGMENT_LEN
}

/// Solves `|p0 + d*t - center|^2 <= radius_sq` for `t` in `[0, 1]`.
fn line_disk_interval(p0: DVec2, d: DVec2, center: DVec2, radius_sq: f64) -> Option<(f64, f64)> {
	let f = p0 - center;
	let a = d.length_squared();
	let c = f.length_squared() - radius_sq;
	if a <= 1e-24 {
		return (c <= 0.0).then_some((0.0, 1.0));
	}
	let b = 2.0 * f.dot(d);
	let disc = b * b - 4.0 * a * c;
	if disc < 0.0 {
		return None;
	}
	let sqrt_disc = disc.sqrt();
	let t0 = ((-b - sqrt_disc) / (2.0 * a)).clamp(0.0, 1.0);
	let t1 = ((-b + sqrt_disc) / (2.0 * a)).clamp(0.0, 1.0);
	(t1 > t0 || (t0 == t1 && (p0 + d * t0 - center).length_squared() <= radius_sq)).then_some((t0, t1))
}

/// Intersects a 1D linear inequality `lo <= v0 + dv * t <= hi` with `[t_min, t_max]`.
fn clip_linear_inequality(v0: f64, dv: f64, lo: f64, hi: f64, t_min: &mut f64, t_max: &mut f64) -> bool {
	if dv.abs() <= 1e-18 {
		return v0 >= lo && v0 <= hi;
	}
	let mut a = (lo - v0) / dv;
	let mut b = (hi - v0) / dv;
	if a > b {
		std::mem::swap(&mut a, &mut b);
	}
	*t_min = t_min.max(a);
	*t_max = t_max.min(b);
	*t_min <= *t_max
}

/// Exact analytical erased intervals `[t0, t1]` on a line segment for a single capsule.
fn line_capsule_erased_intervals(line: kurbo::Line, capsule: &Capsule, out: &mut Vec<(f64, f64)>) {
	let p0 = point_to_dvec2(line.p0);
	let p1 = point_to_dvec2(line.p1);
	let d = p1 - p0;

	if let Some(iv) = line_disk_interval(p0, d, capsule.a, capsule.radius_sq) {
		out.push(iv);
	}
	if capsule.a.distance_squared(capsule.b) > 1e-24 {
		if let Some(iv) = line_disk_interval(p0, d, capsule.b, capsule.radius_sq) {
			out.push(iv);
		}
		// Oriented bounding box along spine [a, b] with half-width `radius`.
		let ab = capsule.b - capsule.a;
		let len = ab.length();
		let dir = ab / len;
		let normal = DVec2::new(-dir.y, dir.x);
		let rel = p0 - capsule.a;

		let mut t_min = 0.0_f64;
		let mut t_max = 1.0_f64;
		if clip_linear_inequality(rel.dot(dir), d.dot(dir), 0.0, len, &mut t_min, &mut t_max)
			&& clip_linear_inequality(rel.dot(normal), d.dot(normal), -capsule.radius, capsule.radius, &mut t_min, &mut t_max)
		{
			out.push((t_min, t_max));
		}
	}
}

/// Refines a sign-changing root of `f(t) = 0` on `[a, b]` via bisection to ~1e-13 precision.
fn bisect_root(mut a: f64, mut fa: f64, mut b: f64, f: impl Fn(f64) -> f64) -> f64 {
	for _ in 0..44 {
		let mid = 0.5 * (a + b);
		let fm = f(mid);
		if (fa <= 0.0) == (fm <= 0.0) {
			a = mid;
			fa = fm;
		} else {
			b = mid;
		}
	}
	0.5 * (a + b)
}

/// Finds the approximate minimum of `f(t)` on `[a, b]` via golden-section search (for grazing touches).
fn golden_section_min(mut a: f64, mut b: f64, f: impl Fn(f64) -> f64) -> (f64, f64) {
	const INV_PHI: f64 = 0.618_033_988_749_894_9;
	let mut c = b - (b - a) * INV_PHI;
	let mut d = a + (b - a) * INV_PHI;
	let mut fc = f(c);
	let mut fd = f(d);
	for _ in 0..20 {
		if fc < fd {
			b = d;
			d = c;
			fd = fc;
			c = b - (b - a) * INV_PHI;
			fc = f(c);
		} else {
			a = c;
			c = d;
			fc = fd;
			d = a + (b - a) * INV_PHI;
			fd = f(d);
		}
	}
	let mid = 0.5 * (a + b);
	(mid, f(mid))
}

/// Finds all erased intervals `[t0, t1]` on a curved `PathSeg` against a set of overlapping capsules.
fn curve_capsules_erased_intervals(seg: PathSeg, capsules: &[&Capsule], out: &mut Vec<(f64, f64)>) {
	let min_radius = capsules.iter().map(|c| c.radius).fold(f64::INFINITY, f64::min).max(1e-6);
	let approx_len = seg.arclen(1e-3).max(point_to_dvec2(seg.start()).distance(point_to_dvec2(seg.end())));
	let steps = ((approx_len / (min_radius * 0.25)).ceil() as usize).clamp(16, 256);
	let step_len = approx_len / steps as f64;

	let sdf = |t: f64| -> f64 {
		let p = point_to_dvec2(seg.eval(t));
		capsules.iter().map(|c| c.signed_distance(p)).fold(f64::INFINITY, f64::min)
	};

	// Build adaptive sample list, inserting local minima when a step grazes close to the capsule boundary.
	let mut samples: Vec<(f64, f64)> = Vec::with_capacity(steps + 8);
	let mut prev_t = 0.0;
	let mut prev_f = sdf(0.0);
	samples.push((prev_t, prev_f));

	for k in 1..=steps {
		let t = k as f64 / steps as f64;
		let f = sdf(t);
		if prev_f > 0.0 && f > 0.0 && prev_f.min(f) < step_len * 0.75 {
			let (t_min, f_min) = golden_section_min(prev_t, t, sdf);
			if f_min <= 0.0 {
				samples.push((t_min, f_min));
			}
		}
		samples.push((t, f));
		prev_t = t;
		prev_f = f;
	}

	// Extract erased intervals from sign transitions, refining every boundary with bisection.
	let mut inside_start: Option<f64> = if samples[0].1 <= 0.0 { Some(0.0) } else { None };
	for win in samples.windows(2) {
		let (t0, f0) = win[0];
		let (t1, f1) = win[1];
		let in0 = f0 <= 0.0;
		let in1 = f1 <= 0.0;
		if !in0 && in1 {
			let root = bisect_root(t0, f0, t1, sdf);
			inside_start = Some(root);
		} else if in0 && !in1 {
			let root = bisect_root(t0, f0, t1, sdf);
			let start = inside_start.take().unwrap_or(t0);
			if root > start {
				out.push((start, root));
			}
		}
	}
	if let Some(start) = inside_start {
		out.push((start, 1.0));
	}
}

/// Merges overlapping/adjacent erased intervals and returns their complement in `[0.0, 1.0]`.
fn complement_intervals(mut erased: Vec<(f64, f64)>) -> Vec<(f64, f64)> {
	if erased.is_empty() {
		return vec![(0.0, 1.0)];
	}
	erased.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)));

	let mut merged: Vec<(f64, f64)> = Vec::with_capacity(erased.len());
	for (s, e) in erased {
		let s = s.clamp(0.0, 1.0);
		let e = e.clamp(0.0, 1.0);
		if e < s {
			continue;
		}
		if let Some(last) = merged.last_mut()
			&& s <= last.1 + MERGE_INTERVAL_EPSILON
		{
			last.1 = last.1.max(e);
		} else {
			merged.push((s, e));
		}
	}

	let mut kept = Vec::new();
	let mut cursor = 0.0_f64;
	for (s, e) in merged {
		if s > cursor + MERGE_INTERVAL_EPSILON {
			kept.push((cursor, s));
		}
		cursor = cursor.max(e);
	}
	if 1.0 > cursor + MERGE_INTERVAL_EPSILON {
		kept.push((cursor, 1.0));
	}
	kept
}

/// Erases portions of `(vector, paths)` intersected by the eraser brush `stroke` of `radius`
/// (in local vector coordinates), splitting affected segments at exact intersection boundaries
/// into editable Bézier subsegments while preserving untouched segments, handles, and direction.
pub fn erase_vector_paths(vector: &mut Vector, paths: &mut List<Path>, stroke: &[DVec2], radius: f64) -> VectorEraseResult {
	let working = WorkingVector::flatten(vector, paths);
	let seg_count = working.segment_ids.len();
	if seg_count == 0 || !radius.is_finite() || radius <= 0.0 || stroke.is_empty() {
		return VectorEraseResult {
			modified: false,
			erased_segment_count: 0,
			remaining_segment_count: seg_count,
		};
	}

	let capsules = build_capsules(stroke, radius);
	if capsules.is_empty() {
		return VectorEraseResult {
			modified: false,
			erased_segment_count: 0,
			remaining_segment_count: seg_count,
		};
	}

	let stroke_bbox = capsules.iter().map(|c| c.bbox).reduce(|a, b| a.union(b)).unwrap();

	let mut out_point_ids = working.point_ids.clone();
	let mut out_point_positions = working.point_positions.clone();
	let mut out_seg_ids: Vec<SegmentId> = Vec::with_capacity(seg_count);
	let mut out_seg_starts: Vec<usize> = Vec::with_capacity(seg_count);
	let mut out_seg_ends: Vec<usize> = Vec::with_capacity(seg_count);
	let mut out_seg_handles: Vec<BezierHandles> = Vec::with_capacity(seg_count);
	let mut out_seg_begins: Vec<bool> = Vec::with_capacity(seg_count);

	let mut first_piece_of: FxHashMap<SegmentId, SegmentId> = FxHashMap::default();
	let mut last_piece_of: FxHashMap<SegmentId, SegmentId> = FxHashMap::default();

	let mut erased_segment_count: usize = 0;

	for i in 0..seg_count {
		let orig_id = working.segment_ids[i];
		let orig_start = working.segment_start[i];
		let orig_end = working.segment_end[i];
		let orig_handles = working.segment_handles[i];
		let orig_begins = working.segment_begins_path.get(i).copied().unwrap_or(false);

		let Some(seg) = working_segment(&working, i) else {
			continue;
		};
		let seg_bbox = segment_control_bbox(seg);

		let mut hit_capsules: Vec<&Capsule> = Vec::new();
		if seg_bbox.overlaps(stroke_bbox) {
			for cap in &capsules {
				if seg_bbox.overlaps(cap.bbox) {
					hit_capsules.push(cap);
				}
			}
		}

		if hit_capsules.is_empty() {
			out_seg_ids.push(orig_id);
			out_seg_starts.push(orig_start);
			out_seg_ends.push(orig_end);
			out_seg_handles.push(orig_handles);
			out_seg_begins.push(orig_begins);
			first_piece_of.insert(orig_id, orig_id);
			last_piece_of.insert(orig_id, orig_id);
			continue;
		}

		let mut erased_intervals: Vec<(f64, f64)> = Vec::new();
		match seg {
			PathSeg::Line(line) => {
				for cap in &hit_capsules {
					line_capsule_erased_intervals(line, cap, &mut erased_intervals);
				}
			}
			PathSeg::Quad(_) | PathSeg::Cubic(_) => {
				curve_capsules_erased_intervals(seg, &hit_capsules, &mut erased_intervals);
			}
		}

		if erased_intervals.is_empty() {
			out_seg_ids.push(orig_id);
			out_seg_starts.push(orig_start);
			out_seg_ends.push(orig_end);
			out_seg_handles.push(orig_handles);
			out_seg_begins.push(orig_begins);
			first_piece_of.insert(orig_id, orig_id);
			last_piece_of.insert(orig_id, orig_id);
			continue;
		}

		let kept = complement_intervals(erased_intervals);
		// If the eraser only touched a single boundary point without removing positive length, keep untouched.
		if kept.len() == 1 && kept[0].0 <= MERGE_INTERVAL_EPSILON && kept[0].1 >= 1.0 - MERGE_INTERVAL_EPSILON {
			out_seg_ids.push(orig_id);
			out_seg_starts.push(orig_start);
			out_seg_ends.push(orig_end);
			out_seg_handles.push(orig_handles);
			out_seg_begins.push(orig_begins);
			first_piece_of.insert(orig_id, orig_id);
			last_piece_of.insert(orig_id, orig_id);
			continue;
		}

		erased_segment_count += 1;

		for &(t0, t1) in &kept {
			let sub = seg.subsegment(t0..t1);
			if is_tiny_subsegment(sub) {
				continue;
			}
			let keeps_orig_start = t0 <= MERGE_INTERVAL_EPSILON;
			let keeps_orig_end = t1 >= 1.0 - MERGE_INTERVAL_EPSILON;

			let start_v = if keeps_orig_start {
				orig_start
			} else {
				let idx = out_point_positions.len();
				out_point_ids.push(PointId::generate());
				out_point_positions.push(point_to_dvec2(sub.start()));
				idx
			};
			let end_v = if keeps_orig_end {
				orig_end
			} else {
				let idx = out_point_positions.len();
				out_point_ids.push(PointId::generate());
				out_point_positions.push(point_to_dvec2(sub.end()));
				idx
			};

			let piece_id = SegmentId::generate();
			out_seg_ids.push(piece_id);
			out_seg_starts.push(start_v);
			out_seg_ends.push(end_v);
			out_seg_handles.push(handles_for_subsegment(sub));
			out_seg_begins.push(!keeps_orig_start || orig_begins);

			if keeps_orig_start {
				first_piece_of.insert(orig_id, piece_id);
			}
			if keeps_orig_end {
				last_piece_of.insert(orig_id, piece_id);
			}
		}
	}

	if erased_segment_count == 0 {
		return VectorEraseResult {
			modified: false,
			erased_segment_count: 0,
			remaining_segment_count: seg_count,
		};
	}

	// Prune unreferenced orphan vertices while keeping referenced vertices in stable order.
	let mut referenced = vec![false; out_point_positions.len()];
	for &v in out_seg_starts.iter().chain(&out_seg_ends) {
		referenced[v] = true;
	}
	let mut vertex_remap = vec![usize::MAX; out_point_positions.len()];
	let mut final_point_ids = Vec::new();
	let mut final_point_positions = Vec::new();
	for idx in 0..out_point_positions.len() {
		if referenced[idx] {
			vertex_remap[idx] = final_point_ids.len();
			final_point_ids.push(out_point_ids[idx]);
			final_point_positions.push(out_point_positions[idx]);
		}
	}
	for v in out_seg_starts.iter_mut().chain(&mut out_seg_ends) {
		*v = vertex_remap[*v];
	}

	let remap_handle = |handle: HandleId| -> Option<HandleId> {
		let seg = match handle.ty {
			HandleType::Primary => first_piece_of.get(&handle.segment).copied()?,
			HandleType::End => last_piece_of.get(&handle.segment).copied()?,
		};
		Some(HandleId { segment: seg, ty: handle.ty })
	};
	let smooth_pairs: Vec<[HandleId; 2]> = working
		.smooth_pairs
		.iter()
		.filter_map(|&[a, b]| Some([remap_handle(a)?, remap_handle(b)?]))
		.collect();

	let remaining_segment_count = out_seg_ids.len();
	let out_working = WorkingVector {
		point_ids: final_point_ids,
		point_positions: final_point_positions,
		segment_ids: out_seg_ids,
		segment_start: out_seg_starts,
		segment_end: out_seg_ends,
		segment_handles: out_seg_handles,
		segment_begins_path: out_seg_begins,
		smooth_pairs,
	};
	out_working.reweave(vector, paths);

	VectorEraseResult {
		modified: true,
		erased_segment_count,
		remaining_segment_count,
	}
}

/// Builds a [`VectorModification`] representing `(vector, paths)` after erasing along `stroke`
/// with `radius`, preserving any `existing_region_fills` whose closed face region survives.
pub fn erase_modification_from_vector(
	vector: &Vector,
	paths: &List<Path>,
	existing_region_fills: &HashMap<FaceId, Color>,
	stroke: &[DVec2],
	radius: f64,
) -> (VectorModification, VectorEraseResult) {
	let old_regions_with_colors: Vec<(FaceRegion, Color)> = if existing_region_fills.is_empty() {
		Vec::new()
	} else {
		vector
			.construct_face_regions(paths)
			.into_iter()
			.filter_map(|region| existing_region_fills.get(&region.id).copied().map(|color| (region, color)))
			.collect()
	};

	let mut erased_vector = vector.clone();
	let mut erased_paths = paths.clone();
	let result = erase_vector_paths(&mut erased_vector, &mut erased_paths, stroke, radius);

	let mut modification = VectorModification::create_from_vector(&erased_vector, &erased_paths);

	if !existing_region_fills.is_empty() && result.remaining_segment_count > 0 {
		let new_regions = erased_vector.construct_face_regions(&erased_paths);
		for new_region in &new_regions {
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
	}

	(modification, result)
}

#[cfg(test)]
mod tests {
	use super::*;
	use kurbo::{BezPath, CubicBez, Point};

	fn build_vector_from_paths(paths: &[BezPath]) -> (Vector, List<Path>) {
		let mut combined = BezPath::new();
		for bez in paths {
			for el in bez.elements() {
				combined.push(*el);
			}
		}
		Vector::from_bezpath(&combined)
	}

	fn line_path(x0: f64, y0: f64, x1: f64, y1: f64) -> BezPath {
		let mut p = BezPath::new();
		p.move_to(Point::new(x0, y0));
		p.line_to(Point::new(x1, y1));
		p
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

	#[test]
	fn erase_cross_cut_straight_line_splits_precisely() {
		let (mut vector, mut paths) = build_vector_from_paths(&[line_path(0., 0., 100., 0.)]);
		let stroke = [DVec2::new(50., -20.), DVec2::new(50., 20.)];
		let res = erase_vector_paths(&mut vector, &mut paths, &stroke, 10.0);

		assert!(res.modified);
		assert_eq!(res.erased_segment_count, 1);
		assert_eq!(res.remaining_segment_count, 2);

		let mut segs: Vec<PathSeg> = vector.segment_iter(&paths).map(|(_, seg, _, _)| seg).collect();
		segs.sort_by(|a, b| a.start().x.total_cmp(&b.start().x));
		assert_eq!(segs.len(), 2);

		// Left subsegment: (0,0) -> (40,0)
		assert!(point_to_dvec2(segs[0].start()).distance(DVec2::new(0., 0.)) < 1e-9);
		assert!(point_to_dvec2(segs[0].end()).distance(DVec2::new(40., 0.)) < 1e-9);
		// Right subsegment: (60,0) -> (100,0)
		assert!(point_to_dvec2(segs[1].start()).distance(DVec2::new(60., 0.)) < 1e-9);
		assert!(point_to_dvec2(segs[1].end()).distance(DVec2::new(100., 0.)) < 1e-9);
	}

	#[test]
	fn erase_cross_cut_cubic_bezier_preserves_curve_geometry_and_direction() {
		let orig_cubic = CubicBez::new(Point::new(0., 0.), Point::new(30., 80.), Point::new(70., 80.), Point::new(100., 0.));
		let mut p = BezPath::new();
		p.move_to(orig_cubic.p0);
		p.curve_to(orig_cubic.p1, orig_cubic.p2, orig_cubic.p3);
		let (mut vector, mut paths) = build_vector_from_paths(&[p]);

		// Vertical eraser cutting through the apex at x = 50 with radius 8
		let stroke = [DVec2::new(50., -10.), DVec2::new(50., 100.)];
		let res = erase_vector_paths(&mut vector, &mut paths, &stroke, 8.0);

		assert!(res.modified);
		assert_eq!(res.erased_segment_count, 1);
		assert_eq!(res.remaining_segment_count, 2);

		let segs: Vec<PathSeg> = vector.segment_iter(&paths).map(|(_, seg, _, _)| seg).collect();
		for seg in &segs {
			// Verify direction is preserved (start.x < end.x)
			assert!(seg.start().x < seg.end().x, "direction should remain left-to-right");
			// Verify sampled points on each kept subsegment lie strictly on the original cubic
			for step in 0..=8 {
				let pt = seg.eval(step as f64 / 8.0);
				let nearest = kurbo::ParamCurveNearest::nearest(&orig_cubic, pt, 1e-9);
				assert!(nearest.distance_sq.sqrt() < 1e-6, "kept cubic subsegment must stay on original curve");
			}
			// Verify cut boundary lies outside or right on the eraser capsule boundary (x = 42 or x = 58)
			let mid_x = seg.eval(0.5).x;
			assert!((mid_x - 50.0).abs() > 8.0, "kept subsegment midpoint must lie outside eraser");
		}
	}

	#[test]
	fn erase_partial_opening_on_closed_polygon() {
		let (mut vector, mut paths) = build_vector_from_paths(&[rect_path(0., 0., 100., 100.)]);
		// Erase a 10-radius gap in the middle of the top edge (y=0, x=50)
		let stroke = [DVec2::new(50., -15.), DVec2::new(50., 15.)];
		let res = erase_vector_paths(&mut vector, &mut paths, &stroke, 10.0);

		assert!(res.modified);
		assert_eq!(res.erased_segment_count, 1);
		// Original 4 edges -> top edge splits into 2, other 3 untouched => 5 segments total
		assert_eq!(res.remaining_segment_count, 5);
		// No longer a closed fillable face!
		assert!(vector.construct_face_regions(&paths).is_empty(), "opened polygon should no longer form a closed face");
	}

	#[test]
	fn erase_hits_only_intersected_path_and_preserves_untouched_sibling() {
		let (mut vector, mut paths) = build_vector_from_paths(&[line_path(0., 0., 100., 0.), line_path(0., 60., 100., 60.)]);
		let orig_ids: Vec<SegmentId> = vector.segment_ids(&paths);
		assert_eq!(orig_ids.len(), 2);

		// Swipe across the top line only (y = 0)
		let stroke = [DVec2::new(50., -10.), DVec2::new(50., 10.)];
		let res = erase_vector_paths(&mut vector, &mut paths, &stroke, 5.0);

		assert!(res.modified);
		assert_eq!(res.erased_segment_count, 1);
		assert_eq!(res.remaining_segment_count, 3);
		// The bottom line (y = 60) must remain completely untouched with its original SegmentId
		let surviving_bottom = vector
			.segment_iter(&paths)
			.find(|&(id, seg, _, _)| id == orig_ids[1] && (seg.start().y - 60.0).abs() < 1e-9 && (seg.end().y - 60.0).abs() < 1e-9);
		assert!(surviving_bottom.is_some(), "untouched sibling path must keep its exact SegmentId and geometry");
	}

	#[test]
	fn erase_completely_removes_wiped_subpath_and_handles_empty_stroke() {
		let (mut vector, mut paths) = build_vector_from_paths(&[line_path(0., 0., 20., 0.), line_path(0., 80., 100., 80.)]);

		// Empty stroke is a no-op
		let empty_res = erase_vector_paths(&mut vector, &mut paths, &[], 10.0);
		assert!(!empty_res.modified);
		assert_eq!(empty_res.remaining_segment_count, 2);

		// Zero radius is a no-op
		let zero_res = erase_vector_paths(&mut vector, &mut paths, &[DVec2::new(10., 0.)], 0.0);
		assert!(!zero_res.modified);
		assert_eq!(zero_res.remaining_segment_count, 2);

		// Completely wipe the short top segment (0,0)-(20,0) with radius 15
		let stroke = [DVec2::new(-5., 0.), DVec2::new(25., 0.)];
		let res = erase_vector_paths(&mut vector, &mut paths, &stroke, 15.0);
		assert!(res.modified);
		assert_eq!(res.erased_segment_count, 1);
		assert_eq!(res.remaining_segment_count, 1);
		assert_eq!(vector.anchor_positions(&paths).len(), 2, "orphan vertices of wiped subpath must be pruned");
		let (_, remaining_seg, _, _) = vector.segment_iter(&paths).next().unwrap();
		assert!((remaining_seg.start().y - 80.0).abs() < 1e-9);
	}
}
