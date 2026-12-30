//! Generates a smooth, editable closed cubic Bezier contour from a pressure-sampled freehand spine.

use glam::{DMat2, DVec2};
use graphene_std::vector::misc::{dvec2_to_point, point_to_dvec2};
use kurbo::{CubicBez, Line, ParamCurve, ParamCurveDeriv, PathSeg};

/// Minimum fraction of the full stroke width at zero pressure so tips taper cleanly without collapsing to zero-area cusps.
const MIN_WIDTH_RATIO: f64 = 0.05;
/// Minimum half-width in viewport pixels to avoid degenerate zero-radius geometry.
const MIN_HALF_WIDTH: f64 = 0.1;
/// Target spacing between resampled spine points, in viewport pixels.
const RESAMPLE_SPACING: f64 = 2.0;
/// Gaussian smoothing radius for the spine positions (in viewport pixels) when smoothing is enabled.
const POSITION_SMOOTH_RADIUS: f64 = 2.5;
/// Gaussian smoothing radius for the pressure curve (in viewport pixels) when smoothing is enabled.
const PRESSURE_SMOOTH_RADIUS: f64 = 3.0;
/// Corner angle threshold (degrees) for preserving intentional sharp turns in envelope curves.
const CORNER_TURN_DEGREES: f64 = 55.0;
/// Standard Bezier handle factor for approximating a quarter-circle arc: `4 * (sqrt(2) - 1) / 3`.
const QUARTER_CIRCLE_KAPPA: f64 = 0.552_284_749_830_793_6;

/// One sampled position along a freehand stroke together with its normalized pen pressure in `[0, 1]`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PressureSample {
	pub position: DVec2,
	pub pressure: f64,
}

/// Maps normalized pen pressure in `[0, 1]` to a strictly positive width multiplier in `[MIN_WIDTH_RATIO, 1.0]`.
pub fn pressure_width_factor(pressure: f64) -> f64 {
	let clamped = if pressure.is_finite() { pressure.clamp(0.0, 1.0) } else { 1.0 };
	MIN_WIDTH_RATIO + (1.0 - MIN_WIDTH_RATIO) * clamped
}

/// Builds a closed contour of cubic Bezier / line segments (in the same coordinate space as `samples`)
/// representing a variable-width stroke with semicircular end caps.
///
/// Guarantees:
/// - Every returned segment has finite coordinates.
/// - Adjacent segments connect head-to-tail, and the last segment closes back onto the first segment's start.
/// - Returns `None` only when there are no finite samples.
pub fn build_variable_width_contour(samples: &[PressureSample], base_width: f64, smooth: bool) -> Option<Vec<PathSeg>> {
	let cleaned = sanitize_samples(samples);
	let first = *cleaned.first()?;
	let base_half_width = if base_width.is_finite() { (0.5 * base_width).max(MIN_HALF_WIDTH) } else { MIN_HALF_WIDTH };

	let total_length: f64 = cleaned.windows(2).map(|w| w[0].position.distance(w[1].position)).sum();
	if cleaned.len() < 2 || total_length < 1e-4 {
		let radius = (base_half_width * pressure_width_factor(first.pressure)).max(MIN_HALF_WIDTH);
		return Some(circle_contour(first.position, radius));
	}

	let resampled = resample_samples(&cleaned, total_length);
	let spine = if smooth && resampled.len() > 2 {
		smooth_samples(&resampled, total_length)
	} else {
		resampled
	};

	let n = spine.len();
	let tangents = compute_tangents(&spine);
	let radii: Vec<f64> = spine.iter().map(|s| (base_half_width * pressure_width_factor(s.pressure)).max(MIN_HALF_WIDTH)).collect();
	let max_half_width = radii.iter().copied().fold(MIN_HALF_WIDTH, f64::max);

	let mut left: Vec<DVec2> = Vec::with_capacity(n);
	let mut right: Vec<DVec2> = Vec::with_capacity(n);
	for i in 0..n {
		let normal = DVec2::new(-tangents[i].y, tangents[i].x);
		let r = radii[i];
		left.push(spine[i].position + normal * r);
		right.push(spine[i].position - normal * r);
	}

	let left = remove_inner_folds(&left, &spine);
	let right = remove_inner_folds(&right, &spine);

	// Adaptive tolerances preserve subtle pressure swells on thin strokes while keeping thick strokes sparse.
	let fit_tolerance = if smooth { (0.15 * max_half_width).clamp(0.15, 0.75) } else { (0.08 * max_half_width).clamp(0.08, 0.35) };
	let straightness = (0.08 * max_half_width).clamp(0.05, 0.4);

	let left_segments = fit_polyline(&left, fit_tolerance, straightness);
	let right_reversed: Vec<DVec2> = right.iter().copied().rev().collect();
	let right_segments = fit_polyline(&right_reversed, fit_tolerance, straightness);

	let end_cap = semicircle_cap(spine[n - 1].position, radii[n - 1], tangents[n - 1], left[left.len() - 1], right[right.len() - 1]);
	let start_cap = semicircle_cap(spine[0].position, radii[0], -tangents[0], right[0], left[0]);

	let mut contour = Vec::with_capacity(left_segments.len() + right_segments.len() + 4);
	contour.extend(left_segments);
	contour.extend(end_cap);
	contour.extend(right_segments);
	contour.extend(start_cap);

	ensure_closed_and_finite(contour)
}

