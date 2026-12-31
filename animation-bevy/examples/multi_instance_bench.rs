//! Headless Bevy multi-instance stress benchmark covering 2, 32, and 100 entities
//! sharing a single G2DA v1 `CompiledAnimation` asset with independent playback rhythms,
//! wind/IK parameters, skin swaps, upper/lower body layered blending, and socket followers.
//!
//! Compares baseline (`reuse_buffers = false`) vs optimized (`reuse_buffers = true`) on the
//! same machine, reporting `App::update()` P50 / P95 latency and per-frame heap allocations.
//!
//! Run in release mode:
//! `cargo run --release --example multi_instance_bench`

use animation_asset::{AssetCodec, Binary, Json, Precision, Value};
use animation_bevy::{
	AnimationBevyConfig, AnimationBevyPlugin, AnimationMeshSlots, AnimationPlayer2d, AnimationPoseState, AnimationSocketFollower, CompiledAnimation,
};
use bevy::MinimalPlugins;
use bevy::app::App;
use bevy::asset::{AssetPlugin, Assets};
use bevy::transform::components::Transform;
use serde_json::json;
use std::alloc::{GlobalAlloc, Layout, System};
use std::hint::black_box;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::time::Instant;

#[global_allocator]
static HEAP: CountingAllocator = CountingAllocator;

static LIVE_BYTES: AtomicUsize = AtomicUsize::new(0);
static ALLOC_COUNT: AtomicU64 = AtomicU64::new(0);
static ALLOC_BYTES: AtomicU64 = AtomicU64::new(0);

struct CountingAllocator;

// SAFETY: forwards all calls directly to System allocator without allocating or unwinding.
unsafe impl GlobalAlloc for CountingAllocator {
	unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
		let ptr = unsafe { System.alloc(layout) };
		if !ptr.is_null() {
			LIVE_BYTES.fetch_add(layout.size(), Relaxed);
			ALLOC_COUNT.fetch_add(1, Relaxed);
			ALLOC_BYTES.fetch_add(layout.size() as u64, Relaxed);
		}
		ptr
	}

	unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
		unsafe { System.dealloc(ptr, layout) };
		LIVE_BYTES.fetch_sub(layout.size(), Relaxed);
	}

	unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
		let new = unsafe { System.realloc(ptr, layout, size) };
		if !new.is_null() {
			LIVE_BYTES.fetch_add(size.wrapping_sub(layout.size()), Relaxed);
			ALLOC_COUNT.fetch_add(1, Relaxed);
			ALLOC_BYTES.fetch_add(size as u64, Relaxed);
		}
		new
	}
}

fn live_bytes() -> usize {
	LIVE_BYTES.load(Relaxed)
}

fn alloc_snapshot() -> (u64, u64) {
	(ALLOC_COUNT.load(Relaxed), ALLOC_BYTES.load(Relaxed))
}

const SWING_JSON: &[u8] = include_bytes!("../../animation-runtime/samples/swing.json");
const TICKS: [f64; 5] = [11000.0, 12000.0, 13000.0, 14000.0, 20000.0];
const MEASURE_STEPS: usize = 180;

#[derive(Debug, Clone, Copy)]
struct BenchResult {
	p50_us: f64,
	p95_us: f64,
	allocs_per_frame: f64,
	bytes_per_frame: f64,
	spawn_bytes: usize,
	resident_bytes: usize,
}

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

fn run_case(compiled: &CompiledAnimation, count: usize, reuse_buffers: bool) -> BenchResult {
	let mut app = App::new();
	app.add_plugins((MinimalPlugins, AssetPlugin::default(), AnimationBevyPlugin));
	app.world_mut().resource_mut::<AnimationBevyConfig>().reuse_buffers = reuse_buffers;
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
			.spawn((AnimationSocketFollower::new(entity, "tip").with_instance_path(["sword"]), Transform::default()));
		app.world_mut()
			.spawn((AnimationSocketFollower::new(entity, "cuff").with_slot("armArt"), Transform::default()));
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
	let resident_bytes = live_bytes().saturating_sub(before);

	let (allocs_before, bytes_before) = alloc_snapshot();
	let mut times = [0.0_f64; MEASURE_STEPS];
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
	let (allocs_after, bytes_after) = alloc_snapshot();

	times.sort_unstable_by(f64::total_cmp);
	BenchResult {
		p50_us: times[MEASURE_STEPS / 2 - 1],
		p95_us: times[(MEASURE_STEPS * 95) / 100 - 1],
		allocs_per_frame: (allocs_after - allocs_before) as f64 / MEASURE_STEPS as f64,
		bytes_per_frame: (bytes_after - bytes_before) as f64 / MEASURE_STEPS as f64,
		spawn_bytes: after_spawn.saturating_sub(before),
		resident_bytes,
	}
}

fn main() {
	let g2da = build_shared_g2da_bytes();
	let compiled = CompiledAnimation::from_binary_bytes(&g2da).unwrap();
	println!(
		"Bevy headless multi-instance bench | G2DA v1: {} B | debug_assertions={}",
		g2da.len(),
		cfg!(debug_assertions)
	);
	println!("Mode comparison: baseline (reuse_buffers=false) vs optimized (reuse_buffers=true)");

	for count in [2usize, 32, 100] {
		let base = run_case(&compiled, count, false);
		let opt = run_case(&compiled, count, true);
		let p50_delta = (1.0 - opt.p50_us / base.p50_us) * 100.0;
		let p95_delta = (1.0 - opt.p95_us / base.p95_us) * 100.0;
		let alloc_delta = (1.0 - opt.allocs_per_frame / base.allocs_per_frame.max(1.0)) * 100.0;
		let bytes_delta = (1.0 - opt.bytes_per_frame / base.bytes_per_frame.max(1.0)) * 100.0;

		println!(
			"\n[entities={count:>3}] spawn={} B | resident(base/opt)={} B / {} B ({:.1} KiB/entity)",
			opt.spawn_bytes,
			base.resident_bytes,
			opt.resident_bytes,
			opt.resident_bytes as f64 / count as f64 / 1024.0
		);
		println!(
			"  baseline  | update p50={:>8.2} us p95={:>8.2} us | allocs/frame={:>8.1} | alloc_bytes/frame={:>10.0} B",
			base.p50_us, base.p95_us, base.allocs_per_frame, base.bytes_per_frame
		);
		println!(
			"  optimized | update p50={:>8.2} us p95={:>8.2} us | allocs/frame={:>8.1} | alloc_bytes/frame={:>10.0} B",
			opt.p50_us, opt.p95_us, opt.allocs_per_frame, opt.bytes_per_frame
		);
		println!(
			"  delta     | p50 {:+.1}% | p95 {:+.1}% | allocs {:+.1}% | alloc_bytes {:+.1}%",
			-p50_delta, -p95_delta, -alloc_delta, -bytes_delta
		);
	}
}
