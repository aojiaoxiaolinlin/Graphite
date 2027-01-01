use animation_asset::{Asset, AssetCodec, Binary, Precision, Value};
use animation_bevy::{
	AnimationBevyConfig, AnimationBevyPlugin, AnimationMarkerEvent, AnimationMeshSlots, AnimationPlayer2d, AnimationPoseState, AnimationSlotSurface,
	AnimationSocketFollower, AnimationSocketTracker, AnimationTrack, CompiledAnimation, RetessellationReason, SlotMeshMode,
};
use bevy::MinimalPlugins;
use bevy::app::App;
use bevy::asset::{AssetPlugin, Assets};
use bevy::color::Color;
use bevy::ecs::message::Messages;
use bevy::math::Vec3;
use bevy::mesh::{Indices, Mesh, VertexAttributeValues};
use bevy::time::TimeUpdateStrategy;
use bevy::transform::components::Transform;
use serde_json::json;
use std::f64::consts::FRAC_PI_2;
use std::sync::Arc;
use std::time::Duration;

const SWING_JSON: &[u8] = include_bytes!("../../animation-runtime/samples/swing.json");

fn headless_app() -> App {
	let mut app = App::new();
	app.add_plugins((MinimalPlugins, AssetPlugin::default(), AnimationBevyPlugin));
	app
}

fn load_swing_asset(app: &mut App, binary: bool) -> bevy::asset::Handle<CompiledAnimation> {
	let compiled = if binary {
		let parsed = animation_asset::Json::decode(SWING_JSON).unwrap();
		let g2da = Binary::encode_with_precision(&parsed, Precision::F64).unwrap();
		CompiledAnimation::from_bytes(&g2da).unwrap()
	} else {
		CompiledAnimation::from_bytes(SWING_JSON).unwrap()
	};
	app.world_mut().resource_mut::<Assets<CompiledAnimation>>().add(compiled)
}

fn drain_markers(app: &mut App) -> Vec<AnimationMarkerEvent> {
	let mut messages = app.world_mut().resource_mut::<Messages<AnimationMarkerEvent>>();
	messages.drain().collect()
}

fn assert_valid_bevy_mesh(mesh: &Mesh) -> (usize, usize) {
	let positions = match mesh.attribute(Mesh::ATTRIBUTE_POSITION).expect("mesh must have positions") {
		VertexAttributeValues::Float32x3(v) => v,
		other => panic!("unexpected position attribute format: {other:?}"),
	};
	assert!(!positions.is_empty(), "mesh must have non-empty vertices");
	for pos in positions {
		assert!(pos.iter().all(|c| c.is_finite()), "non-finite vertex position: {pos:?}");
	}
	let Some(Indices::U32(indices)) = mesh.indices() else {
		panic!("mesh must have u32 triangle indices");
	};
	assert!(!indices.is_empty(), "mesh must have non-empty triangle indices");
	assert_eq!(indices.len() % 3, 0, "triangle list indices must be a multiple of 3");
	for &idx in indices {
		assert!((idx as usize) < positions.len(), "triangle index {idx} out of bounds for {} vertices", positions.len());
	}
	(positions.len(), indices.len() / 3)
}

#[test]
fn live_aim_skin_and_motion_layers_belong_to_each_entity() {
	let mut source: serde_json::Value = serde_json::from_slice(SWING_JSON).unwrap();
	let hero = &mut source["definitions"][0];
	hero["joints"][0] = json!({"id":"hand","parent":"elbow","rest":{"translation":[5,0]}});
	hero["joints"]
		.as_array_mut()
		.unwrap()
		.extend([json!({"id":"elbow","parent":"arm","rest":{"translation":[5,0]}}), json!({"id":"leg"})]);
	for axis in ["x", "y"] {
		hero["parameters"].as_array_mut().unwrap().push(json!({"name":axis,"type":"scalar","default":6}));
	}
	hero["rig"] = json!({
		"twoBoneIk":[{"root":"arm","mid":"elbow","tip":"hand","clockwise":false,"target":{"x":"x","y":"y"}}],
		"skins":{"blue":{"armArt":"sleeve"},"red":{"armArt":"smear"}},
		"layers":[{"id":"lower","clip":"run","mask":["leg"],"weight":1}, {"id":"upper","clip":"strike","mask":["hand"],"weight":1}]
	});
	for (clip, joint) in [("run", "leg"), ("strike", "hand")] {
		hero["clips"].as_array_mut().unwrap().push(json!({"name":clip,"duration":100,
			"samplers":[{"input":"time","keys":[0,100],"values":[0,1],"interpolation":"linear"}],
			"channels":[{"target":joint,"property":"rotation","sampler":0,"scaleBy":"wind"}]
		}));
	}
	let mut app = headless_app();
	let asset = CompiledAnimation::from_json_bytes(&serde_json::to_vec(&source).unwrap()).unwrap();
	let shared = app.world_mut().resource_mut::<Assets<CompiledAnimation>>().add(asset);
	let mut spawn = |x, skin: &str, run, swing| {
		let mut player = AnimationPlayer2d::new(shared.clone(), "swing").with_paused(true).with_parameter("x", Value::Scalar(x));
		let rig = player.rig_mut(&[]);
		rig.skin = Some(skin.into());
		rig.layers.entry("lower".into()).or_default().tick = Some(run);
		let upper = rig.layers.entry("upper".into()).or_default();
		upper.tick = Some(swing);
		upper.parameters.insert("wind".into(), Value::Scalar(2.));
		app.world_mut().spawn((player, AnimationPoseState::default())).id()
	};
	let a = spawn(7., "blue", 10., 60.);
	let b = spawn(5., "red", 80., 30.);
	app.update();
	for (id, x, drawing, leg, hand) in [(a, 7., "sleeve", 0.1, 1.2), (b, 5., "smear", 0.8, 0.6)] {
		let state = app.world().get::<AnimationPoseState>(id).unwrap();
		assert!(state.last_error.is_none());
		let pose = state.root().unwrap();
		assert_eq!(state.slot(&[], "armArt").unwrap().attachment.as_deref(), Some(drawing));
		assert_eq!(pose.transforms["leg"].local.rotation, leg);
		assert_eq!(pose.transforms["hand"].local.rotation, hand);
		assert!(pose.transforms["hand"].world.translation.distance(animation_player::DVec2::new(x, 6.)) < 1e-10);
	}
	let before = app.world().get::<AnimationPoseState>(b).unwrap().poses.clone();
	let mut player = app.world_mut().get_mut::<AnimationPlayer2d>(a).unwrap();
	player.set_parameter("y", Value::Scalar(0.));
	player.rig_mut(&[]).skin = Some("red".into());
	app.update();
	let updated = app.world().get::<AnimationPoseState>(a).unwrap();
	assert!(updated.root().unwrap().transforms["hand"].world.translation.y.abs() < 1e-10);
	assert_eq!(updated.slot(&[], "armArt").unwrap().attachment.as_deref(), Some("smear"));
	assert_eq!(app.world().get::<AnimationPoseState>(b).unwrap().poses, before);
}