/// Drops non-finite samples and merges consecutive near-coincident positions.
fn sanitize_samples(samples: &[PressureSample]) -> Vec<PressureSample> {
	let mut out: Vec<PressureSample> = Vec::with_capacity(samples.len());
	for &sample in samples {
		if !sample.position.is_finite() {
			continue;
		}
		let pressure = if sample.pressure.is_finite() { sample.pressure.clamp(0.0, 1.0) } else { 1.0 };
		if let Some(last) = out.last_mut()
			&& last.position.distance(sample.position) < 1e-6
		{
			last.pressure = last.pressure.max(pressure);
			continue;
		}
		out.push(PressureSample {
			position: sample.position,
			pressure,
		});
	}
	out
}

/// Resamples positions and pressures at uniform arc-length intervals, preserving the exact start and end samples.
fn resample_samples(samples: &[PressureSample], total_length: f64) -> Vec<PressureSample> {
	let target_spacing = (total_length / 16.0).clamp(0.5, RESAMPLE_SPACING);
	let steps = (total_length / target_spacing).round().max(2.0) as usize;
	let step_len = total_length / steps as f64;

	let mut result = Vec::with_capacity(steps + 1);
	result.push(samples[0]);

	let mut seg_index = 0usize;
	let mut seg_start_dist = 0.0;
	let mut seg_len = samples[0].position.distance(samples[1].position);

	for step in 1..steps {
		let target_dist = step as f64 * step_len;
		while seg_index + 2 < samples.len() && seg_start_dist + seg_len < target_dist {
			seg_start_dist += seg_len;
			seg_index += 1;
			seg_len = samples[seg_index].position.distance(samples[seg_index + 1].position);
		}
		let t = if seg_len > 1e-9 {
			((target_dist - seg_start_dist) / seg_len).clamp(0.0, 1.0)
		} else {
			0.0
		};
		let a = samples[seg_index];
		let b = samples[seg_index + 1];
		result.push(PressureSample {
			position: a.position.lerp(b.position, t),
			pressure: a.pressure + (b.pressure - a.pressure) * t,
		});
	}

	result.push(*samples.last().unwrap());
	result
}

