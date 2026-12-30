//! Exercise the public asset codec and player, including child clocks and exposure edges.
use crate::skin::SCALE;
use animation_asset::{Asset, AssetCodec, Channel, Interpolation, Json, Key, Value};
use animation_player::{Frame, Instance, Player, Pose};

const DURATION: u32 = 24000;

fn swing() -> Asset {
	let asset = Json::decode(include_bytes!("../../samples/swing.json")).unwrap();
	assert_eq!(asset.ticks_per_second, DURATION);
	assert_eq!(asset.definitions[0].clips[0].duration, DURATION);
	asset
}

fn eased() -> Asset {
	let mut asset = swing();
	let clip = &mut asset.definitions[0].clips[0];
	// Off-grid acceleration through the sword pass. Reuse the arm track for elbow flexion.
	clip.samplers[0].keys = [0, 10300, 14900, DURATION].map(Key::Tick).into();
	clip.samplers[0].values = vec![-1., -0.7, 0.86, 1.];
	clip.channels.push(Channel {
		target: "hand".into(),
		property: "rotation".into(),
		sampler: Some(0),
		parameter: None,
		scale_by: None,
	});
	for sampler in &mut clip.samplers {
		sampler.interpolation = Interpolation::CubicBezier;
		sampler.handles = vec![[[0.32, 0.], [0.68, 1.]]; sampler.keys.len() - 1];
	}
	asset
}

fn rounded() -> Asset {
	let mut asset = eased();
	for sampler in &mut asset.definitions[0].clips[0].samplers {
		for value in sampler.values.iter_mut().chain(sampler.handles.iter_mut().flatten().flatten()) {
			*value = f64::from(*value as f32);
		}
	}
	asset
}

fn uniform(source: fn() -> Asset, hz: u32) -> Asset {
	assert!(DURATION.is_multiple_of(hz));
	// Only the baking probe exposes the sword before tick 8000. Read the two local
	// rotations at wind=1, preserving scaleBy, timeChannel and all discrete tracks.
	let mut probe = source();
	probe.definitions[0].clips[0].children[0].start = 0;
	let player = Player::compile(probe).unwrap();
	let actor = player.instance();
	let mut asset = source();
	let samplers = &mut asset.definitions[0].clips[0].samplers;
	for sampler in &mut *samplers {
		sampler.interpolation = Interpolation::Linear;
		sampler.keys.clear();
		sampler.values.clear();
		sampler.handles.clear();
	}
	for tick in (0..=DURATION).step_by((DURATION / hz) as usize) {
		let frame = actor.sample("swing", f64::from(tick)).unwrap();
		let arm = frame.root().transform("arm").unwrap();
		let flame = frame.pose(&["sword"]).unwrap().transform("flame").unwrap();
		for (sampler, transform) in samplers.iter_mut().zip([arm, flame]) {
			sampler.keys.push(Key::Tick(tick));
			sampler.values.push(transform.local.rotation);
		}
	}
	asset
}

#[derive(Default, Debug)]
struct Error {
	tip: f64,
	contour: f64,
}

impl Error {
	fn compare_slots(&mut self, a: &Pose, b: &Pose) {
		assert_eq!(a.tick, b.tick);
		assert_eq!(a.slots().len(), b.slots().len());
		for (left, right) in a.slots().iter().zip(b.slots()) {
			assert_eq!(left.attachment, right.attachment);
			assert_eq!(left.points.len(), right.points.len());
			for (p, q) in left.points.iter().zip(&right.points) {
				self.contour = self.contour.max(p.distance(*q) * SCALE);
			}
		}
	}
}

