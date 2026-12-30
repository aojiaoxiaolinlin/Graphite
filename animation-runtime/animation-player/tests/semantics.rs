use animation_asset::{AssetCodec, Json, Value};
use animation_player::{DVec2, Layer, Player};
use serde_json::json;
use std::f64::consts::{FRAC_PI_2, TAU};

fn player(definitions: serde_json::Value) -> Player {
	let data = json!({"version": 1, "ticksPerSecond": 1001, "root": "root", "definitions": definitions});
	let asset = Json::decode(&serde_json::to_vec(&data).unwrap()).unwrap();
	Player::compile(asset).unwrap()
}

#[test]
fn curves_use_parameter_space_hold_endpoints_and_preserve_multiple_turns() {
	let player = player(json!([{
		"id": "root", "joints": [{"id": "rotor"}],
		"parameters": [{"name": "speed", "type": "scalar", "default": -1}],
		"clips": [{
			"name": "turn", "duration": 100,
			"samplers": [
				{"input": "time", "keys": [10, 90], "values": [0, 4. * TAU], "interpolation": "linear"},
				{"input": "time", "keys": [0, 20, 60], "values": [1, 2, 3], "interpolation": "hold"},
				{"input": "speed", "keys": [-0.5, 0.5], "values": [0, 10], "interpolation": "cubic_bezier",
				 "handles": [[[0, 1./3.], [0, 2./3.]]]}
			],
			"channels": [
				{"sampler": 0, "target": "rotor", "property": "rotation"},
				{"sampler": 1, "target": "rotor", "property": "x"},
				{"sampler": 2, "target": "rotor", "property": "y"}
			]
		}]
	}]));
	let mut actor = player.instance();
	let frame = actor.sample("turn", 0.).unwrap();
	let rest = frame.root().transform("rotor").unwrap().local;
	assert_eq!(rest.rotation, 0.);
	assert_eq!(rest.translation, [1., 0.]);
	// x(t) = t^3, y(t) = t. A normalized input of 1/8 must give 1/2 output.
	actor.set_parameter("speed", Value::Scalar(-0.375)).unwrap();
	for (tick, x) in [(19.5, 1.), (20., 2.), (50., 2.), (60., 3.)] {
		let frame = actor.sample("turn", tick).unwrap();
		let rotor = frame.root().transform("rotor").unwrap().local;
		assert_eq!(rotor.translation[0], x);
		assert!((rotor.translation[1] - 5.).abs() < 1e-10);
		assert!((rotor.rotation - (tick - 10.) * TAU / 20.).abs() < 1e-12);
	}
	actor.set_parameter("speed", Value::Scalar(1.)).unwrap();
	let end = actor.sample("turn", 100.).unwrap().root().transform("rotor").unwrap().local;
	assert_eq!(end.rotation, 4. * TAU);
	assert_eq!(end.translation, [3., 10.]);
}

#[test]
fn morphs_apply_in_local_space_per_drawing_and_explicit_null_hides() {
	let player = player(json!([{
		"id": "root", "joints": [{"id": "arm", "rest": {"translation": [3, 2], "rotation": FRAC_PI_2}}],
		"slots": [{
			"id": "art", "joint": "arm", "defaultAttachment": "a",
			"attachments": [
				{"id": "a", "points": [[1, 0]], "morphs": [{"name": "bend", "offsets": [{"point": 0, "delta": [10, 0]}]}]},
				{"id": "b", "points": [[0, 0], [0, 1]], "morphs": [{"name": "bend", "offsets": [{"point": 1, "delta": [0, 10]}]}]}
			]
		}],
		"clips": [{
			"name": "bend", "duration": 10,
			"samplers": [{"input": "time", "keys": [0, 10], "values": [0, 1], "interpolation": "linear"}],
			"channels": [{"sampler": 0, "target": "art", "property": "bend"}],
			"exposures": [
				{"slot": "art", "start": 5, "end": 6, "attachment": null},
				{"slot": "art", "start": 2, "end": 5, "attachment": "b"}
			]
		}]
	}]));
	let actor = player.instance();
	for tick in [1., 2., 4.5, 5., 6., 10.] {
		let frame = actor.sample("bend", tick).unwrap();
		let slot = &frame.root().slots()[0];
		if (2.0..5.).contains(&tick) {
			assert_eq!(slot.attachment, Some("b"));
			assert_eq!(slot.points[0], DVec2::new(3., 2.));
			assert!(slot.points[1].abs_diff_eq(DVec2::new(2. - tick, 2.), 1e-12));
		} else if tick == 5. {
			assert_eq!(slot.attachment, None);
			assert!(slot.points.is_empty());
		} else {
			assert_eq!(slot.attachment, Some("a"));
			assert!(slot.points[0].abs_diff_eq(DVec2::new(3., 3. + tick), 1e-12));
		}
	}
}