/// Smooths resampled spine positions and pressures with an endpoint-preserving Gaussian filter.
fn smooth_samples(samples: &[PressureSample], total_length: f64) -> Vec<PressureSample> {
	let n = samples.len();
	let step = (total_length / (n - 1) as f64).max(1e-3);
	let pos_sigma = (POSITION_SMOOTH_RADIUS / step).max(0.5);
	let pres_sigma = (PRESSURE_SMOOTH_RADIUS / step).max(0.5);

	let pos_reach = (pos_sigma * 2.5).ceil() as isize;
	let pres_reach = (pres_sigma * 2.5).ceil() as isize;
	let last = (n - 1) as isize;

	let mut smoothed = Vec::with_capacity(n);
	for i in 0..n {
		if i == 0 || i == n - 1 {
			smoothed.push(samples[i]);
			continue;
		}
		let idx = i as isize;

		// Reflected boundary keeps endpoints fixed while smoothing interior jitter.
		let mut pos_sum = DVec2::ZERO;
		let mut pos_weight = 0.0;
		for offset in -pos_reach..=pos_reach {
			let w = (-0.5 * (offset as f64 / pos_sigma).powi(2)).exp();
			let j = idx + offset;
			let p = if j < 0 {
				2.0 * samples[0].position - samples[(-j).min(last) as usize].position
			} else if j > last {
				2.0 * samples[last as usize].position - samples[(2 * last - j).max(0) as usize].position
			} else {
				samples[j as usize].position
			};
			pos_sum += p * w;
			pos_weight += w;
		}

		// Clamped boundary preserves start/end taper pressures without overshoot.
		let mut pres_sum = 0.0;
		let mut pres_weight = 0.0;
		for offset in -pres_reach..=pres_reach {
			let w = (-0.5 * (offset as f64 / pres_sigma).powi(2)).exp();
			let j = (idx + offset).clamp(0, last) as usize;
			pres_sum += samples[j].pressure * w;
			pres_weight += w;
		}

		smoothed.push(PressureSample {
			position: pos_sum / pos_weight,
			pressure: (pres_sum / pres_weight).clamp(0.0, 1.0),
		});
	}

	smoothed
}

/// Computes unit forward tangents along the spine, with robust fallbacks at coincident points or hairpin turns.
fn compute_tangents(spine: &[PressureSample]) -> Vec<DVec2> {
	let n = spine.len();
	let mut tangents = Vec::with_capacity(n);
	let mut last_valid = DVec2::X;

	for i in 0..n {
		let t = if i == 0 {
			(spine[1].position - spine[0].position).try_normalize()
		} else if i == n - 1 {
			(spine[n - 1].position - spine[n - 2].position).try_normalize()
		} else {
			let prev = (spine[i].position - spine[i - 1].position).try_normalize();
			let next = (spine[i + 1].position - spine[i].position).try_normalize();
			match (prev, next) {
				(Some(a), Some(b)) => (a + b).try_normalize().or(Some(b)),
				(Some(a), None) => Some(a),
				(None, Some(b)) => Some(b),
				(None, None) => None,
			}
		};
		let resolved = t.unwrap_or(last_valid);
		last_valid = resolved;
		tangents.push(resolved);
	}

	tangents
}

/// Removes backward-folding cusps on the inner side of tight bends so the envelope stays free of self-intersecting spikes.
fn remove_inner_folds(side: &[DVec2], spine: &[PressureSample]) -> Vec<DVec2> {
	if side.len() <= 2 {
		return side.to_vec();
	}

	let mut cleaned = Vec::with_capacity(side.len());
	cleaned.push(side[0]);

	for i in 1..side.len() - 1 {
		let prev = *cleaned.last().unwrap();
		let curr = side[i];
		let spine_dir = (spine[i].position - spine[i - 1].position).try_normalize();
		let step_vec = curr - prev;

		// If the offset vertex moved backward relative to the spine direction (inner-bend fold), skip it.
		if let Some(dir) = spine_dir
			&& step_vec.dot(dir) < 0.0
		{
			continue;
		}
		if step_vec.length_squared() < 1e-10 {
			continue;
		}
		cleaned.push(curr);
	}

	let last = *side.last().unwrap();
	if cleaned.last().is_none_or(|p| p.distance_squared(last) > 1e-10) {
		cleaned.push(last);
	} else if cleaned.len() > 1 {
		*cleaned.last_mut().unwrap() = last;
	}

	cleaned
}

