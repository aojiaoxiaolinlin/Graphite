//! Headless Bevy multi-instance stress benchmark covering 2, 32, and 100 entities
//! sharing a single G2DA v1 `CompiledAnimation` asset with independent playback rhythms,
//! wind/IK parameters, skin swaps, upper/lower body layered blending, and socket trackers.
//!
//! Run in release mode:
//! `cargo run --release --example multi_instance_bench`

#[allow(dead_code)]
#[path = "../../animation-runtime/animation-bench/examples/support/mod.rs"]
mod support;

use animation_asset::{AssetCodec, Binary, Json, Precision, Value};
use animation_bevy::{
	AnimationBevyPlugin, AnimationMeshSlots, AnimationPlayer2d, AnimationPoseState, AnimationSocketTracker, CompiledAnimation,
};
use bevy::MinimalPlugins;
use bevy::app::App;
use bevy::asset::{AssetPlugin, Assets};
use bevy::transform::components::Transform;
use serde_json::json;
use std::hint::black_box;
use std::sync::Arc;
use std::time::Instant;
use support::live_bytes;

const SWING_JSON: &[u8] = include_bytes!("../../animation-runtime/samples/swing.json");
const TICKS: [f64; 5] = [11000.0, 12000.0, 13000.0, 14000.0, 20000.0];

fn build_shared_g2da_bytes() -> Vec<u8> {
	let mut doc: serde_json::Value = serde_json::from_slice(SWING_JSON).unwrap();
	let w_arm = json!([{"joint": 0, "weight": 1.0}]);
	let w_mid = json!([{"joint": 0, "weight": 0.5}, {"joint": 1, "weight": 0.5}]);
	let w_hand = json!([{"joint": 1, "weight": 1.0}]);

	let hero = &mut doc["definitions"][0];
	hero["joints"] = json!([
		{"id": "arm", "rest": {"translation": [2, 3]}},
		{"id": "elbow", "parent": "arm", "rest": {"translation": [5, 0]}},
		{"id": "hand", "parent": "elbow", "rest": {"translation": [5, 0]}},
		{"id": "leg"}
	]);
	hero["parameters"].as_array_mut().unwrap().extend([
		json!({"name": "aimX", "type": "scalar", "default": 8.0}),
		json!({"name": "aimY", "type": "scalar", "default": 5.0}),
	]);
	let sleeve_art = json!({
		"id": "sleeve",
		"points": [[-1.1, -1.0], [0.0, -1.0], [1.1, -1.0], [1.1, 1.0], [0.0, 1.0], [-1.1, 1.0]],
		"paths": [{
			"fillRule": "non_zero",
			"fill": [20, 110, 190, 255],
			"stroke": {"width": 0.15, "color": [10, 20, 30, 255]},
			"contours": [{
				"start": 0,
				"closed": true,
				"winding": "clockwise",
				"segments": [
					{"type": "line", "to": 1},
					{"type": "line", "to": 2},
					{"type": "line", "to": 3},
					{"type": "line", "to": 4},
					{"type": "line", "to": 5}
				]
			}]
		}],
		"surfaceSockets": [
			{"id": "cuff", "path": 0, "contour": 0, "segment": 1, "t": 0.5}
		],
		"skin": {
			"inverseBind": [
				[1, 0, 0, 1, 0, 0],
				[1, 0, 0, 1, 0, 0],
				[1, 0, 0, 1, 0, 0],
				[1, 0, 0, 1, 0, 0]
			],
			"weights": [w_arm, w_mid, w_hand, w_hand, w_mid, w_arm]
		},
		"mesh": {
			"vertices": [[-1.1, -1.0], [0.0, -1.0], [1.1, -1.0], [1.1, 1.0], [0.0, 1.0], [-1.1, 1.0]],
			"triangles": [[[0, 1, 5], [1, 4, 5], [1, 2, 3], [1, 3, 4]]],
			"weights": [w_arm, w_mid, w_hand, w_hand, w_mid, w_arm],
			"poseRanges": [
				{"joint": 0, "rotation": [-3.2, 3.2]},
				{"joint": 1, "rotation": [-2.2, 2.2]}
			],
			"scaleRange": [0.5, 2.0]
		}
	});
	let smear_art = json!({
		"id": "smear",
		"points": [[-1.0, -0.8], [1.2, -0.8], [1.2, 0.8], [-1.0, 0.8]],
		"paths": [{
			"fillRule": "non_zero",
			"fill": [220, 90, 40, 255],
			"contours": [{
				"start": 0,
				"closed": true,
				"winding": "clockwise",
				"segments": [
					{"type": "line", "to": 1},
					{"type": "line", "to": 2},
					{"type": "line", "to": 3}
				]
			}]
		}]
	});
	hero["slots"][0]["attachments"] = json!([sleeve_art, smear_art]);
	hero["rig"] = json!({
		"twoBoneIk": [{
			"root": "arm",
			"mid": "elbow",
			"tip": "hand",
			"clockwise": false,
			"target": {"x": "aimX", "y": "aimY"}
		}],
		"skins": {
			"day": {"armArt": "sleeve"},
			"night": {"armArt": "smear"}
		},
		"layers": [
			{"id": "lower", "clip": "run", "mask": ["leg"], "weight": 1.0},
			{"id": "upper", "clip": "strike", "mask": ["hand"], "weight": 1.0}
		]
	});
	hero["clips"].as_array_mut().unwrap().extend([
		json!({
			"name": "run",
			"duration": 24000,
			"samplers": [{"input": "time", "keys": [0, 12000, 24000], "values": [-0.6, 0.6, -0.6], "interpolation": "linear"}],
			"channels": [{"target": "leg", "property": "rotation", "sampler": 0}]
		}),
		json!({
			"name": "strike",
			"duration": 24000,
			"samplers": [{"input": "time", "keys": [0, 12000, 24000], "values": [0.0, 1.0, 0.0], "interpolation": "linear"}],
			"channels": [{"target": "hand", "property": "rotation", "sampler": 0, "scaleBy": "wind"}]
		}),
	]);

	let decoded = Json::decode(&serde_json::to_vec(&doc).unwrap()).unwrap();
	Binary::encode_with_precision(&decoded, Precision::F64).unwrap()
}