#[test]
fn dual_entities_share_compiled_swing_asset_and_sync_tip_socket_across_rfc_frames() {
	for use_binary in [false, true] {
		let mut app = headless_app();
		let shared_handle = load_swing_asset(&mut app, use_binary);

		// Spawn two characters sharing the exact same CompiledAnimation handle.
		let actor_a = app
			.world_mut()
			.spawn((
				AnimationPlayer2d::new(shared_handle.clone(), "swing").with_tick(11000.0).with_paused(true),
				AnimationPoseState::default(),
				AnimationMeshSlots::default(),
			))
			.id();
		let actor_b = app
			.world_mut()
			.spawn((
				AnimationPlayer2d::new(shared_handle.clone(), "swing").with_tick(20000.0).with_paused(true),
				AnimationPoseState::default(),
				AnimationMeshSlots::default(),
				Transform::from_xyz(100.0, 50.0, 0.0),
			))
			.id();

		let tip_a = app
			.world_mut()
			.spawn((AnimationSocketTracker::transform(actor_a, ["sword"], "tip"), Transform::default()))
			.id();
		let tip_b = app
			.world_mut()
			.spawn((AnimationSocketTracker::transform(actor_b, ["sword"], "tip"), Transform::default()))
			.id();

		// Confirm both entities reference the exact same underlying Arc<Player>.
		{
			let assets = app.world().resource::<Assets<CompiledAnimation>>();
			let player_a = assets.get(&app.world().get::<AnimationPlayer2d>(actor_a).unwrap().asset).unwrap().player_arc();
			let player_b = assets.get(&app.world().get::<AnimationPlayer2d>(actor_b).unwrap().asset).unwrap().player_arc();
			assert!(Arc::ptr_eq(&player_a, &player_b));
		}

		let rows = [
			(11000.0, -1.0 / 12.0, "sleeve", "lit", 4000.0),
			(12000.0, 0.0, "smear", "lit", 5000.0),
			(13000.0, 1.0 / 12.0, "smear", "steel", 0.0),
			(14000.0, 1.0 / 6.0, "sleeve", "steel", 1000.0),
			(20000.0, 2.0 / 3.0, "sleeve", "steel", 1000.0),
		];

		for (i, &(tick_a, angle_a, arm_art_a, blade_art_a, glow_a)) in rows.iter().enumerate() {
			let (tick_b, angle_b, arm_art_b, blade_art_b, glow_b) = rows[rows.len() - 1 - i];
			app.world_mut().get_mut::<AnimationPlayer2d>(actor_a).unwrap().seek_tick(tick_a);
			app.world_mut().get_mut::<AnimationPlayer2d>(actor_b).unwrap().seek_tick(tick_b);
			app.update();

			// Verify actor A
			let state_a = app.world().get::<AnimationPoseState>(actor_a).unwrap();
			assert!(state_a.last_error.is_none());
			assert!((state_a.root().unwrap().transforms["arm"].local.rotation - angle_a).abs() < 1e-12);
			assert_eq!(state_a.slot(&[], "armArt").unwrap().attachment.as_deref(), Some(arm_art_a));
			let sword_a = state_a.pose(&["sword"]).unwrap();
			assert_eq!(sword_a.tick, glow_a);
			assert_eq!(state_a.slot(&["sword"], "bladeArt").unwrap().attachment.as_deref(), Some(blade_art_a));

			let expected_tip_a_x = (2.0 + 16.0 * angle_a.cos()) as f32;
			let expected_tip_a_y = (3.0 + 16.0 * angle_a.sin()) as f32;
			let tf_a = app.world().get::<Transform>(tip_a).unwrap();
			assert!((tf_a.translation.x - expected_tip_a_x).abs() < 1e-4, "tip_a.x mismatch: {}", tf_a.translation.x);
			assert!((tf_a.translation.y - expected_tip_a_y).abs() < 1e-4, "tip_a.y mismatch: {}", tf_a.translation.y);

			// Verify actor B (simultaneously at a different frame AND translated by (100, 50))
			let state_b = app.world().get::<AnimationPoseState>(actor_b).unwrap();
			assert!(state_b.last_error.is_none());
			assert!((state_b.root().unwrap().transforms["arm"].local.rotation - angle_b).abs() < 1e-12);
			assert_eq!(state_b.slot(&[], "armArt").unwrap().attachment.as_deref(), Some(arm_art_b));
			let sword_b = state_b.pose(&["sword"]).unwrap();
			assert_eq!(sword_b.tick, glow_b);
			assert_eq!(state_b.slot(&["sword"], "bladeArt").unwrap().attachment.as_deref(), Some(blade_art_b));

			let expected_tip_b_x = 100.0 + (2.0 + 16.0 * angle_b.cos()) as f32;
			let expected_tip_b_y = 50.0 + (3.0 + 16.0 * angle_b.sin()) as f32;
			let tf_b = app.world().get::<Transform>(tip_b).unwrap();
			assert!((tf_b.translation.x - expected_tip_b_x).abs() < 1e-4, "tip_b.x mismatch: {}", tf_b.translation.x);
			assert!((tf_b.translation.y - expected_tip_b_y).abs() < 1e-4, "tip_b.y mismatch: {}", tf_b.translation.y);
		}
	}
}

#[test]
fn independent_wind_parameters_and_flame_clock_do_not_bleed_across_entities() {
	let mut app = headless_app();
	let shared_handle = load_swing_asset(&mut app, false);

	let actor_a = app
		.world_mut()
		.spawn((
			AnimationPlayer2d::new(shared_handle.clone(), "swing")
				.with_tick(12000.0)
				.with_paused(true)
				.with_parameter("wind", Value::Scalar(1.0)),
			AnimationPoseState::default(),
		))
		.id();
	let actor_b = app
		.world_mut()
		.spawn((
			AnimationPlayer2d::new(shared_handle.clone(), "swing")
				.with_tick(12000.0)
				.with_paused(true)
				.with_parameter("wind", Value::Scalar(2.0)),
			AnimationPoseState::default(),
		))
		.id();

	let tip_a = app
		.world_mut()
		.spawn((AnimationSocketTracker::transform(actor_a, ["sword"], "tip"), Transform::default()))
		.id();
	let tip_b = app
		.world_mut()
		.spawn((AnimationSocketTracker::transform(actor_b, ["sword"], "tip"), Transform::default()))
		.id();

	app.update();

	// At frame 12 (tick 12000): wind = 1 -> flame = 0.25 rad; wind = 2 -> flame = 0.5 rad.
	let flame_a = app.world().get::<AnimationPoseState>(actor_a).unwrap().pose(&["sword"]).unwrap().transforms["flame"].local.rotation;
	let flame_b = app.world().get::<AnimationPoseState>(actor_b).unwrap().pose(&["sword"]).unwrap().transforms["flame"].local.rotation;
	assert!((flame_a - 0.25).abs() < 1e-12);
	assert!((flame_b - 0.5).abs() < 1e-12);

	let initial_tip_a = *app.world().get::<Transform>(tip_a).unwrap();
	let initial_tip_b = *app.world().get::<Transform>(tip_b).unwrap();
	let initial_state_a = app.world().get::<AnimationPoseState>(actor_a).unwrap().clone();

	// Freeze actor B's main time at 12000 and independently drive its flame clock.
	for (flame_tick, expected_angle_b) in [(0.0, 0.0), (6000.0, 0.25), (12000.0, 0.5), (18000.0, 0.25)] {
		app.world_mut().get_mut::<AnimationPlayer2d>(actor_b).unwrap().set_clock("flame", Some(flame_tick));
		app.update();

		let b_sword = app.world().get::<AnimationPoseState>(actor_b).unwrap().pose(&["sword"]).unwrap();
		assert!(
			(b_sword.transforms["flame"].local.rotation - expected_angle_b).abs() < 1e-12,
			"expected flame angle {expected_angle_b}, got {}",
			b_sword.transforms["flame"].local.rotation
		);
		// Sword tip stays completely stationary on both actors.
		assert_eq!(*app.world().get::<Transform>(tip_b).unwrap(), initial_tip_b);
		assert_eq!(*app.world().get::<Transform>(tip_a).unwrap(), initial_tip_a);
		// Actor A is completely unaffected.
		let state_a = app.world().get::<AnimationPoseState>(actor_a).unwrap();
		assert_eq!(state_a.poses, initial_state_a.poses);
	}
}