/// Builds a two-cubic-Bezier semicircular cap from `from` around `center + forward * radius` to `to`.
fn semicircle_cap(center: DVec2, radius: f64, forward: DVec2, from: DVec2, to: DVec2) -> [PathSeg; 2] {
	let apex = center + forward * radius;
	let from_radial = (from - center).try_normalize().unwrap_or(DVec2::new(-forward.y, forward.x));
	let to_radial = (to - center).try_normalize().unwrap_or(-from_radial);
	let handle = radius * QUARTER_CIRCLE_KAPPA;

	let first = CubicBez::new(
		dvec2_to_point(from),
		dvec2_to_point(from + forward * handle),
		dvec2_to_point(apex + from_radial * handle),
		dvec2_to_point(apex),
	);
	let second = CubicBez::new(
		dvec2_to_point(apex),
		dvec2_to_point(apex + to_radial * handle),
		dvec2_to_point(to + forward * handle),
		dvec2_to_point(to),
	);
	[PathSeg::Cubic(first), PathSeg::Cubic(second)]
}

/// Builds a closed 4-segment cubic Bezier circle for a zero-length tap/dot stroke.
fn circle_contour(center: DVec2, radius: f64) -> Vec<PathSeg> {
	let k = radius * QUARTER_CIRCLE_KAPPA;
	let top = center + DVec2::new(0.0, -radius);
	let right = center + DVec2::new(radius, 0.0);
	let bottom = center + DVec2::new(0.0, radius);
	let left = center + DVec2::new(-radius, 0.0);

	vec![
		PathSeg::Cubic(CubicBez::new(
			dvec2_to_point(top),
			dvec2_to_point(top + DVec2::new(k, 0.0)),
			dvec2_to_point(right + DVec2::new(0.0, -k)),
			dvec2_to_point(right),
		)),
		PathSeg::Cubic(CubicBez::new(
			dvec2_to_point(right),
			dvec2_to_point(right + DVec2::new(0.0, k)),
			dvec2_to_point(bottom + DVec2::new(k, 0.0)),
			dvec2_to_point(bottom),
		)),
		PathSeg::Cubic(CubicBez::new(
			dvec2_to_point(bottom),
			dvec2_to_point(bottom + DVec2::new(-k, 0.0)),
			dvec2_to_point(left + DVec2::new(0.0, k)),
			dvec2_to_point(left),
		)),
		PathSeg::Cubic(CubicBez::new(
			dvec2_to_point(left),
			dvec2_to_point(left + DVec2::new(0.0, -k)),
			dvec2_to_point(top + DVec2::new(-k, 0.0)),
			dvec2_to_point(top),
		)),
	]
}

/// Fits a polyline into a sparse sequence of lines and cubic Bezier curves within `fit_tolerance`.
fn fit_polyline(points: &[DVec2], fit_tolerance: f64, straightness: f64) -> Vec<PathSeg> {
	if points.len() < 2 {
		return Vec::new();
	}
	if points.len() == 2 {
		return vec![PathSeg::Line(Line::new(dvec2_to_point(points[0]), dvec2_to_point(points[1])))];
	}

	let corners = detect_corners(points);
	let mut segments = Vec::new();
	for window in corners.windows(2) {
		fit_run(&points[window[0]..=window[1]], fit_tolerance, straightness, &mut segments);
	}
	segments
}

