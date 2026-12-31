//! Multi-instance G2DA v1 sampling benchmark comparing `Instance::sample()` vs
//! `Instance::sample_into(&mut SampleScratch)` across 2, 32, and 100 instances
//! sharing a single compiled `Player` with independent clocks, wind parameters,
//! skin swaps, 2-bone IK, and upper/lower body layered blending.
//!
//! Run in release mode:
//! `cargo run --release -p animation-bench --example multi_instance`

use animation_asset::{Asset, AssetCodec, Binary, Json, Precision, Value};
use animation_player::{LayerInput, Player, RigInputs};
use serde_json::json;
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::f64::consts::FRAC_PI_2;
use std::hint::black_box;
use std::time::Duration;

#[cfg(target_os = "linux")]
fn now() -> Duration {
	use rustix::time::{ClockId, clock_gettime};
	clock_gettime(ClockId::ThreadCPUTime).try_into().unwrap()
}

#[cfg(not(target_os = "linux"))]
fn now() -> Duration {
	static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
	START.get_or_init(std::time::Instant::now).elapsed()
}

struct CountingAllocator;

thread_local! {
	static TRACKING: Cell<bool> = const { Cell::new(false) };
	static ALLOC_CALLS: Cell<usize> = const { Cell::new(0) };
	static ALLOC_BYTES: Cell<usize> = const { Cell::new(0) };
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

unsafe impl GlobalAlloc for CountingAllocator {
	unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
		let ptr = unsafe { System.alloc(layout) };
		if !ptr.is_null() {
			let _ = TRACKING.try_with(|active| {
				if active.get() {
					let _ = ALLOC_CALLS.try_with(|c| c.set(c.get() + 1));
					let _ = ALLOC_BYTES.try_with(|b| b.set(b.get() + layout.size()));
				}
			});
		}
		ptr
	}

	unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
		unsafe { System.dealloc(ptr, layout) }
	}

	unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
		let new_ptr = unsafe { System.realloc(ptr, layout, new_size) };
		if !new_ptr.is_null() {
			let _ = TRACKING.try_with(|active| {
				if active.get() {
					let _ = ALLOC_CALLS.try_with(|c| c.set(c.get() + 1));
					let _ = ALLOC_BYTES.try_with(|b| b.set(b.get() + new_size));
				}
			});
		}
		new_ptr
	}
}

fn measure_allocs<R>(f: impl FnOnce() -> R) -> (R, usize, usize) {
	ALLOC_CALLS.with(|c| c.set(0));
	ALLOC_BYTES.with(|b| b.set(0));
	TRACKING.with(|t| t.set(true));
	let result = f();
	TRACKING.with(|t| t.set(false));
	(result, ALLOC_CALLS.with(Cell::get), ALLOC_BYTES.with(Cell::get))
}

const SWING_JSON: &[u8] = include_bytes!("../../samples/swing.json");
const TICKS: [f64; 5] = [11000., 12000., 13000., 14000., 20000.];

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
		json!({"name": "bend", "type": "scalar", "default": FRAC_PI_2}),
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

	let asset: Asset = Json::decode(&serde_json::to_vec(&doc).unwrap()).unwrap();
	Binary::encode_with_precision(&asset, Precision::F64).unwrap()
}

fn measure_us(mut run: impl FnMut(usize)) -> (f64, f64) {
	for i in 0..60 {
		run(i);
	}
	let mut times = [0.0_f64; 360];
	for (i, slot) in times.iter_mut().enumerate() {
		let start = now();
		run(i);
		*slot = (now() - start).as_secs_f64() * 1e6;
	}
	times.sort_unstable_by(f64::total_cmp);
	(times[179], times[341])
}

fn main() {
	let g2da = build_shared_g2da_bytes();
	let asset = Binary::decode(&g2da).unwrap();
	let player = Player::compile(asset).unwrap();
	println!("G2DA v1 shared asset: {} bytes, debug_assertions={}", g2da.len(), cfg!(debug_assertions));

	for count in [2usize, 32, 100] {
		let mut actors = Vec::with_capacity(count);
		for i in 0..count {
			let mut actor = player.instance();
			actor.set_parameter("wind", Value::Scalar(0.2 + (i % 5) as f64 * 0.4)).unwrap();
			actor.set_parameter("aimX", Value::Scalar(6.0 + (i % 5) as f64)).unwrap();
			actor.set_parameter("aimY", Value::Scalar(4.0 + (i % 4) as f64)).unwrap();
			actor.set_time("flame", Some((i as f64 * 350.0) % 24000.0)).unwrap();
			let mut rig = RigInputs::default();
			rig.skin = Some(if i % 2 == 0 { "day" } else { "night" }.into());
			rig.layers.insert(
				"lower".into(),
				LayerInput {
					tick: Some((i as f64 * 500.0) % 24000.0),
					looping: true,
					weight: Some(1.0),
					parameters: Default::default(),
				},
			);
			rig.layers.insert(
				"upper".into(),
				LayerInput {
					tick: Some((i as f64 * 700.0) % 24000.0),
					looping: true,
					weight: Some(0.8),
					parameters: [("wind".into(), Value::Scalar(1.0 + (i % 3) as f64 * 0.5))].into_iter().collect(),
				},
			);
			actor.set_rig(&[], &rig).unwrap();
			actors.push(actor);
		}

		// Verify bit-exact equivalence across all instances before timing.
		let mut scratch = player.scratch();
		for (i, actor) in actors.iter().enumerate() {
			let tick = TICKS[i % TICKS.len()];
			let expected = actor.sample("swing", tick).unwrap();
			let actual = actor.sample_into("swing", tick, &mut scratch).unwrap();
			assert_eq!(actual, &expected);
		}

		let (base_p50, base_p95) = measure_us(|frame_idx| {
			for (i, actor) in actors.iter().enumerate() {
				let tick = TICKS[(frame_idx + i) % TICKS.len()];
				black_box(actor.sample("swing", tick).unwrap());
			}
		});
		let (_, base_allocs, base_bytes) = measure_allocs(|| {
			for (i, actor) in actors.iter().enumerate() {
				let tick = TICKS[i % TICKS.len()];
				black_box(actor.sample("swing", tick).unwrap());
			}
		});

		// Warm up scratch before timing & allocation audit.
		for frame_idx in 0..TICKS.len() {
			for (i, actor) in actors.iter().enumerate() {
				let tick = TICKS[(frame_idx + i) % TICKS.len()];
				black_box(actor.sample_into("swing", tick, &mut scratch).unwrap());
			}
		}

		let (scratch_p50, scratch_p95) = measure_us(|frame_idx| {
			for (i, actor) in actors.iter().enumerate() {
				let tick = TICKS[(frame_idx + i) % TICKS.len()];
				black_box(actor.sample_into("swing", tick, &mut scratch).unwrap());
			}
		});
		let (_, scratch_allocs, scratch_bytes) = measure_allocs(|| {
			for (i, actor) in actors.iter().enumerate() {
				let tick = TICKS[i % TICKS.len()];
				black_box(actor.sample_into("swing", tick, &mut scratch).unwrap());
			}
		});
		assert_eq!((scratch_allocs, scratch_bytes), (0, 0));

		let speedup_p50 = base_p50 / scratch_p50;
		println!(
			"instances={count:>3} | sample(): p50={base_p50:>7.2} us p95={base_p95:>7.2} us allocs={base_allocs:>5} ({base_bytes:>7} B) | sample_into(): p50={scratch_p50:>7.2} us p95={scratch_p95:>7.2} us allocs={scratch_allocs} ({scratch_bytes} B) | speedup={speedup_p50:.2}x"
		);
	}
}