#[test]
fn marker_events_fire_once_across_11000_to_14000_and_never_repeat_at_12000() {
	let mut app = headless_app();
	let shared_handle = load_swing_asset(&mut app, false);

	let actor = app
		.world_mut()
		.spawn((
			AnimationPlayer2d::new(shared_handle, "swing").with_tick(11000.0).with_paused(true),
			AnimationPoseState::default(),
		))
		.id();

	// Initial update at 11000 emits no markers.
	app.update();
	assert!(drain_markers(&mut app).is_empty());

	// Advance from 11000 to 14000 in steps: sword_pass at 12000 must fire exactly once.
	let mut collected = Vec::new();
	for _ in 0..3 {
		app.world_mut().get_mut::<AnimationPlayer2d>(actor).unwrap().advance_ticks(1000.0);
		app.update();
		collected.extend(drain_markers(&mut app));
	}
	assert_eq!(
		collected,
		vec![AnimationMarkerEvent {
			entity: actor,
			clip: "swing".into(),
			name: "sword_pass".into(),
			tick: 12000,
		}]
	);

	// Seek directly to 12000 and repeatedly update 20 times: must not emit duplicate events.
	app.world_mut().get_mut::<AnimationPlayer2d>(actor).unwrap().seek_tick(12000.0);
	for _ in 0..20 {
		app.update();
		assert!(drain_markers(&mut app).is_empty(), "repeated updates at 12000 must not re-fire sword_pass");
	}
}