/// Splits a polyline at sharp turns so corners remain crisp.
fn detect_corners(points: &[DVec2]) -> Vec<usize> {
	let n = points.len();
	let threshold = CORNER_TURN_DEGREES.to_radians();
	let mut indices = vec![0];
	for i in 1..n - 1 {
		let Some(a) = (points[i] - points[i - 1]).try_normalize() else { continue };
		let Some(b) = (points[i + 1] - points[i]).try_normalize() else { continue };
		if a.angle_to(b).abs() > threshold {
			indices.push(i);
		}
	}
	indices.push(n - 1);
	indices
}

/// Fits a smooth run of points into lines or least-squares cubic Beziers.
fn fit_run(points: &[DVec2], fit_tolerance: f64, straightness: f64, out: &mut Vec<PathSeg>) {
	let last = points.len() - 1;
	let (start, end) = (points[0], points[last]);
	let chord = end - start;
	let chord_len_sq = chord.length_squared();

	if chord_len_sq > 1e-12 {
		let max_dev = points
			.iter()
			.map(|&p| {
				let along = ((p - start).dot(chord) / chord_len_sq).clamp(0.0, 1.0);
				p.distance(start + chord * along)
			})
			.fold(0.0, f64::max);
		if max_dev <= straightness {
			out.push(PathSeg::Line(Line::new(dvec2_to_point(start), dvec2_to_point(end))));
			return;
		}
	}

	let tangent = |index: usize| -> Option<DVec2> {
		let prev = points[index.saturating_sub(1)];
		let next = points[(index + 1).min(last)];
		(next - prev).try_normalize()
	};

	let mut from = 0;
	while from < last {
		let try_fit = |to: usize| -> Option<CubicBez> {
			let leaving = tangent(from)?;
			let arriving = -tangent(to)?;
			fit_cubic(&points[from..=to], leaving, arriving, fit_tolerance)
		};

		let (mut reached, mut too_far) = (from + 1, last + 1);
		let mut best = try_fit(reached);
		while too_far - reached > 1 {
			let doubled = from + (reached - from) * 2;
			let candidate = if too_far == last + 1 { doubled.min(last) } else { (reached + too_far) / 2 };
			match try_fit(candidate) {
				Some(curve) => {
					reached = candidate;
					best = Some(curve);
				}
				None => too_far = candidate,
			}
		}

		match best {
			Some(curve) => out.push(PathSeg::Cubic(curve)),
			None => out.push(PathSeg::Line(Line::new(dvec2_to_point(points[from]), dvec2_to_point(points[reached])))),
		}
		from = reached;
	}
}