fn compare(original: &Player, candidate: &Player) -> Error {
	let markers = original.markers("swing", 0, DURATION.into(), false).unwrap();
	assert!(markers.eq(candidate.markers("swing", 0, DURATION.into(), false).unwrap()));
	let mut error = Error::default();
	for wind in [0., 1., 2.] {
		let mut a = original.instance();
		let mut b = candidate.instance();
		a.set_parameter("wind", Value::Scalar(wind)).unwrap();
		b.set_parameter("wind", Value::Scalar(wind)).unwrap();
		for tick in 0..=DURATION {
			let left = a.sample("swing", f64::from(tick)).unwrap();
			let right = b.sample("swing", f64::from(tick)).unwrap();
			error.compare_slots(left.root(), right.root());
			let sword = left.pose(&["sword"]);
			let other = right.pose(&["sword"]);
			assert_eq!(sword.is_some(), other.is_some());
			if let (Some(a), Some(b)) = (sword, other) {
				error.compare_slots(a, b);
				let tip = |p: &Pose| p.transform("tip").unwrap().world.translation;
				error.tip = error.tip.max(tip(a).distance(tip(b)) * SCALE);
			}
		}
	}
	error
}

pub fn tracks() -> (Player, Player) {
	let linear = compare(&Player::compile(swing()).unwrap(), &Player::compile(uniform(swing, 24)).unwrap());
	assert!(linear.tip.max(linear.contour) < 1e-10);
	let original = Player::compile(eased()).unwrap();
	let dense = Player::compile(uniform(eased, 60)).unwrap();
	println!("tracks: encoding, pretty JSON B, estimated packed track B, max tip px, max contour px");
	for (label, player, scalar_bytes, regular) in [
		("sparse64", &original, 8, false),
		("sparse32", &Player::compile(rounded()).unwrap(), 4, false),
		("24 Hz", &Player::compile(uniform(eased, 24)).unwrap(), 8, true),
		("60 Hz", &dense, 8, true),
		("120 Hz", &Player::compile(uniform(eased, 120)).unwrap(), 8, true),
	] {
		let json = Json::encode(player.asset()).unwrap().len();
		let mut bytes = 0;
		for sampler in &player.asset().definitions[0].clips[0].samplers {
			// u32 count followed by either start + stride or explicit u32 keys.
			bytes += 4 + if regular { 8 } else { sampler.keys.len() * 4 };
			bytes += scalar_bytes * (sampler.values.len() + sampler.handles.len() * 4);
		}
		let error = compare(&original, player);
		println!("{label} {json} {bytes} {:.7} {:.7}", error.tip, error.contour);
	}
	(original, dense)
}

pub struct Actor<'a> {
	instance: Instance<'a>,
	phase: u32,
}

impl<'a> Actor<'a> {
	pub fn new(player: &'a Player, index: u32) -> Self {
		let mut instance = player.instance();
		let wind = f64::from((index * 137 + 250) % 501) / 250.;
		instance.set_parameter("wind", Value::Scalar(wind)).unwrap();
		Self {
			instance,
			phase: (index * 7919 + 137) % DURATION,
		}
	}

	pub fn sample(&self, frame: u32) -> Frame<'a> {
		let tick = (self.phase + frame * (DURATION / 60)) % DURATION;
		self.instance.sample("swing", f64::from(tick)).unwrap()
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn baking_preserves_wind_and_clocks_at_knots_but_loses_subframe_motion() {
		let source = Player::compile(eased()).unwrap();
		let baked = Player::compile(uniform(eased, 60)).unwrap();
		let mut a = source.instance();
		let mut b = baked.instance();
		for actor in [&mut a, &mut b] {
			actor.set_parameter("wind", Value::Scalar(2.)).unwrap();
			actor.set_time("flame", Some(3600.)).unwrap();
		}
		for tick in (0..=DURATION).step_by(400) {
			assert_eq!(a.sample("swing", tick.into()).unwrap(), b.sample("swing", tick.into()).unwrap());
		}
		let tip = |actor: &Instance| actor.sample("swing", 10600.).unwrap().pose(&["sword"]).unwrap().transform("tip").unwrap().world.translation;
		assert!(tip(&a).distance(tip(&b)) * SCALE > 1.);
	}

	#[test]
	fn rounded_sparse_tracks_preserve_the_swing_at_display_scale() {
		let error = compare(&Player::compile(eased()).unwrap(), &Player::compile(rounded()).unwrap());
		assert!(error.tip > 0. && error.tip.max(error.contour) < 1e-5);
	}
}
