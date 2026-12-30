//! Headless WSL2-friendly demonstration of two Bevy entities sharing one compiled `swing.json`
//! animation asset with independent wind parameters, flame clock, socket sync, and marker events.

use animation_asset::Value;
use animation_bevy::{AnimationBevyPlugin, AnimationMarkerEvent, AnimationPlayer2d, AnimationPoseState, AnimationSocketTracker, CompiledAnimation};
use bevy::MinimalPlugins;
use bevy::app::App;
use bevy::asset::{AssetPlugin, Assets};
use bevy::ecs::message::Messages;
use bevy::transform::components::Transform;

const SWING_JSON: &[u8] = include_bytes!("../../animation-runtime/samples/swing.json");

fn main() {
	let mut app = App::new();
	app.add_plugins((MinimalPlugins, AssetPlugin::default(), AnimationBevyPlugin));

	let compiled = CompiledAnimation::from_json_bytes(SWING_JSON).expect("compile swing.json");
	let handle = app.world_mut().resource_mut::<Assets<CompiledAnimation>>().add(compiled);

	let hero_a = app
		.world_mut()
		.spawn((
			AnimationPlayer2d::new(handle.clone(), "swing")
				.with_tick(11000.0)
				.with_paused(true)
				.with_parameter("wind", Value::Scalar(1.0)),
			AnimationPoseState::default(),
		))
		.id();
	let hero_b = app
		.world_mut()
		.spawn((
			AnimationPlayer2d::new(handle, "swing")
				.with_tick(12000.0)
				.with_paused(true)
				.with_parameter("wind", Value::Scalar(2.0)),
			AnimationPoseState::default(),
		))
		.id();
	let tip_a = app
		.world_mut()
		.spawn((AnimationSocketTracker::transform(hero_a, ["sword"], "tip"), Transform::default()))
		.id();
	let tip_b = app
		.world_mut()
		.spawn((AnimationSocketTracker::transform(hero_b, ["sword"], "tip"), Transform::default()))
		.id();

	for step in 0..=3 {
		if step > 0 {
			app.world_mut().get_mut::<AnimationPlayer2d>(hero_a).unwrap().advance_ticks(1000.0);
		}
		app.update();
		let arm_art = app
			.world()
			.get::<AnimationPoseState>(hero_a)
			.unwrap()
			.slot(&[], "armArt")
			.and_then(|s| s.attachment.clone());
		let tf_a = *app.world().get::<Transform>(tip_a).unwrap();
		let tf_b = *app.world().get::<Transform>(tip_b).unwrap();
		let markers: Vec<_> = app.world_mut().resource_mut::<Messages<AnimationMarkerEvent>>().drain().collect();
		println!(
			"step={step} hero_a.armArt={arm_art:?} tip_a=({:.2}, {:.2}) tip_b=({:.2}, {:.2}) markers={:?}",
			tf_a.translation.x,
			tf_a.translation.y,
			tf_b.translation.x,
			tf_b.translation.y,
			markers.iter().map(|m| (&m.name, m.tick)).collect::<Vec<_>>(),
		);
	}
}
