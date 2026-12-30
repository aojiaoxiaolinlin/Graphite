//! Fit periodic procedural motion into sparse G2DA v1 curves (`CubicBezier` / `Linear`)
//! while preserving live runtime parameters (e.g. `wind` via `Channel.scale_by`).

use crate::Result;
use animation_asset as asset;
use document_format::animation as doc;
use kurbo::{CubicBez, ParamCurve, common::solve_itp};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FitMode {
	CubicBezier,
	Linear,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeriodicBakeSpec {
	/// Exclusive clip/period duration in document ticks.
	pub duration: u32,
	/// Optional independent time channel (e.g. `"flame"`, `"glow"`).
	pub time_channel: Option<String>,
	/// Optional live runtime scalar parameter preserved via `scale_by` (e.g. `"wind"`).
	pub live_scale_parameter: Option<String>,
	/// Target ID in G2DA (joint or instance ID).
	pub target: String,
	/// Target property (e.g. `"rotation"`, `"x"`, `"y"`, `"scaleX"`, `"scaleY"`).
	pub property: String,
	/// Maximum allowed absolute curve error in target units (e.g. radians or design units).
	pub max_error: f64,
	/// Target curve interpolation mode (`CubicBezier` or `Linear`).
	pub mode: FitMode,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FitMetrics {
	pub source_sample_count: usize,
	pub key_count: usize,
	pub max_error: f64,
	pub rms_error: f64,
	pub compression_ratio: f64,
	pub preserved_parameters: Vec<String>,
}

#[derive(Debug)]
pub struct FittedPeriodicTrack {
	pub sampler: asset::Sampler,
	pub channel: asset::Channel,
	pub metrics: FitMetrics,
}

/// Convert a screen-space pixel error budget into a maximum angular error (radians)
/// for a rotating limb/flame of `lever_arm_units` at `display_scale` px/unit.
pub fn angle_tolerance_for_pixels(pixel_budget: f64, lever_arm_units: f64, display_scale: f64) -> f64 {
	let denom = (lever_arm_units.abs() * display_scale.abs()).max(1e-6);
	(pixel_budget / denom).max(1e-7)
}

/// Evaluate a G2DA v1 `Sampler` at `input` using the exact same formula as `animation-player/src/curve.rs`.
pub fn evaluate_sampler(sampler: &asset::Sampler, input: f64) -> f64 {
	let keys = &sampler.keys;
	let right = keys.partition_point(|key| key.value() <= input);
	if right == 0 {
		return sampler.values[0];
	}
	let left = right - 1;
	let start = keys[left].value();
	let value = sampler.values[left];
	if right == keys.len() || input == start || sampler.interpolation == asset::Interpolation::Hold {
		return value;
	}
	let end = keys[right].value();
	let next = sampler.values[right];
	let fraction = (input - start) / (end - start);
	if sampler.interpolation == asset::Interpolation::Linear {
		let sum = (end - input) * value + (input - start) * next;
		if sum.is_finite() {
			return sum / (end - start);
		}
		return (1. - fraction) * value + fraction * next;
	}
	let [[x1, y1], [x2, y2]] = sampler.handles[left];
	let curve = CubicBez::new((0., 0.), (x1, y1), (x2, y2), (1., 1.));
	let t = solve_itp(|t| curve.eval(t).x - fraction, 0., 1., 1e-12, 1, 0.2, -fraction, 1. - fraction);
	let weight = curve.eval(t).y;
	(1. - weight) * value + weight * next
}

fn eval_cubic_segment(t0: f64, v0: f64, t1: f64, v1: f64, handles: [[f64; 2]; 2], t: f64) -> f64 {
	let fraction = (t - t0) / (t1 - t0);
	let [[x1, y1], [x2, y2]] = handles;
	let curve = CubicBez::new((0., 0.), (x1, y1), (x2, y2), (1., 1.));
	let u = solve_itp(|u| curve.eval(u).x - fraction, 0., 1., 1e-12, 1, 0.2, -fraction, 1. - fraction);
	let weight = curve.eval(u).y;
	(1. - weight) * v0 + weight * v1
}

/// Fit cubic handles `[[1/3, y1], [2/3, y2]]` for segment `samples[i0..=i1]`.
/// Because `x1 = 1/3` and `x2 = 2/3`, `Bx(u) == u` identically in G2DA v1,
/// so `By(u) = 3(1-u)^2 u * y1 + 3(1-u) u^2 * y2 + u^3` is linear in `(y1, y2)` and admits
/// an exact closed-form least-squares solution with Hermite fallback.
fn fit_cubic_handles(samples: &[(u32, f64)], i0: usize, i1: usize) -> [[f64; 2]; 2] {
	let (t0, v0) = (f64::from(samples[i0].0), samples[i0].1);
	let (t1, v1) = (f64::from(samples[i1].0), samples[i1].1);
	let dt = t1 - t0;
	let dv = v1 - v0;
	if dt <= 0.0 || dv.abs() < 1e-12 {
		return [[1.0 / 3.0, 0.0], [2.0 / 3.0, 1.0]];
	}

	// Least-squares fit of (y1, y2) over interior samples when >= 2 interior points exist.
	if i1 - i0 >= 3 {
		let mut a11 = 0.0;
		let mut a12 = 0.0;
		let mut a22 = 0.0;
		let mut b1 = 0.0;
		let mut b2 = 0.0;
		for &(tick, val) in &samples[(i0 + 1)..i1] {
			let u = (f64::from(tick) - t0) / dt;
			let omt = 1.0 - u;
			let c1 = 3.0 * omt * omt * u;
			let c2 = 3.0 * omt * u * u;
			let rhs = (val - v0) / dv - u * u * u;
			a11 += c1 * c1;
			a12 += c1 * c2;
			a22 += c2 * c2;
			b1 += c1 * rhs;
			b2 += c2 * rhs;
		}
		let det = a11 * a22 - a12 * a12;
		if det.abs() > 1e-18 {
			let y1 = (a22 * b1 - a12 * b2) / det;
			let y2 = (a11 * b2 - a12 * b1) / det;
			if y1.is_finite() && y2.is_finite() {
				return [[1.0 / 3.0, y1], [2.0 / 3.0, y2]];
			}
		}
	}

	// Hermite finite-difference fallback.
	let d0 = if i0 + 1 <= i1 {
		(samples[i0 + 1].1 - samples[i0].1) / f64::from(samples[i0 + 1].0 - samples[i0].0)
	} else {
		dv / dt
	};
	let d1 = if i1 >= i0 + 1 {
		(samples[i1].1 - samples[i1 - 1].1) / f64::from(samples[i1].0 - samples[i1 - 1].0)
	} else {
		dv / dt
	};
	let y1 = (d0 * dt) / (3.0 * dv);
	let y2 = 1.0 - (d1 * dt) / (3.0 * dv);
	if y1.is_finite() && y2.is_finite() {
		[[1.0 / 3.0, y1], [2.0 / 3.0, y2]]
	} else {
		[[1.0 / 3.0, 1.0 / 3.0], [2.0 / 3.0, 2.0 / 3.0]]
	}
}

fn segment_worst_error(samples: &[(u32, f64)], i0: usize, i1: usize, mode: FitMode) -> (Option<usize>, f64, Option<[[f64; 2]; 2]>) {
	let (t0, v0) = (f64::from(samples[i0].0), samples[i0].1);
	let (t1, v1) = (f64::from(samples[i1].0), samples[i1].1);
	let handles = match mode {
		FitMode::CubicBezier => Some(fit_cubic_handles(samples, i0, i1)),
		FitMode::Linear => None,
	};
	let mut worst_idx = None;
	let mut worst_err = 0.0_f64;
	for (offset, &(tick, expected)) in samples[(i0 + 1)..i1].iter().enumerate() {
		let t = f64::from(tick);
		let predicted = match handles {
			Some(h) => eval_cubic_segment(t0, v0, t1, v1, h, t),
			None => {
				let frac = (t - t0) / (t1 - t0);
				(1.0 - frac) * v0 + frac * v1
			}
		};
		let err = (predicted - expected).abs();
		if err > worst_err {
			worst_err = err;
			worst_idx = Some(i0 + 1 + offset);
		}
	}
	(worst_idx, worst_err, handles)
}

/// Fit dense `(tick, value)` samples into a sparse G2DA v1 `Sampler` within `max_error`.
pub fn fit_periodic_sampler(samples: &[(u32, f64)], duration: u32, mode: FitMode, max_error: f64, time_channel: Option<String>) -> Result<(asset::Sampler, FitMetrics)> {
	if duration == 0 {
		return Err("duration must be positive".into());
	}
	if samples.len() < 2 {
		return Err("at least two samples are required to fit a curve".into());
	}
	if !max_error.is_finite() || max_error <= 0.0 {
		return Err("max_error must be finite and positive".into());
	}
	for window in samples.windows(2) {
		if window[0].0 >= window[1].0 {
			return Err("sample ticks must be strictly increasing".into());
		}
	}
	if samples.iter().any(|&(t, v)| t > duration || !v.is_finite()) {
		return Err("sample ticks must be within duration and values must be finite".into());
	}

	// Seed critical knots: endpoints + local extrema.
	// Extrema prevent flat endpoints (v0 == v1) across periodic humps in G2DA v1 CubicBezier.
	let mut knots = vec![0usize];
	for i in 1..(samples.len() - 1) {
		let prev = samples[i].1 - samples[i - 1].1;
		let next = samples[i + 1].1 - samples[i].1;
		if (prev > 0.0 && next <= 0.0) || (prev < 0.0 && next >= 0.0) {
			knots.push(i);
		}
	}
	knots.push(samples.len() - 1);

	// Adaptively subdivide any segment whose max error exceeds `max_error`.
	let mut idx = 0;
	while idx + 1 < knots.len() {
		let i0 = knots[idx];
		let i1 = knots[idx + 1];
		if i1 - i0 <= 1 {
			idx += 1;
			continue;
		}
		let (worst_idx, worst_err, _) = segment_worst_error(samples, i0, i1, mode);
		if worst_err > max_error
			&& let Some(split) = worst_idx
		{
			knots.insert(idx + 1, split);
		} else {
			idx += 1;
		}
	}

	let keys: Vec<asset::Key> = knots.iter().map(|&i| asset::Key::Tick(samples[i].0)).collect();
	let values: Vec<f64> = knots.iter().map(|&i| samples[i].1).collect();
	let handles = if mode == FitMode::CubicBezier {
		knots.windows(2).map(|w| fit_cubic_handles(samples, w[0], w[1])).collect()
	} else {
		Vec::new()
	};

	let sampler = asset::Sampler {
		input: "time".into(),
		time_channel,
		keys,
		values,
		interpolation: match mode {
			FitMode::CubicBezier => asset::Interpolation::CubicBezier,
			FitMode::Linear => asset::Interpolation::Linear,
		},
		handles,
	};

	// Measure true error against all dense samples using the exact G2DA v1 evaluator.
	let mut measured_max = 0.0_f64;
	let mut sum_sq = 0.0_f64;
	for &(tick, expected) in samples {
		let actual = evaluate_sampler(&sampler, f64::from(tick));
		let err = (actual - expected).abs();
		measured_max = measured_max.max(err);
		sum_sq += err * err;
	}
	let rms_error = (sum_sq / samples.len() as f64).sqrt();
	let key_count = sampler.keys.len();
	let metrics = FitMetrics {
		source_sample_count: samples.len(),
		key_count,
		max_error: measured_max,
		rms_error,
		compression_ratio: samples.len() as f64 / key_count as f64,
		preserved_parameters: Vec::new(),
	};
	Ok((sampler, metrics))
}

/// Fit a periodic procedural motion into a G2DA v1 `Sampler` + `Channel` pair,
/// preserving `spec.live_scale_parameter` (e.g. `wind`) as a live `scale_by` binding.
pub fn fit_periodic_track(samples: &[(u32, f64)], sampler_index: usize, spec: &PeriodicBakeSpec) -> Result<FittedPeriodicTrack> {
	let (sampler, mut metrics) = fit_periodic_sampler(samples, spec.duration, spec.mode, spec.max_error, spec.time_channel.clone())?;
	if let Some(param) = &spec.live_scale_parameter {
		metrics.preserved_parameters.push(param.clone());
	}
	let channel = asset::Channel {
		sampler: Some(sampler_index),
		parameter: None,
		target: spec.target.clone(),
		property: spec.property.clone(),
		scale_by: spec.live_scale_parameter.clone(),
	};
	Ok(FittedPeriodicTrack { sampler, channel, metrics })
}

/// Fit dense periodic samples directly into a `.graphite` authoring `document_format::animation::Sampler`.
pub fn fit_periodic_doc_sampler(samples: &[(u32, f64)], duration: u32, mode: FitMode, max_error: f64, time_channel: Option<String>) -> Result<(doc::Sampler, FitMetrics)> {
	let (asset_sampler, metrics) = fit_periodic_sampler(samples, duration, mode, max_error, time_channel)?;
	let keys = asset_sampler
		.keys
		.into_iter()
		.map(|k| match k {
			asset::Key::Tick(t) => t,
			asset::Key::Scalar(v) => v.round() as u32,
		})
		.collect();
	let interpolation = match asset_sampler.interpolation {
		asset::Interpolation::Hold => doc::Interpolation::Hold,
		asset::Interpolation::Linear => doc::Interpolation::Linear,
		asset::Interpolation::CubicBezier => doc::Interpolation::CubicBezier,
	};
	let doc_sampler = doc::Sampler {
		keys,
		values: asset_sampler.values,
		interpolation,
		handles: asset_sampler.handles,
		time_channel: asset_sampler.time_channel,
	};
	Ok((doc_sampler, metrics))
}