fn geometry_fixture() -> Asset {
	let fixed = json!([{"joint": 0, "weight": 1}]);
	let mixed = json!([{"joint": 0, "weight": 0.5}, {"joint": 1, "weight": 0.5}]);
	let mut weights = vec![fixed.clone(); 10];
	weights[1] = mixed.clone();
	let art = json!({
		"id": "ink",
		"points": [[0,0],[2,0],[3,1],[2,2],[1,3],[0,3],[0,2],[0.5,0.5],[0.5,1],[1,0.5]],
		"paths": [{
			"fillRule": "even_odd",
			"fill": [0, 40, 60, 255],
			"stroke": {"width": 0.25, "color": [1, 2, 3, 255]},
			"contours": [
				{
					"start": 0,
					"closed": true,
					"winding": "clockwise",
					"segments": [
						{"type": "line", "to": 1},
						{"type": "quadratic", "control": 2, "to": 3},
						{"type": "cubic", "control1": 4, "control2": 5, "to": 6}
					]
				},
				{
					"start": 7,
					"closed": true,
					"winding": "counterclockwise",
					"segments": [
						{"type": "line", "to": 8},
						{"type": "line", "to": 9}
					]
				}
			]
		}],
		"surfaceSockets": [
			{"id": "line", "path": 0, "contour": 0, "segment": 0, "t": 0.5},
			{"id": "quad", "path": 0, "contour": 0, "segment": 1, "t": 0.5},
			{"id": "cubic", "path": 0, "contour": 0, "segment": 2, "t": 0.5}
		],
		"morphs": [{"name": "move", "offsets": [{"point": 1, "delta": [2, 0]}]}],
		"skin": {
			"inverseBind": [[1,0,0,1,0,0], [1,0,0,1,-2,0]],
			"weights": weights
		},
		"mesh": {
			"vertices": [[0,0],[2,0],[2,2],[0,2],[0.5,0.5],[0.5,1],[1,0.5]],
			"triangles": [[[0,6,1],[0,4,6],[0,5,4],[0,3,5],[3,2,5],[1,6,2],[6,5,2]]],
			"weights": [fixed, mixed, fixed, fixed, fixed, fixed, fixed],
			"poseRanges": [{"joint": 1, "rotation": [0, 1.6]}],
			"scaleRange": [0.5, 2]
		}
	});
	let value = json!({
		"version": 1,
		"ticksPerSecond": 24,
		"root": "test",
		"definitions": [{
			"id": "test",
			"parameters": [{"name": "angle", "type": "scalar", "default": FRAC_PI_2}],
			"joints": [
				{"id": "arm", "rest": {"translation": [4, 1]}},
				{"id": "hand", "parent": "arm", "rest": {"translation": [2, 0]}}
			],
			"sockets": [{"id": "tip", "joint": "hand", "local": {"translation": [1, 0]}}],
			"slots": [{
				"id": "slot",
				"joint": "hand",
				"defaultAttachment": "ink",
				"attachments": [
					art,
					{
						"id": "swap",
						"points": [[0,0],[2,0],[2,1],[0,1]],
						"paths": [{
							"fill": [200, 80, 40, 255],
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
					}
				]
			}],
			"clips": [{
				"name": "draw",
				"duration": 10,
				"samplers": [{"input": "time", "interpolation": "linear", "keys": [0, 10], "values": [0, 1]}],
				"channels": [
					{"sampler": 0, "target": "slot", "property": "move"},
					{"parameter": "angle", "target": "hand", "property": "rotation"}
				],
				"exposures": [
					{"slot": "slot", "start": 4, "end": 5, "attachment": "swap"},
					{"slot": "slot", "start": 5, "end": 6, "attachment": null}
				]
			}]
		}]
	});
	animation_asset::Json::decode(&serde_json::to_vec(&value).unwrap()).unwrap()
}

/// Two-bone skinned sleeve fixture whose pose range covers [-2.1, 2.1] rad:
/// - At 90° (1.57 rad), all cached mesh triangles preserve orientation -> `ReusedCache`.
/// - At 120° (2.094 rad, still inside pose range!), the inner crease triangle flips -> `Retessellated(FlippedOrDegenerate)`.
fn bent_sleeve_flip_fixture() -> Asset {
	let w_arm = json!([{"joint": 0, "weight": 1.0}]);
	let w_mid = json!([{"joint": 0, "weight": 0.5}, {"joint": 1, "weight": 0.5}]);
	let w_hand = json!([{"joint": 1, "weight": 1.0}]);

	// Rest strip along X in [-1.1, 1.1] x [-1.0, 1.0], with joint 0 ("arm") and joint 1 ("hand") pivoted at (0, 0).
	// Triangle [1, 3, 4] preserves rest orientation at 90° and flips orientation at 120°.
	let art = json!({
		"id": "sleeve_bend",
		"points": [[-1.1, -1.0], [0.0, -1.0], [1.1, -1.0], [1.1, 1.0], [0.0, 1.0], [-1.1, 1.0]],
		"paths": [{
			"fillRule": "non_zero",
			"fill": [10, 120, 180, 255],
			"stroke": {"width": 0.1, "color": [255, 255, 255, 255]},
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
		"skin": {
			"inverseBind": [[1,0,0,1,0,0], [1,0,0,1,0,0]],
			"weights": [w_arm, w_mid, w_hand, w_hand, w_mid, w_arm]
		},
		"mesh": {
			"vertices": [[-1.1, -1.0], [0.0, -1.0], [1.1, -1.0], [1.1, 1.0], [0.0, 1.0], [-1.1, 1.0]],
			"triangles": [[[0, 1, 5], [1, 4, 5], [1, 2, 3], [1, 3, 4]]],
			"weights": [w_arm, w_mid, w_hand, w_hand, w_mid, w_arm],
			"poseRanges": [{"joint": 1, "rotation": [-2.2, 2.2]}],
			"scaleRange": [0.5, 2.0]
		}
	});
	let value = json!({
		"version": 1,
		"ticksPerSecond": 24,
		"root": "rig",
		"definitions": [{
			"id": "rig",
			"parameters": [{"name": "bend", "type": "scalar", "default": FRAC_PI_2}],
			"joints": [
				{"id": "arm"},
				{"id": "hand", "parent": "arm"}
			],
			"slots": [{
				"id": "sleeveSlot",
				"joint": "arm",
				"defaultAttachment": "sleeve_bend",
				"attachments": [art]
			}],
			"clips": [{
				"name": "bend_clip",
				"duration": 10,
				"channels": [
					{"parameter": "bend", "target": "hand", "property": "rotation"}
				]
			}]
		}]
	});
	animation_asset::Json::decode(&serde_json::to_vec(&value).unwrap()).unwrap()
}

#[test]
fn spawned_surface_matches_its_binding_on_the_first_update() {
	let mut app = headless_app();
	let bytes = Binary::encode_with_precision(&geometry_fixture(), Precision::F64).unwrap();
	let handle = app.world_mut().resource_mut::<Assets<CompiledAnimation>>().add(CompiledAnimation::from_binary_bytes(&bytes).unwrap());
	// Start on a cached mesh, a replacement attachment and an empty exposure.
	let actors = [0., 4., 5.].map(|tick| {
		let player = AnimationPlayer2d::new(handle.clone(), "draw").with_tick(tick).with_paused(true);
		app.world_mut().spawn((player, AnimationMeshSlots::default())).id()
	});

	app.update();

	for (actor, expected) in actors.into_iter().zip([Some("ink"), Some("swap"), None]) {
		let binding = app.world().get::<AnimationMeshSlots>(actor).unwrap().get(&[], "slot").unwrap();
		let surface = app.world().get::<AnimationSlotSurface>(binding.entity.unwrap()).unwrap();
		assert_eq!(surface.attachment.as_deref(), expected);
		assert_eq!(surface.visible, expected.is_some());
		assert_eq!(surface.visible, binding.visible);
		assert_eq!(surface.mesh_mode, binding.mesh_mode);
		assert_eq!(surface.fill_color, binding.fill_color);
		assert_eq!(surface.stroke_color, binding.stroke_color);
	}
}

#[test]
fn path_attachment_reuses_cache_at_90_deg_and_retessellates_on_120_deg_pose_morph_scale_and_swap() {
	let mut app = headless_app();
	let g2da = Binary::encode_with_precision(&geometry_fixture(), Precision::F64).unwrap();
	let compiled = CompiledAnimation::from_binary_bytes(&g2da).unwrap();
	let handle = app.world_mut().resource_mut::<Assets<CompiledAnimation>>().add(compiled);

	let entity = app
		.world_mut()
		.spawn((
			AnimationPlayer2d::new(handle, "draw").with_tick(0.0).with_paused(true),
			AnimationPoseState::default(),
			AnimationMeshSlots::default(),
		))
		.id();
	let surface_tracker = app
		.world_mut()
		.spawn((AnimationSocketTracker::surface(entity, Vec::<String>::new(), "slot", "line"), Transform::default()))
		.id();

	// 1) 90° (default FRAC_PI_2), tick 0, scale 1.0 -> ReusedCache
	app.update();
	{
		let slots = app.world().get::<AnimationMeshSlots>(entity).unwrap();
		let binding = slots.get(&[], "slot").expect("slot binding created");
		assert_eq!(binding.attachment.as_deref(), Some("ink"));
		assert_eq!(binding.mesh_mode, SlotMeshMode::ReusedCache);
		assert_eq!(binding.fill_color, Some(Color::srgba_u8(0, 40, 60, 255)));
		assert_eq!(binding.stroke_color, Some(Color::srgba_u8(1, 2, 3, 255)));
		assert!(binding.visible);
		let mesh = app.world().resource::<Assets<Mesh>>().get(&binding.mesh).unwrap();
		let (verts, tris) = assert_valid_bevy_mesh(mesh);
		assert!(verts >= 7 && tris >= 7);
	}

	// 2) 120° (> 1.6 pose range) -> Retessellated(Pose) with valid Bevy Mesh
	app.world_mut()
		.get_mut::<AnimationPlayer2d>(entity)
		.unwrap()
		.set_parameter("angle", Value::Scalar(120_f64.to_radians()));
	app.update();
	{
		let slots = app.world().get::<AnimationMeshSlots>(entity).unwrap();
		let binding = slots.get(&[], "slot").unwrap();
		assert_eq!(binding.mesh_mode, SlotMeshMode::Retessellated(Some(RetessellationReason::Pose)));
		let mesh = app.world().resource::<Assets<Mesh>>().get(&binding.mesh).unwrap();
		let (verts, tris) = assert_valid_bevy_mesh(mesh);
		assert!(verts > 0 && tris > 0);
	}

	// 3) Return to 90° and activate morph at tick = 10 -> Retessellated(Morph) + surface socket synced
	{
		let mut player = app.world_mut().get_mut::<AnimationPlayer2d>(entity).unwrap();
		player.set_parameter("angle", Value::Scalar(FRAC_PI_2));
		player.seek_tick(10.0);
	}
	app.update();
	{
		let slots = app.world().get::<AnimationMeshSlots>(entity).unwrap();
		let binding = slots.get(&[], "slot").unwrap();
		assert_eq!(binding.mesh_mode, SlotMeshMode::Retessellated(Some(RetessellationReason::Morph)));
		let mesh = app.world().resource::<Assets<Mesh>>().get(&binding.mesh).unwrap();
		assert_valid_bevy_mesh(mesh);
		let surface_tf = app.world().get::<Transform>(surface_tracker).unwrap();
		assert!((surface_tf.translation.x - 5.5).abs() < 1e-4);
		assert!((surface_tf.translation.y - 1.5).abs() < 1e-4);
	}

	// 4) Scale out of range at tick = 0, display_scale = 3.0 -> Retessellated(Scale)
	{
		let mut player = app.world_mut().get_mut::<AnimationPlayer2d>(entity).unwrap();
		player.seek_tick(0.0);
		player.set_display_scale(3.0);
	}
	app.update();
	{
		let binding = app.world().get::<AnimationMeshSlots>(entity).unwrap().get(&[], "slot").unwrap();
		assert_eq!(binding.mesh_mode, SlotMeshMode::Retessellated(Some(RetessellationReason::Scale)));
		let mesh = app.world().resource::<Assets<Mesh>>().get(&binding.mesh).unwrap();
		assert_valid_bevy_mesh(mesh);
	}

	// 5) Swap attachment at tick = 4 ("swap") updates fill color & mesh, and tick = 5 (null) hides slot
	{
		let mut player = app.world_mut().get_mut::<AnimationPlayer2d>(entity).unwrap();
		player.set_display_scale(1.0);
		player.seek_tick(4.0);
	}
	app.update();
	{
		let binding = app.world().get::<AnimationMeshSlots>(entity).unwrap().get(&[], "slot").unwrap();
		assert_eq!(binding.attachment.as_deref(), Some("swap"));
		assert_eq!(binding.mesh_mode, SlotMeshMode::Retessellated(None));
		assert_eq!(binding.fill_color, Some(Color::srgba_u8(200, 80, 40, 255)));
		assert!(binding.visible);
		let mesh = app.world().resource::<Assets<Mesh>>().get(&binding.mesh).unwrap();
		assert_valid_bevy_mesh(mesh);
	}

	app.world_mut().get_mut::<AnimationPlayer2d>(entity).unwrap().seek_tick(5.0);
	app.update();
	{
		let binding = app.world().get::<AnimationMeshSlots>(entity).unwrap().get(&[], "slot").unwrap();
		assert_eq!(binding.attachment, None);
		assert_eq!(binding.mesh_mode, SlotMeshMode::Empty);
		assert!(!binding.visible);
		assert_eq!(binding.triangle_count, 0);
	}
}

#[test]
fn sleeve_bend_reuses_cache_at_90_deg_and_recovers_from_120_deg_triangle_flip() {
	let mut app = headless_app();
	let compiled = CompiledAnimation::from_player(animation_player::Player::compile(bent_sleeve_flip_fixture()).unwrap());
	let handle = app.world_mut().resource_mut::<Assets<CompiledAnimation>>().add(compiled);

	let entity = app
		.world_mut()
		.spawn((
			AnimationPlayer2d::new(handle, "bend_clip")
				.with_tick(0.0)
				.with_paused(true)
				.with_parameter("bend", Value::Scalar(FRAC_PI_2)),
			AnimationPoseState::default(),
			AnimationMeshSlots::default(),
		))
		.id();

	// 90°: cached mesh stays valid and is reused directly.
	app.update();
	{
		let binding = app.world().get::<AnimationMeshSlots>(entity).unwrap().get(&[], "sleeveSlot").unwrap();
		assert_eq!(binding.mesh_mode, SlotMeshMode::ReusedCache);
		let mesh = app.world().resource::<Assets<Mesh>>().get(&binding.mesh).unwrap();
		assert_valid_bevy_mesh(mesh);
	}

	// 120°: still inside pose_ranges [-2.2, 2.2], but inner triangles flip orientation -> FlippedOrDegenerate fallback.
	app.world_mut()
		.get_mut::<AnimationPlayer2d>(entity)
		.unwrap()
		.set_parameter("bend", Value::Scalar(120_f64.to_radians()));
	app.update();
	{
		let binding = app.world().get::<AnimationMeshSlots>(entity).unwrap().get(&[], "sleeveSlot").unwrap();
		assert_eq!(binding.mesh_mode, SlotMeshMode::Retessellated(Some(RetessellationReason::FlippedOrDegenerate)));
		let mesh = app.world().resource::<Assets<Mesh>>().get(&binding.mesh).unwrap();
		let (verts, tris) = assert_valid_bevy_mesh(mesh);
		assert!(verts > 0 && tris > 0);
	}
}

#[test]
fn slot_draw_order_assigns_monotonic_z_offsets_to_spawned_surfaces() {
	let mut app = headless_app();
	app.world_mut().resource_mut::<AnimationBevyConfig>().slot_z_step = 0.05;
	let shared_handle = load_swing_asset(&mut app, false);

	let entity = app
		.world_mut()
		.spawn((
			AnimationPlayer2d::new(shared_handle, "swing").with_tick(12000.0).with_paused(true),
			AnimationPoseState::default(),
			AnimationMeshSlots::default(),
		))
		.id();

	app.update();

	let state = app.world().get::<AnimationPoseState>(entity).unwrap();
	let ids: Vec<(&[String], &str, usize)> = state.slots.iter().map(|s| (s.pose_path.as_slice(), s.slot_id.as_str(), s.draw_order)).collect();
	assert_eq!(
		ids,
		vec![
			(&[][..], "armArt", 0),
			(&["sword".to_owned()][..], "bladeArt", 1),
			(&["sword".to_owned()][..], "flameArt", 2),
		]
	);

	let mut surfaces: Vec<(usize, f32)> = app
		.world_mut()
		.query::<(&AnimationSlotSurface, &Transform)>()
		.iter(app.world())
		.filter(|(s, _)| s.source == entity)
		.map(|(s, tf)| (s.draw_order, tf.translation.z))
		.collect();
	surfaces.sort_by_key(|(order, _)| *order);
	assert_eq!(surfaces.len(), 3);
	assert!((surfaces[0].1 - 0.0).abs() < 1e-6);
	assert!((surfaces[1].1 - 0.05).abs() < 1e-6);
	assert!((surfaces[2].1 - 0.10).abs() < 1e-6);
}

/// Build a G2DA v1 binary asset with nested sword hierarchy, 2-bone IK, day/night skins,
/// upper/lower body motion layers, surface sockets, and skinned mesh cache.
fn multi_instance_g2da_bytes() -> Vec<u8> {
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

	let decoded = animation_asset::Json::decode(&serde_json::to_vec(&doc).unwrap()).unwrap();
	Binary::encode_with_precision(&decoded, Precision::F64).unwrap()
}

#[test]
fn multi_instance_2_32_100_entities_share_g2da_with_independent_rhythm_skins_layers_and_sockets() {
	let g2da = multi_instance_g2da_bytes();
	let ticks = [11000.0, 12000.0, 13000.0, 14000.0, 20000.0];

	for count in [2usize, 32, 100] {
		let mut app = headless_app();
		let compiled = CompiledAnimation::from_binary_bytes(&g2da).unwrap();
		let ref_player = compiled.player_arc();
		let shared = app.world_mut().resource_mut::<Assets<CompiledAnimation>>().add(compiled);

		let mut entities = Vec::with_capacity(count);
		let mut tip_trackers = Vec::with_capacity(count);
		let mut cuff_trackers = Vec::with_capacity(count);

		for i in 0..count {
			let base_tick = ticks[i % ticks.len()];
			let wind = 0.2 + (i % 5) as f64 * 0.4;
			let aim_x = 6.0 + (i % 5) as f64;
			let aim_y = 4.0 + (i % 4) as f64;
			let flame_tick = (i as f64 * 350.0) % 24000.0;
			let skin = if i % 2 == 0 { "day" } else { "night" };
			let lower_tick = (i as f64 * 500.0) % 24000.0;
			let upper_tick = (i as f64 * 700.0) % 24000.0;

			let mut player = AnimationPlayer2d::new(shared.clone(), "swing")
				.with_tick(base_tick)
				.with_paused(true)
				.with_speed(0.5 + (i % 4) as f64 * 0.25)
				.with_parameter("wind", Value::Scalar(wind))
				.with_parameter("aimX", Value::Scalar(aim_x))
				.with_parameter("aimY", Value::Scalar(aim_y))
				.with_clock("flame", flame_tick);
			let rig = player.rig_mut(&[]);
			rig.skin = Some(skin.into());
			let lower = rig.layers.entry("lower".into()).or_default();
			lower.tick = Some(lower_tick);
			lower.looping = true;
			lower.weight = Some(1.0);
			let upper = rig.layers.entry("upper".into()).or_default();
			upper.tick = Some(upper_tick);
			upper.looping = true;
			upper.weight = Some(0.8);
			upper.parameters.insert("wind".into(), Value::Scalar(1.0 + (i % 3) as f64 * 0.5));

			let origin = Transform::from_xyz((i % 10) as f32 * 40.0, (i / 10) as f32 * 40.0, 0.0);
			let entity = app
				.world_mut()
				.spawn((player, AnimationPoseState::default(), AnimationMeshSlots::default(), origin))
				.id();
			let tip = app
				.world_mut()
				.spawn((AnimationSocketTracker::transform(entity, ["sword"], "tip"), Transform::default()))
				.id();
			let cuff = app
				.world_mut()
				.spawn((AnimationSocketTracker::surface(entity, Vec::<String>::new(), "armArt", "cuff"), Transform::default()))
				.id();
			entities.push((entity, origin, base_tick, wind, aim_x, aim_y, flame_tick, skin, lower_tick, upper_tick));
			tip_trackers.push(tip);
			cuff_trackers.push(cuff);
		}

		// All entities share the exact same Arc<Player>.
		{
			let assets = app.world().resource::<Assets<CompiledAnimation>>();
			for &(entity, ..) in &entities {
				let handle = &app.world().get::<AnimationPlayer2d>(entity).unwrap().asset;
				assert!(Arc::ptr_eq(&assets.get(handle).unwrap().player_arc(), &ref_player));
			}
		}

		app.update();

		let mut scratch = ref_player.scratch();
		let mut max_tip_err = 0.0_f64;
		let mut max_cuff_err = 0.0_f64;

		for (i, &(entity, origin, base_tick, wind, aim_x, aim_y, flame_tick, skin, lower_tick, upper_tick)) in entities.iter().enumerate() {
			let state = app.world().get::<AnimationPoseState>(entity).unwrap();
			assert!(state.last_error.is_none(), "entity {i} error: {:?}", state.last_error);

			let expected_art = if skin == "day" { "sleeve" } else { "smear" };
			assert_eq!(state.slot(&[], "armArt").unwrap().attachment.as_deref(), Some(expected_art));

			// Validate Bevy Mesh for armArt slot.
			let slots = app.world().get::<AnimationMeshSlots>(entity).unwrap();
			let binding = slots.get(&[], "armArt").unwrap();
			assert!(binding.visible);
			let mesh = app.world().resource::<Assets<Mesh>>().get(&binding.mesh).unwrap();
			assert_valid_bevy_mesh(mesh);

			// Cross-check exact numerical match with direct animation-player sampling.
			let mut ref_inst = ref_player.instance();
			ref_inst.set_parameter("wind", Value::Scalar(wind)).unwrap();
			ref_inst.set_parameter("aimX", Value::Scalar(aim_x)).unwrap();
			ref_inst.set_parameter("aimY", Value::Scalar(aim_y)).unwrap();
			ref_inst.set_time("flame", Some(flame_tick)).unwrap();
			let mut rig = animation_bevy::RigInputs::default();
			rig.skin = Some(skin.into());
			let lower = rig.layers.entry("lower".into()).or_default();
			lower.tick = Some(lower_tick);
			lower.looping = true;
			lower.weight = Some(1.0);
			let upper = rig.layers.entry("upper".into()).or_default();
			upper.tick = Some(upper_tick);
			upper.looping = true;
			upper.weight = Some(0.8);
			upper.parameters.insert("wind".into(), Value::Scalar(1.0 + (i % 3) as f64 * 0.5));
			ref_inst.set_rig(&[], &rig).unwrap();

			let ref_frame = ref_inst.sample_into("swing", base_tick, &mut scratch).unwrap();
			let ref_tip = ref_frame.pose(&["sword"]).unwrap().transform("tip").unwrap().world.translation;
			let tip_tf = app.world().get::<Transform>(tip_trackers[i]).unwrap();
			let expected_tip = animation_player::DVec2::new(origin.translation.x as f64 + ref_tip.x, origin.translation.y as f64 + ref_tip.y);
			let actual_tip = animation_player::DVec2::new(tip_tf.translation.x as f64, tip_tf.translation.y as f64);
			let tip_err = expected_tip.distance(actual_tip);
			max_tip_err = max_tip_err.max(tip_err);
			assert!(tip_err < 1e-3, "count={count} entity={i} tip error {tip_err}");

			if skin == "day" {
				let ref_cuff = ref_frame.root().slot("armArt").unwrap().surface_sockets[0].position;
				let cuff_tf = app.world().get::<Transform>(cuff_trackers[i]).unwrap();
				let expected_cuff = animation_player::DVec2::new(origin.translation.x as f64 + ref_cuff.x, origin.translation.y as f64 + ref_cuff.y);
				let actual_cuff = animation_player::DVec2::new(cuff_tf.translation.x as f64, cuff_tf.translation.y as f64);
				let cuff_err = expected_cuff.distance(actual_cuff);
				max_cuff_err = max_cuff_err.max(cuff_err);
				assert!(cuff_err < 1e-3, "count={count} entity={i} cuff error {cuff_err}");
			}
		}

		// Mutate entity 0's skin & tick and verify entity 1..count remain completely isolated.
		let snapshot_last = app.world().get::<AnimationPoseState>(entities[count - 1].0).unwrap().poses.clone();
		{
			let mut p0 = app.world_mut().get_mut::<AnimationPlayer2d>(entities[0].0).unwrap();
			p0.seek_tick(14000.0);
			p0.rig_mut(&[]).skin = Some("night".into());
		}
		app.update();
		assert_eq!(
			app.world().get::<AnimationPoseState>(entities[0].0).unwrap().slot(&[], "armArt").unwrap().attachment.as_deref(),
			Some("smear")
		);
		assert_eq!(app.world().get::<AnimationPoseState>(entities[count - 1].0).unwrap().poses, snapshot_last);
		assert!(max_tip_err < 0.5 && max_cuff_err < 0.5);
	}
}

#[test]
fn socket_follower_tracks_transform_and_surface_sockets_with_offset_and_toggle() {
	let mut app = headless_app();
	let compiled = CompiledAnimation::from_binary_bytes(&multi_instance_g2da_bytes()).unwrap();
	let ref_player = compiled.player_arc();
	let shared = app.world_mut().resource_mut::<Assets<CompiledAnimation>>().add(compiled);

	let hero_origin = Transform::from_xyz(30.0, -12.0, 1.0);
	let mut player = AnimationPlayer2d::new(shared, "swing").with_tick(11000.0).with_paused(true);
	player.rig_mut(&[]).skin = Some("day".into());
	let hero = app
		.world_mut()
		.spawn((player, AnimationPoseState::default(), AnimationMeshSlots::default(), hero_origin))
		.id();

	let tip_offset = Vec3::new(1.5, -0.5, 2.0);
	let tip_auto = app
		.world_mut()
		.spawn((AnimationSocketFollower::new(hero, "tip").with_offset(tip_offset), Transform::default()))
		.id();
	let tip_explicit = app
		.world_mut()
		.spawn((
			AnimationSocketFollower::new(hero, "tip").with_instance_path(["sword"]).with_offset(tip_offset),
			Transform::default(),
		))
		.id();
	let cuff_auto = app
		.world_mut()
		.spawn((AnimationSocketFollower::new(hero, "cuff").with_z_offset(0.75), Transform::default()))
		.id();
	let cuff_explicit = app
		.world_mut()
		.spawn((
			AnimationSocketFollower::new(hero, "cuff").with_instance_path(Vec::<String>::new()).with_slot("armArt").with_z_offset(0.75),
			Transform::default(),
		))
		.id();

	app.update();

	let mut ref_inst = ref_player.instance();
	let mut rig = animation_bevy::RigInputs::default();
	rig.skin = Some("day".into());
	ref_inst.set_rig(&[], &rig).unwrap();
	let ref_frame = ref_inst.sample("swing", 11000.0).unwrap();
	let ref_tip_tf = animation_bevy::affine_to_bevy_transform(ref_frame.pose(&["sword"]).unwrap().transform("tip").unwrap().world, 0.0, false);
	let expected_tip = hero_origin * (ref_tip_tf * Transform::from_translation(tip_offset));
	let ref_cuff = ref_frame.root().slot("armArt").unwrap().surface_sockets[0].position;
	let expected_cuff = hero_origin * Transform::from_xyz(ref_cuff.x as f32, ref_cuff.y as f32, 0.75);

	for follower_entity in [tip_auto, tip_explicit] {
		let actual = *app.world().get::<Transform>(follower_entity).unwrap();
		assert!(actual.translation.distance(expected_tip.translation) < 1e-3, "tip mismatch: {actual:?} vs {expected_tip:?}");
	}
	for follower_entity in [cuff_auto, cuff_explicit] {
		let actual = *app.world().get::<Transform>(follower_entity).unwrap();
		assert!(actual.translation.distance(expected_cuff.translation) < 1e-3, "cuff mismatch: {actual:?} vs {expected_cuff:?}");
	}

	// Disable following on tip_auto, advance hero tick and move hero: tip_auto must stay frozen while tip_explicit follows.
	let frozen_tf = *app.world().get::<Transform>(tip_auto).unwrap();
	app.world_mut().get_mut::<AnimationSocketFollower>(tip_auto).unwrap().set_enabled(false);
	app.world_mut().get_mut::<AnimationPlayer2d>(hero).unwrap().seek_tick(20000.0);
	app.world_mut().get_mut::<Transform>(hero).unwrap().translation = Vec3::new(100.0, 25.0, 1.0);
	app.update();

	assert_eq!(*app.world().get::<Transform>(tip_auto).unwrap(), frozen_tf);
	let updated_explicit = *app.world().get::<Transform>(tip_explicit).unwrap();
	assert!(updated_explicit.translation.distance(frozen_tf.translation) > 10.0);

	// Re-enable tip_auto: next update must snap it back to tip_explicit.
	app.world_mut().get_mut::<AnimationSocketFollower>(tip_auto).unwrap().set_enabled(true);
	app.update();
	assert!(app.world().get::<Transform>(tip_auto).unwrap().translation.distance(updated_explicit.translation) < 1e-4);
}

#[test]
fn looping_markers_fire_across_loop_boundaries_and_nonzero_steps_without_drop_or_duplicate() {
	let mut doc: serde_json::Value = serde_json::from_slice(SWING_JSON).unwrap();
	doc["definitions"][0]["clips"][0]["markers"] = json!([
		{"time": 0, "name": "loop_start"},
		{"time": 12000, "name": "mid_hit"},
		{"time": 24000, "name": "loop_end"}
	]);

	let mut app = headless_app();
	let compiled = CompiledAnimation::from_json_bytes(&serde_json::to_vec(&doc).unwrap()).unwrap();
	let shared = app.world_mut().resource_mut::<Assets<CompiledAnimation>>().add(compiled);

	let actor = app
		.world_mut()
		.spawn((
			AnimationPlayer2d::new(shared, "swing").with_tick(11000.0).with_looping(true).with_paused(true),
			AnimationPoseState::default(),
		))
		.id();

	app.update();
	assert!(drain_markers(&mut app).is_empty());

	// 1) Cross mid_hit with a non-zero step (11000 -> 13000).
	app.world_mut().get_mut::<AnimationPlayer2d>(actor).unwrap().advance_ticks(2000.0);
	app.update();
	assert_eq!(
		drain_markers(&mut app),
		vec![AnimationMarkerEvent {
			entity: actor,
			clip: "swing".into(),
			name: "mid_hit".into(),
			tick: 12000,
		}]
	);

	// 2) Jump near end (23000) without emitting, then step across the 24000 loop boundary (23000 -> 25000).
	{
		let mut p = app.world_mut().get_mut::<AnimationPlayer2d>(actor).unwrap();
		p.seek_tick(23000.0);
		p.advance_ticks(2000.0);
	}
	app.update();
	assert_eq!(
		drain_markers(&mut app),
		vec![
			AnimationMarkerEvent {
				entity: actor,
				clip: "swing".into(),
				name: "loop_end".into(),
				tick: 24000,
			},
			AnimationMarkerEvent {
				entity: actor,
				clip: "swing".into(),
				name: "loop_start".into(),
				tick: 24000,
			},
		]
	);

	// 3) Next step (25000 -> 26000) must not re-fire loop_end or loop_start.
	app.world_mut().get_mut::<AnimationPlayer2d>(actor).unwrap().advance_ticks(1000.0);
	app.update();
	assert!(drain_markers(&mut app).is_empty());

	// 4) Landing directly on the loop seam (47000 -> 48000), then stepping past (48000 -> 49000).
	{
		let mut p = app.world_mut().get_mut::<AnimationPlayer2d>(actor).unwrap();
		p.seek_tick(47000.0);
		p.advance_ticks(1000.0);
	}
	app.update();
	assert_eq!(
		drain_markers(&mut app),
		vec![
			AnimationMarkerEvent {
				entity: actor,
				clip: "swing".into(),
				name: "loop_end".into(),
				tick: 48000,
			},
			AnimationMarkerEvent {
				entity: actor,
				clip: "swing".into(),
				name: "loop_start".into(),
				tick: 48000,
			},
		]
	);
	app.world_mut().get_mut::<AnimationPlayer2d>(actor).unwrap().advance_ticks(1000.0);
	app.update();
	assert!(drain_markers(&mut app).is_empty());

	// 5) Large multi-loop step (49000 -> 97000, crossing 2 full loops) emits every marker in order.
	app.world_mut().get_mut::<AnimationPlayer2d>(actor).unwrap().advance_ticks(48000.0);
	app.update();
	let names_and_ticks: Vec<(String, u64)> = drain_markers(&mut app).into_iter().map(|e| (e.name, e.tick)).collect();
	assert_eq!(
		names_and_ticks,
		vec![
			("mid_hit".into(), 60000),
			("loop_end".into(), 72000),
			("loop_start".into(), 72000),
			("mid_hit".into(), 84000),
			("loop_end".into(), 96000),
			("loop_start".into(), 96000),
		]
	);
}

#[test]
fn layered_tracks_blend_upper_and_lower_body_and_transition_weights_smoothly() {
	let value = json!({
		"version": 1,
		"ticksPerSecond": 24000,
		"root": "hero",
		"definitions": [{
			"id": "hero",
			"joints": [
				{"id": "leg"},
				{"id": "arm"}
			],
			"clips": [
				{
					"name": "run",
					"duration": 24000,
					"samplers": [
						{"input": "time", "keys": [0, 24000], "values": [1.0, 1.0], "interpolation": "linear"},
						{"input": "time", "keys": [0, 24000], "values": [0.2, 0.2], "interpolation": "linear"}
					],
					"channels": [
						{"target": "leg", "property": "rotation", "sampler": 0},
						{"target": "arm", "property": "rotation", "sampler": 1}
					]
				},
				{
					"name": "swing",
					"duration": 24000,
					"samplers": [
						{"input": "time", "keys": [0, 24000], "values": [1.2, 1.2], "interpolation": "linear"}
					],
					"channels": [
						{"target": "arm", "property": "rotation", "sampler": 0}
					],
					"markers": [
						{"time": 12000, "name": "slash"}
					]
				}
			]
		}]
	});
	let mut app = headless_app();
	let compiled = CompiledAnimation::from_json_bytes(&serde_json::to_vec(&value).unwrap()).unwrap();
	let shared = app.world_mut().resource_mut::<Assets<CompiledAnimation>>().add(compiled);

	let upper = AnimationTrack::new("upper", "swing")
		.with_mask(["arm"])
		.with_weight(0.0)
		.with_looping(true)
		.with_tick(11000.0);
	let player = AnimationPlayer2d::new(shared, "run").with_looping(true).with_track(upper);
	let actor = app.world_mut().spawn((player, AnimationPoseState::default())).id();

	// Initial update: weight = 0.0 -> pure run pose (leg = 1.0, arm = 0.2).
	app.update();
	let pose = app.world().get::<AnimationPoseState>(actor).unwrap().root().unwrap();
	assert!((pose.transforms["leg"].local.rotation - 1.0).abs() < 1e-12);
	assert!((pose.transforms["arm"].local.rotation - 0.2).abs() < 1e-12);

	// Muted track crossing 12000 must not emit markers.
	app.world_mut().get_mut::<AnimationPlayer2d>(actor).unwrap().track_mut("upper").unwrap().advance_ticks(2000.0);
	app.update();
	assert!(drain_markers(&mut app).is_empty());

	// Reset upper track to 11000 and fade weight 0.0 -> 1.0 over 0.4s.
	{
		let mut p = app.world_mut().get_mut::<AnimationPlayer2d>(actor).unwrap();
		p.track_mut("upper").unwrap().seek_tick(11000.0);
		assert!(p.fade_track("upper", 1.0, 0.4));
	}

	// Step 0.2s via Bevy ManualDuration (dt = 0.2s -> ticks += 4800, upper weight -> 0.5, upper crosses 12000!).
	app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs_f64(0.2)));
	app.update();
	{
		let p = app.world().get::<AnimationPlayer2d>(actor).unwrap();
		assert!((p.track("upper").unwrap().weight - 0.5).abs() < 1e-6);
		let pose = app.world().get::<AnimationPoseState>(actor).unwrap().root().unwrap();
		assert!((pose.transforms["leg"].local.rotation - 1.0).abs() < 1e-12, "lower body must remain pure run");
		assert!((pose.transforms["arm"].local.rotation - 0.7).abs() < 1e-6, "upper body must be 50% blended");
		assert_eq!(
			drain_markers(&mut app),
			vec![AnimationMarkerEvent {
				entity: actor,
				clip: "swing".into(),
				name: "slash".into(),
				tick: 12000,
			}]
		);
	}

	// Step another 0.2s -> upper weight reaches 1.0 (leg = 1.0, arm = 1.2).
	app.update();
	{
		let p = app.world().get::<AnimationPlayer2d>(actor).unwrap();
		assert!((p.track("upper").unwrap().weight - 1.0).abs() < 1e-6);
		let pose = app.world().get::<AnimationPoseState>(actor).unwrap().root().unwrap();
		assert!((pose.transforms["leg"].local.rotation - 1.0).abs() < 1e-12);
		assert!((pose.transforms["arm"].local.rotation - 1.2).abs() < 1e-6);
	}

	// Fade back out over 0.2s -> returns smoothly to pure run (arm = 0.2).
	assert!(app.world_mut().get_mut::<AnimationPlayer2d>(actor).unwrap().fade_track("upper", 0.0, 0.2));
	app.update();
	let pose = app.world().get::<AnimationPoseState>(actor).unwrap().root().unwrap();
	assert!((pose.transforms["leg"].local.rotation - 1.0).abs() < 1e-12);
	assert!((pose.transforms["arm"].local.rotation - 0.2).abs() < 1e-6);
}

#[test]
fn reused_buffers_match_unreused_evaluation_across_frames_and_skin_swaps() {
	let g2da = multi_instance_g2da_bytes();
	let mut app_base = headless_app();
	let mut app_opt = headless_app();
	app_base.world_mut().resource_mut::<AnimationBevyConfig>().reuse_buffers = false;
	app_opt.world_mut().resource_mut::<AnimationBevyConfig>().reuse_buffers = true;

	let h_base = app_base
		.world_mut()
		.resource_mut::<Assets<CompiledAnimation>>()
		.add(CompiledAnimation::from_binary_bytes(&g2da).unwrap());
	let h_opt = app_opt
		.world_mut()
		.resource_mut::<Assets<CompiledAnimation>>()
		.add(CompiledAnimation::from_binary_bytes(&g2da).unwrap());

	let e_base = app_base
		.world_mut()
		.spawn((
			AnimationPlayer2d::new(h_base, "swing").with_tick(11000.0).with_paused(true),
			AnimationPoseState::default(),
			AnimationMeshSlots::default(),
		))
		.id();
	let e_opt = app_opt
		.world_mut()
		.spawn((
			AnimationPlayer2d::new(h_opt, "swing").with_tick(11000.0).with_paused(true),
			AnimationPoseState::default(),
			AnimationMeshSlots::default(),
		))
		.id();

	for (tick, skin) in [(11000.0, "day"), (12000.0, "night"), (13000.0, "day"), (14000.0, "night"), (20000.0, "day")] {
		for (app, entity) in [(&mut app_base, e_base), (&mut app_opt, e_opt)] {
			let mut p = app.world_mut().get_mut::<AnimationPlayer2d>(entity).unwrap();
			p.seek_tick(tick);
			p.rig_mut(&[]).skin = Some(skin.into());
			app.update();
		}

		let s_base = app_base.world().get::<AnimationPoseState>(e_base).unwrap();
		let s_opt = app_opt.world().get::<AnimationPoseState>(e_opt).unwrap();
		assert_eq!(s_base.poses, s_opt.poses);
		assert_eq!(s_base.slots, s_opt.slots);
		assert_eq!(s_base.last_error, s_opt.last_error);

		let m_base = app_base.world().get::<AnimationMeshSlots>(e_base).unwrap();
		let m_opt = app_opt.world().get::<AnimationMeshSlots>(e_opt).unwrap();
		assert_eq!(m_base.slots.len(), m_opt.slots.len());
		for (key, b_base) in &m_base.slots {
			let b_opt = &m_opt.slots[key];
			assert_eq!(b_base.visible, b_opt.visible);
			assert_eq!(b_base.mesh_mode, b_opt.mesh_mode);
			assert_eq!(b_base.vertex_count, b_opt.vertex_count);
			assert_eq!(b_base.triangle_count, b_opt.triangle_count);
			let mesh_base = app_base.world().resource::<Assets<Mesh>>().get(&b_base.mesh).unwrap();
			let mesh_opt = app_opt.world().resource::<Assets<Mesh>>().get(&b_opt.mesh).unwrap();
			assert_eq!(mesh_base.attribute(Mesh::ATTRIBUTE_POSITION), mesh_opt.attribute(Mesh::ATTRIBUTE_POSITION));
			assert_eq!(mesh_base.indices(), mesh_opt.indices());
		}
	}
}