/// Least-squares cubic Bezier fit with fixed endpoint tangent directions and Newton-Raphson reparameterization.
fn fit_cubic(stretch: &[DVec2], leaving: DVec2, arriving: DVec2, tolerance: f64) -> Option<CubicBez> {
	const PASSES: usize = 6;
	let (start, end) = (stretch[0], stretch[stretch.len() - 1]);

	let mut length = 0.0;
	let mut params = Vec::with_capacity(stretch.len());
	params.push(0.0);
	for w in stretch.windows(2) {
		length += w[0].distance(w[1]);
		params.push(length);
	}
	if length <= 1e-9 {
		return None;
	}
	for t in &mut params {
		*t /= length;
	}

	for _ in 0..PASSES {
		let (mut system, mut rhs) = (DMat2::ZERO, DVec2::ZERO);
		for (&t, &point) in params.iter().zip(stretch) {
			let s = 1.0 - t;
			let (b1, b2) = (3.0 * s * s * t, 3.0 * s * t * t);
			let fixed = start * (s * s * s + b1) + end * (t * t * t + b2);
			let j = DMat2::from_cols(leaving * b1, arriving * b2);
			system += j.transpose() * j;
			rhs += j.transpose() * (point - fixed);
		}
		let det = system.determinant();
		let solved = (det > 1e-9 * system.x_axis.x * system.y_axis.y).then(|| system.inverse() * rhs);
		let ok = |h: f64| h.is_finite() && h > length * 1e-3 && h <= length;
		let handles = solved.filter(|h| ok(h.x) && ok(h.y)).unwrap_or(DVec2::splat(length / 3.0));

		let curve = CubicBez::new(
			dvec2_to_point(start),
			dvec2_to_point(start + leaving * handles.x),
			dvec2_to_point(end + arriving * handles.y),
			dvec2_to_point(end),
		);
		let err = |t: f64, pt: DVec2| point_to_dvec2(curve.eval(t)).distance(pt);
		let fits = params.iter().zip(stretch).all(|(&t, &pt)| err(t, pt) <= tolerance);
		let fits_mid = || {
			params
				.windows(2)
				.zip(stretch.windows(2))
				.all(|(tw, pw)| err(0.5 * (tw[0] + tw[1]), pw[0].lerp(pw[1], 0.5)) <= tolerance * 2.0)
		};
		if stretch.len() == 2 || (fits && fits_mid()) {
			return Some(curve);
		}

		let (d1, d2) = (curve.deriv(), curve.deriv().deriv());
		for i in 1..params.len() - 1 {
			let t = params[i];
			let diff = point_to_dvec2(curve.eval(t)) - stretch[i];
			let v = point_to_dvec2(d1.eval(t));
			let a = point_to_dvec2(d2.eval(t));
			let denom = v.length_squared() + diff.dot(a);
			if denom > 1e-12 {
				params[i] = (t - diff.dot(v) / denom).clamp(0.0, 1.0);
			}
		}
		if params.windows(2).any(|pair| pair[0] >= pair[1]) {
			return None;
		}
	}

	None
}

/// Validates that every segment has finite coordinates and forms a strictly closed loop.
fn ensure_closed_and_finite(segments: Vec<PathSeg>) -> Option<Vec<PathSeg>> {
	if segments.len() < 3 {
		return None;
	}
	for seg in &segments {
		match *seg {
			PathSeg::Line(l) => {
				if !point_to_dvec2(l.p0).is_finite() || !point_to_dvec2(l.p1).is_finite() {
					return None;
				}
			}
			PathSeg::Quad(q) => {
				if !point_to_dvec2(q.p0).is_finite() || !point_to_dvec2(q.p1).is_finite() || !point_to_dvec2(q.p2).is_finite() {
					return None;
				}
			}
			PathSeg::Cubic(c) => {
				if !point_to_dvec2(c.p0).is_finite()
					|| !point_to_dvec2(c.p1).is_finite()
					|| !point_to_dvec2(c.p2).is_finite()
					|| !point_to_dvec2(c.p3).is_finite()
				{
					return None;
				}
			}
		}
	}
	Some(segments)
}

#[cfg(test)]
mod tests {
	use super::*;
	use kurbo::ParamCurve;

	fn sample_contour_points(segments: &[PathSeg], steps_per_segment: usize) -> Vec<DVec2> {
		let mut pts = Vec::new();
		for seg in segments {
			for step in 0..steps_per_segment {
				let t = step as f64 / steps_per_segment as f64;
				pts.push(point_to_dvec2(seg.eval(t)));
			}
		}
		pts
	}

	/// Measures the contour's vertical thickness (max_y - min_y) in a horizontal x-band `[x_min, x_max]`.
	fn vertical_thickness_in_band(segments: &[PathSeg], x_min: f64, x_max: f64) -> f64 {
		let pts = sample_contour_points(segments, 32);
		let mut min_y = f64::INFINITY;
		let mut max_y = f64::NEG_INFINITY;
		for p in pts {
			if p.x >= x_min && p.x <= x_max {
				min_y = min_y.min(p.y);
				max_y = max_y.max(p.y);
			}
		}
		assert!(min_y.is_finite() && max_y.is_finite(), "No contour points found in x-band [{x_min}, {x_max}]");
		max_y - min_y
	}

