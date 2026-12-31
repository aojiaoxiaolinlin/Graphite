use animation_asset::{Asset, AssetCodec, Binary, Json, Precision, Value};
use animation_player::{Layer, LayerInput, MeshFallback, MeshPose, Player, RigInputs, SampleScratch};
use serde_json::json;
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::f64::consts::FRAC_PI_2;

struct ThreadCountingAllocator;

thread_local! {
	static TRACKING: Cell<bool> = const { Cell::new(false) };
	static ALLOC_CALLS: Cell<usize> = const { Cell::new(0) };
	static ALLOC_BYTES: Cell<usize> = const { Cell::new(0) };
}

#[global_allocator]
static ALLOCATOR: ThreadCountingAllocator = ThreadCountingAllocator;

unsafe impl GlobalAlloc for ThreadCountingAllocator {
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
	let calls = ALLOC_CALLS.with(Cell::get);
	let bytes = ALLOC_BYTES.with(Cell::get);
	(result, calls, bytes)
}

const SWING_JSON: &[u8] = include_bytes!("../../samples/swing.json");

/// Build a G2DA v1 binary asset combining swing's nested sword hierarchy with
/// 2-bone IK, day/night skin swap, upper/lower motion layers, morphs, surface sockets,
/// and a skinned mesh cache (reuses at 90°, flips at 120°).
fn rich_rig_g2da_asset() -> Asset {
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

	let decoded = Json::decode(&serde_json::to_vec(&doc).unwrap()).unwrap();
	let g2da = Binary::encode_with_precision(&decoded, Precision::F64).unwrap();
	Binary::decode(&g2da).unwrap()
}

#[test]
fn sample_into_and_blend_into_are_bit_exact_with_sample_and_blend() {
	let swing_player = Player::compile(Json::decode(SWING_JSON).unwrap()).unwrap();
	let rig_player = Player::compile(rich_rig_g2da_asset()).unwrap();

	let mut swing_actor = swing_player.instance();
	let mut rig_actor = rig_player.instance();
	let mut scratch = SampleScratch::new();

	// 1. Sample swing.json across key frames, exposure changes, independent clocks, and wind.
	for (idx, tick) in [0., 11000., 12000., 13000., 14000., 20000., 24000.].into_iter().enumerate() {
		swing_actor.set_parameter("wind", Value::Scalar(0.5 + idx as f64 * 0.25)).unwrap();
		swing_actor
			.set_time("flame", if idx % 2 == 0 { Some(tick * 0.5) } else { None })
			.unwrap();
		let expected = swing_actor.sample("swing", tick).unwrap();
		let actual = swing_actor.sample_into("swing", tick, &mut scratch).unwrap();
		assert_eq!(actual, &expected, "swing sample_into mismatch at tick {tick}");
	}

	// 2. Switch the same SampleScratch to a different Player (rich rig G2DA v1) and test IK, skins, layers, and mesh reuse.
	for step in 0..8 {
		let tick = 10000. + step as f64 * 1500.;
		rig_actor.set_parameter("wind", Value::Scalar(1.0 + (step % 3) as f64 * 0.5)).unwrap();
		rig_actor.set_parameter("aimX", Value::Scalar(6.0 + (step % 4) as f64)).unwrap();
		rig_actor.set_parameter("aimY", Value::Scalar(4.0 + (step % 3) as f64)).unwrap();
		let mut rig = RigInputs::default();
		rig.skin = Some(if step % 2 == 0 { "day" } else { "night" }.into());
		rig.layers.insert(
			"lower".into(),
			LayerInput {
				tick: Some((step as f64 * 3000.) % 24000.),
				looping: true,
				weight: Some(1.0),
				parameters: Default::default(),
			},
		);
		rig.layers.insert(
			"upper".into(),
			LayerInput {
				tick: Some((step as f64 * 4000.) % 24000.),
				looping: true,
				weight: Some(0.75),
				parameters: [("wind".into(), Value::Scalar(1.5))].into_iter().collect(),
			},
		);
		rig_actor.set_rig(&[], &rig).unwrap();

		let expected = rig_actor.sample("swing", tick).unwrap();
		let actual = rig_actor.sample_into("swing", tick, &mut scratch).unwrap();
		assert_eq!(actual, &expected, "rig sample_into mismatch at step {step}");

		// Also verify explicit masked blend_into matches blend() bit-for-bit.
		let mask = ["leg", "hand"];
		let layers = [
			Layer::new("swing", tick),
			Layer {
				clip: "run",
				tick: tick * 0.5,
				looping: true,
				weight: 0.6,
				mask: Some(&mask),
			},
		];
		let expected_blend = rig_actor.blend(&layers, 0).unwrap();
		let actual_blend = rig_actor.blend_into(&layers, 0, &mut scratch).unwrap();
		assert_eq!(actual_blend, &expected_blend, "blend_into mismatch at step {step}");
	}

	// 3. Error recovery: a failed sample_into must not poison subsequent valid calls.
	assert!(rig_actor.sample_into("nonexistent_clip", 0., &mut scratch).is_err());
	let expected = rig_actor.sample("swing", 12000.).unwrap();
	let recovered = rig_actor.sample_into("swing", 12000., &mut scratch).unwrap();
	assert_eq!(recovered, &expected);

	// 4. clear() resets scratch cleanly and still produces bit-exact output.
	scratch.clear();
	let after_clear = rig_actor.sample_into("swing", 12000., &mut scratch).unwrap();
	assert_eq!(after_clear, &expected);
}