#[test]
fn layers_mix_from_rest_in_order_before_socket_and_world_evaluation() {
	let player = player(json!([{
		"id": "root",
		"joints": [{"id": "arm", "rest": {"translation": [2, 0], "rotation": FRAC_PI_2, "scale": [2, 1]}}],
		"sockets": [{"id": "tip", "joint": "arm", "local": {"translation": [1, 0]}}],
		"slots": [{"id": "art", "defaultAttachment": "a", "attachments": [{"id": "a"}, {"id": "b"}]}],
		"clips": [
			{"name": "base", "duration": 10,
			 "samplers": [{"input": "time", "keys": [0, 10], "values": [2, 10], "interpolation": "linear"}],
			 "channels": [{"sampler": 0, "target": "arm", "property": "x"}, {"sampler": 0, "target": "tip", "property": "x"}]},
			{"name": "reach", "duration": 10,
			 "samplers": [{"input": "time", "keys": [0, 10], "values": [0, 8], "interpolation": "linear"}],
			 "channels": [{"sampler": 0, "target": "arm", "property": "x"}, {"sampler": 0, "target": "tip", "property": "x"}],
			 "exposures": [{"slot": "art", "start": 4, "end": 7, "attachment": "b"}]}
		]
	}]));
	let actor = player.instance();
	let layers = [
		Layer {
			weight: 0.5,
			..Layer::new("base", 10.)
		},
		Layer {
			weight: 0.5,
			mask: Some(&["tip"]),
			..Layer::new("reach", 5.)
		},
	];
	for (index, art) in [(0, "a"), (1, "b")] {
		let frame = actor.blend(&layers, index).unwrap();
		let root = frame.root();
		assert_eq!(root.slot("art").unwrap().attachment, Some(art));
		assert_eq!(root.transform("arm").unwrap().local.translation[0], 6.);
		let tip = root.transform("tip").unwrap();
		assert_eq!(tip.local.translation[0], 4.75);
		assert!(tip.world.translation.abs_diff_eq(DVec2::new(6., 9.5), 1e-12));
	}
}

#[test]
fn sibling_instances_share_curves_but_map_time_and_visibility_independently() {
	let player = player(json!([
		{"id": "root",
		 "instances": [{"id": "a", "definition": "part"}, {"id": "b", "definition": "part"}, {"id": "c", "definition": "part"}],
		 "clips": [{"name": "main", "duration": 20, "children": [
			 {"instance": "a", "clip": "child", "start": 2, "end": 15, "rate": 2, "offset": -1, "mode": "once"},
			 {"instance": "b", "clip": "child", "offset": 3, "mode": "fixed"},
			 {"instance": "c", "clip": "child", "rate": -1, "mode": "loop"}
		 ]}]},
		{"id": "part", "joints": [{"id": "joint"}],
		 "instances": [{"id": "inner", "definition": "leaf", "parent": "joint"}],
		 "slots": [{"id": "slot", "attachments": [{"id": "final"}]}],
		 "clips": [{"name": "child", "duration": 5,
			 "samplers": [{"input": "time", "keys": [0, 5], "values": [0, 5], "interpolation": "linear"}],
			 "channels": [{"sampler": 0, "target": "joint", "property": "x"}],
			 "exposures": [{"slot": "slot", "start": 4, "end": 5, "attachment": "final"}],
			 "children": [{"instance": "inner", "clip": "idle"}]
		 }]},
		{"id": "leaf", "clips": [{"name": "idle", "duration": 10}]}
	]));
	let actor = player.instance();
	for (tick, expected) in [(1., None), (2., Some(0.)), (3.25, Some(1.5)), (5., Some(5.)), (14., Some(5.)), (15., None)] {
		let frame = actor.sample("main", tick).unwrap();
		assert_eq!(frame.pose(&["a"]).map(|pose| pose.tick), expected);
		assert_eq!(frame.pose(&["a", "inner"]).map(|pose| pose.world.translation.x), expected);
		assert_eq!(frame.pose(&["b"]).unwrap().tick, 3.);
		assert_eq!(frame.pose(&["c"]).unwrap().tick, (-tick).rem_euclid(5.));
		if expected == Some(5.) {
			assert_eq!(frame.pose(&["a"]).unwrap().slot("slot").unwrap().attachment, Some("final"));
		}
	}
}

#[test]
fn markers_are_sorted_and_loop_seams_preserve_both_distinct_events() {
	let player = player(json!([{"id": "root", "clips": [{"name": "seam", "duration": 5,
		"markers": [{"name": "end", "time": 5}, {"name": "start", "time": 0}, {"name": "middle", "time": 2}]
	}]}]));
	let hits: Vec<_> = player.markers("seam", 0, 7, true).unwrap().map(|hit| (hit.tick, hit.name)).collect();
	assert_eq!(hits, [(2, "middle"), (5, "end"), (5, "start"), (7, "middle")]);
	assert_eq!(player.markers("seam", u64::MAX - 1, u64::MAX, true).unwrap().count(), 2);
}