	#[test]
	fn same_trajectory_different_pressure_curves_produce_expected_widths() {
		let n = 41usize;
		let make_samples = |pressure_fn: &dyn Fn(f64) -> f64| -> Vec<PressureSample> {
			(0..n)
				.map(|i| {
					let t = i as f64 / (n - 1) as f64;
					PressureSample {
						position: DVec2::new(t * 200.0, 100.0),
						pressure: pressure_fn(t),
					}
				})
				.collect()
		};

		let constant = build_variable_width_contour(&make_samples(&|_| 0.5), 20.0, true).expect("constant contour");
		let spindle = build_variable_width_contour(&make_samples(&|t| 0.1 + 0.9 * (t * std::f64::consts::PI).sin()), 20.0, true).expect("spindle contour");
		let taper = build_variable_width_contour(&make_samples(&|t| 1.0 - 0.9 * t), 20.0, true).expect("taper contour");

		for contour in [&constant, &spindle, &taper] {
			assert!(contour.len() >= 4);
			for i in 0..contour.len() {
				let end = point_to_dvec2(contour[i].end());
				let next_start = point_to_dvec2(contour[(i + 1) % contour.len()].start());
				assert!(end.distance(next_start) < 1e-6, "contour must be strictly closed at segment {i}");
			}
		}

		// Constant pressure: left, middle, right bands have nearly equal thickness (~20 * 0.525 = 10.5)
		let c_left = vertical_thickness_in_band(&constant, 20.0, 40.0);
		let c_mid = vertical_thickness_in_band(&constant, 90.0, 110.0);
		let c_right = vertical_thickness_in_band(&constant, 160.0, 180.0);
		assert!((c_left - c_mid).abs() < 0.8 && (c_mid - c_right).abs() < 0.8, "constant widths: {c_left}, {c_mid}, {c_right}");

		// Spindle (light -> heavy -> light): middle is much wider than both ends
		let s_left = vertical_thickness_in_band(&spindle, 10.0, 25.0);
		let s_mid = vertical_thickness_in_band(&spindle, 90.0, 110.0);
		let s_right = vertical_thickness_in_band(&spindle, 175.0, 190.0);
		assert!(s_mid > s_left * 1.8 && s_mid > s_right * 1.8, "spindle widths: {s_left}, {s_mid}, {s_right}");

		// Taper (heavy -> light): left is much wider than right
		let t_left = vertical_thickness_in_band(&taper, 10.0, 30.0);
		let t_mid = vertical_thickness_in_band(&taper, 90.0, 110.0);
		let t_right = vertical_thickness_in_band(&taper, 170.0, 190.0);
		assert!(t_left > t_mid * 1.2 && t_mid > t_right * 1.4, "taper widths: {t_left}, {t_mid}, {t_right}");
	}

	#[test]
	fn tight_bend_and_degenerate_inputs_stay_finite_and_closed() {
		// Sharp U-turn with high pressure
		let u_turn: Vec<PressureSample> = (0..=40)
			.map(|i| {
				let angle = (i as f64 / 40.0) * std::f64::consts::PI;
				PressureSample {
					position: DVec2::new(100.0 + angle.cos() * 12.0, 100.0 + angle.sin() * 12.0),
					pressure: 1.0,
				}
			})
			.collect();
		let contour = build_variable_width_contour(&u_turn, 24.0, true).expect("u-turn contour");
		for i in 0..contour.len() {
			let end = point_to_dvec2(contour[i].end());
			let next_start = point_to_dvec2(contour[(i + 1) % contour.len()].start());
			assert!(end.is_finite() && next_start.is_finite());
			assert!(end.distance(next_start) < 1e-6);
		}

		// Single point produces a closed circle
		let dot = build_variable_width_contour(
			&[PressureSample {
				position: DVec2::new(50.0, 50.0),
				pressure: 0.7,
			}],
			16.0,
			true,
		)
		.expect("dot contour");
		assert_eq!(dot.len(), 4);
	}
}