#[test]
fn steady_state_sample_into_performs_zero_heap_allocations_across_100_instances() {
	let player = Player::compile(rich_rig_g2da_asset()).unwrap();
	let mut actors = Vec::with_capacity(100);
	for i in 0..100 {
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

	let mut scratch = player.scratch();
	let ticks = [11000., 12000., 13000., 14000., 20000.];

	// Warm up scratch buffers across all attachment/mesh combinations.
	for &tick in &ticks {
		for actor in &actors {
			let frame = actor.sample_into("swing", tick, &mut scratch).unwrap();
			assert!(frame.pose(&["sword"]).is_some());
		}
	}

	// Steady-state audit: 100 instances sampled via sample_into must do 0 heap allocations.
	let (reused_sum, scratch_calls, scratch_bytes) = measure_allocs(|| {
		let mut acc = 0.0_f64;
		for (i, actor) in actors.iter().enumerate() {
			let tick = ticks[i % ticks.len()];
			let frame = actor.sample_into("swing", tick, &mut scratch).unwrap();
			acc += frame.root().transform("hand").unwrap().world.translation.x;
			acc += frame.pose(&["sword"]).unwrap().transform("tip").unwrap().world.translation.y;
			if let MeshPose::Reuse { vertices, .. } = &frame.root().slot("armArt").unwrap().mesh {
				acc += vertices[0].x;
			}
		}
		acc
	});
	assert_eq!(scratch_calls, 0, "expected 0 heap allocations in steady-state sample_into, got {scratch_calls} ({scratch_bytes} B)");
	assert_eq!(scratch_bytes, 0);

	// Baseline sample() allocates on every instance and produces the exact same numerical sum.
	let (baseline_sum, baseline_calls, baseline_bytes) = measure_allocs(|| {
		let mut acc = 0.0_f64;
		for (i, actor) in actors.iter().enumerate() {
			let tick = ticks[i % ticks.len()];
			let frame = actor.sample("swing", tick).unwrap();
			acc += frame.root().transform("hand").unwrap().world.translation.x;
			acc += frame.pose(&["sword"]).unwrap().transform("tip").unwrap().world.translation.y;
			if let MeshPose::Reuse { vertices, .. } = &frame.root().slot("armArt").unwrap().mesh {
				acc += vertices[0].x;
			}
		}
		acc
	});
	assert_eq!(reused_sum.to_bits(), baseline_sum.to_bits());
	assert!(baseline_calls > 0 && baseline_bytes > 0);
}

#[test]
fn mesh_pool_recycles_cleanly_across_reuse_and_fallback_transitions() {
	let player = Player::compile(rich_rig_g2da_asset()).unwrap();
	let mut actor = player.instance();
	let mut scratch = player.scratch();

	// Warm up both day (cached mesh) and night (uncached mesh) + scale fallback.
	let mut day = RigInputs::default();
	day.skin = Some("day".into());
	let mut night = RigInputs::default();
	night.skin = Some("night".into());

	for _ in 0..2 {
		actor.set_rig(&[], &day).unwrap();
		actor.set_display_scale(1.0).unwrap();
		let _ = actor.sample_into("swing", 12000., &mut scratch).unwrap();
		actor.set_display_scale(4.0).unwrap();
		let f = actor.sample_into("swing", 12000., &mut scratch).unwrap();
		assert_eq!(f.root().slot("armArt").unwrap().mesh, MeshPose::Retessellate(MeshFallback::Scale));
		actor.set_rig(&[], &night).unwrap();
		let f = actor.sample_into("swing", 12000., &mut scratch).unwrap();
		assert_eq!(f.root().slot("armArt").unwrap().mesh, MeshPose::Uncached);
	}

	// Steady-state transitions across Reuse -> Scale fallback -> Uncached -> Reuse: 0 allocations.
	let (_, calls, bytes) = measure_allocs(|| {
		actor.set_display_scale(1.0).unwrap();
		let f = actor.sample_into("swing", 12000., &mut scratch).unwrap();
		assert_eq!(f.root().slot("armArt").unwrap().mesh, MeshPose::Uncached);
		actor.set_display_scale(4.0).unwrap();
		let _ = actor.sample_into("swing", 12000., &mut scratch).unwrap();
	});
	assert_eq!((calls, bytes), (0, 0));

	actor.set_rig(&[], &day).unwrap();
	actor.set_display_scale(1.0).unwrap();
	let _ = actor.sample_into("swing", 12000., &mut scratch).unwrap();
	let (_, calls, bytes) = measure_allocs(|| {
		let f = actor.sample_into("swing", 12000., &mut scratch).unwrap();
		assert!(matches!(
			f.root().slot("armArt").unwrap().mesh,
			MeshPose::Reuse { .. } | MeshPose::Retessellate(_)
		));
	});
	assert_eq!((calls, bytes), (0, 0));
}
