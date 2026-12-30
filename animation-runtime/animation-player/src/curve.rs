use animation_asset::{Interpolation, Key, Sampler, Tick};
use kurbo::{CubicBez, ParamCurve, common::solve_itp};

pub(super) fn validate(sampler: &Sampler, duration: Tick) -> Result<(), &'static str> {
	let keys = &sampler.keys;
	if keys.is_empty() || keys.len() != sampler.values.len() || !sampler.values.iter().all(|v| v.is_finite()) {
		return Err("expected one finite value per key and at least one key");
	}
	if sampler.input == "time" {
		if !keys.iter().all(|key| matches!(key, Key::Tick(t) if *t <= duration)) {
			return Err("time keys must be integer ticks within the clip");
		}
	} else if sampler.time_channel.is_some() {
		return Err("parameter input cannot bind a timeChannel");
	}
	if keys.iter().any(|key| !key.value().is_finite())
		|| keys.windows(2).any(|pair| {
			let span = pair[1].value() - pair[0].value();
			span <= 0. || !span.is_finite()
		}) {
		return Err("keys must be finite and strictly increasing");
	}
	let count = if sampler.interpolation == Interpolation::CubicBezier { keys.len() - 1 } else { 0 };
	if sampler.handles.len() != count {
		return Err("expected one handle pair per cubic segment");
	}
	for &[[x1, y1], [x2, y2]] in &sampler.handles {
		if !(0.0..=1.0).contains(&x1) || !(0.0..=1.0).contains(&x2) || !y1.is_finite() || !y2.is_finite() {
			return Err("invalid cubic control points");
		}
	}
	Ok(())
}

pub(super) fn evaluate(sampler: &Sampler, input: f64) -> f64 {
	let keys = &sampler.keys;
	let right = keys.partition_point(|key| key.value() <= input);
	if right == 0 {
		return sampler.values[0];
	}
	let left = right - 1;
	let start = keys[left].value();
	let value = sampler.values[left];
	if right == keys.len() || input == start || sampler.interpolation == Interpolation::Hold {
		return value;
	}
	let end = keys[right].value();
	let next = sampler.values[right];
	let fraction = (input - start) / (end - start);
	if sampler.interpolation == Interpolation::Linear {
		// Keep integer tick distances exact through the weighted sum, including zero crossings.
		let sum = (end - input) * value + (input - start) * next;
		if sum.is_finite() {
			return sum / (end - start);
		}
		return (1. - fraction) * value + fraction * next;
	}
	let [[x1, y1], [x2, y2]] = sampler.handles[left];
	let curve = CubicBez::new((0., 0.), (x1, y1), (x2, y2), (1., 1.));
	// Invert the curve's time coordinate before evaluating its output.
	let t = solve_itp(|t| curve.eval(t).x - fraction, 0., 1., 1e-12, 1, 0.2, -fraction, 1. - fraction);
	let weight = curve.eval(t).y;
	(1. - weight) * value + weight * next
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn adjacent_ticks_at_the_end_of_the_time_domain_still_allow_subticks() {
		let sampler = Sampler {
			input: "time".into(),
			time_channel: None,
			keys: vec![Key::Tick(Tick::MAX - 1), Key::Tick(Tick::MAX)],
			values: vec![-1., 1.],
			interpolation: Interpolation::Linear,
			handles: vec![],
		};
		validate(&sampler, Tick::MAX).unwrap();
		let end = f64::from(Tick::MAX);
		assert_eq!(evaluate(&sampler, end - 1.), -1.);
		assert_eq!(evaluate(&sampler, end - 0.25), 0.5);
		assert_eq!(evaluate(&sampler, end), 1.);
	}
}