fn main() {
	let g2da = build_shared_g2da_bytes();
	let compiled = CompiledAnimation::from_binary_bytes(&g2da).unwrap();
	println!("Bevy headless multi-instance bench | G2DA v1: {} B | debug_assertions={}", g2da.len(), cfg!(debug_assertions));

	for count in [2usize, 32, 100] {
		let mut app = App::new();
		app.add_plugins((MinimalPlugins, AssetPlugin::default(), AnimationBevyPlugin));
		let shared = app.world_mut().resource_mut::<Assets<CompiledAnimation>>().add(compiled.clone());
		for _ in 0..5 {
			app.update();
		}

		let before = live_bytes();
		let mut entities = Vec::with_capacity(count);
		for i in 0..count {
			let mut player = AnimationPlayer2d::new(shared.clone(), "swing")
				.with_tick(TICKS[i % TICKS.len()])
				.with_paused(true)
				.with_speed(0.5 + (i % 4) as f64 * 0.25)
				.with_parameter("wind", Value::Scalar(0.2 + (i % 5) as f64 * 0.4))
				.with_parameter("aimX", Value::Scalar(6.0 + (i % 5) as f64))
				.with_parameter("aimY", Value::Scalar(4.0 + (i % 4) as f64))
				.with_clock("flame", (i as f64 * 350.0) % 24000.0);
			let rig = player.rig_mut(&[]);
			rig.skin = Some(if i % 2 == 0 { "day" } else { "night" }.into());
			let lower = rig.layers.entry("lower".into()).or_default();
			lower.tick = Some((i as f64 * 500.0) % 24000.0);
			lower.looping = true;
			lower.weight = Some(1.0);
			let upper = rig.layers.entry("upper".into()).or_default();
			upper.tick = Some((i as f64 * 700.0) % 24000.0);
			upper.looping = true;
			upper.weight = Some(0.8);
			upper.parameters.insert("wind".into(), Value::Scalar(1.0 + (i % 3) as f64 * 0.5));

			let entity = app
				.world_mut()
				.spawn((
					player,
					AnimationPoseState::default(),
					AnimationMeshSlots::default(),
					Transform::from_xyz((i % 10) as f32 * 40.0, (i / 10) as f32 * 40.0, 0.0),
				))
				.id();
			app.world_mut()
				.spawn((AnimationSocketTracker::transform(entity, ["sword"], "tip"), Transform::default()));
			app.world_mut()
				.spawn((AnimationSocketTracker::surface(entity, Vec::<String>::new(), "armArt", "cuff"), Transform::default()));
			entities.push(entity);
		}
		let after_spawn = live_bytes();

		// Confirm shared Arc<Player>.
		{
			let assets = app.world().resource::<Assets<CompiledAnimation>>();
			let first = assets.get(&shared).unwrap().player_arc();
			for &entity in &entities {
				let handle = &app.world().get::<AnimationPlayer2d>(entity).unwrap().asset;
				assert!(Arc::ptr_eq(&assets.get(handle).unwrap().player_arc(), &first));
			}
		}

		// Warm up.
		for step in 0..30 {
			for (i, &entity) in entities.iter().enumerate() {
				app.world_mut()
					.get_mut::<AnimationPlayer2d>(entity)
					.unwrap()
					.seek_tick(TICKS[(step + i) % TICKS.len()]);
			}
			app.update();
		}
		let resident = live_bytes().saturating_sub(before);

		let mut times = [0.0_f64; 180];
		for (step, slot) in times.iter_mut().enumerate() {
			let start = Instant::now();
			for (i, &entity) in entities.iter().enumerate() {
				app.world_mut()
					.get_mut::<AnimationPlayer2d>(entity)
					.unwrap()
					.seek_tick(TICKS[(step + i) % TICKS.len()]);
			}
			app.update();
			black_box(app.world().get::<AnimationPoseState>(entities[step % count]).unwrap().slots.len());
			*slot = start.elapsed().as_secs_f64() * 1e6;
		}
		times.sort_unstable_by(f64::total_cmp);
		let p50 = times[89];
		let p95 = times[170];
		println!(
			"Bevy entities={count:>3} | update p50={p50:>8.2} us p95={p95:>8.2} us | spawn={} B | resident_with_pose_mesh={} B ({:.1} KiB/entity)",
			after_spawn.saturating_sub(before),
			resident,
			resident as f64 / count as f64 / 1024.0
		);
	}
}
