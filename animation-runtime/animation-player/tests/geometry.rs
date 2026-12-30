use animation_asset::{AssetCodec, Binary, FillRule, Json, Precision, Winding};
use animation_player::{DVec2, Error, MeshFallback, MeshPose, Player};
use serde_json::{Value, json};
use std::f64::consts::FRAC_PI_2;

fn source() -> Value {
	let fixed = json!([{"joint":0, "weight":1}]);
	let mixed = json!([{"joint":0, "weight":0.5}, {"joint":1, "weight":0.5}]);
	let mut weights = vec![fixed.clone(); 10];
	weights[1] = mixed.clone();
	let art = json!({
		"id":"ink", "points":[[0,0],[2,0],[3,1],[2,2],[1,3],[0,3],[0,2],[0.5,0.5],[0.5,1],[1,0.5]],
		"paths":[{"fillRule":"even_odd", "fill":[0,40,60,255], "stroke":{"width":0.25, "color":[1,2,3,4]}, "contours":[
			{"start":0,"closed":true,"winding":"clockwise","segments":[
				{"type":"line","to":1}, {"type":"quadratic","control":2,"to":3}, {"type":"cubic","control1":4,"control2":5,"to":6}]},
			{"start":7,"closed":true,"winding":"counterclockwise","segments":[{"type":"line","to":8},{"type":"line","to":9}]}
		]}],
		"surfaceSockets":[
			{"id":"line","path":0,"contour":0,"segment":0,"t":0.5},
			{"id":"quad","path":0,"contour":0,"segment":1,"t":0.5},
			{"id":"cubic","path":0,"contour":0,"segment":2,"t":0.5}
		],
		"morphs":[{"name":"move","offsets":[{"point":1,"delta":[2,0]}]}],
		"skin":{"inverseBind":[[1,0,0,1,0,0],[1,0,0,1,-2,0]],"weights":weights},
		"mesh":{"vertices":[[0,0],[2,0],[2,2],[0,2],[0.5,0.5],[0.5,1],[1,0.5]],
			"triangles":[[[0,6,1],[0,4,6],[0,5,4],[0,3,5],[3,2,5],[1,6,2],[6,5,2]]],
			"weights":[fixed,mixed,fixed,fixed,fixed,fixed,fixed],
			"poseRanges":[{"joint":1,"rotation":[0,1.6]}],"scaleRange":[0.5,2]}
	});
	json!({"version":1,"ticksPerSecond":24,"root":"test","definitions":[{
		"id":"test", "parameters":[{"name":"angle","type":"scalar","default":FRAC_PI_2}],
		"joints":[{"id":"arm","rest":{"translation":[4,1]}},{"id":"hand","parent":"arm","rest":{"translation":[2,0]}}],
		"sockets":[{"id":"tip","joint":"hand","local":{"translation":[1,0]}}],
		"slots":[{"id":"slot","joint":"hand","defaultAttachment":"ink","attachments":[art,{"id":"swap","points":[[1,0]]}]}],
		"clips":[{"name":"draw","duration":10,"samplers":[{"input":"time","interpolation":"linear","keys":[0,10],"values":[0,1]}],
			"channels":[{"sampler":0,"target":"slot","property":"move"},{"parameter":"angle","target":"hand","property":"rotation"}],
			"exposures":[{"slot":"slot","start":4,"end":5,"attachment":"swap"},{"slot":"slot","start":5,"end":6,"attachment":null}]}]
	}]})
}

fn decode(data: &Value) -> animation_asset::Asset {
	Json::decode(&serde_json::to_vec(data).unwrap()).unwrap()
}

#[test]
fn local_morph_then_inverse_bind_and_world_skin_drive_all_three_surface_segments() {
	let asset = decode(&source());
	let bytes = Binary::encode_with_precision(&asset, Precision::F64).unwrap();
	let direct = Player::compile(asset).unwrap();
	let binary = Player::compile(Binary::decode(&bytes).unwrap()).unwrap();
	let actor = binary.instance();
	for tick in [10., 4., 5., 0., 6., 10.] {
		let frame = actor.sample("draw", tick).unwrap();
		assert_eq!(frame, direct.instance().sample("draw", tick).unwrap());
		let slot = &frame.root().slots()[0];
		let tip = frame.root().transform("tip").unwrap().world.translation;
		assert!(tip.abs_diff_eq(DVec2::new(6., 2.), 1e-12));
		if tick == 4. || tick == 5. {
			assert!(slot.paths.is_empty() && slot.surface_sockets.is_empty());
			assert_eq!(slot.mesh, MeshPose::Uncached);
			if tick == 4. {
				assert_eq!(slot.points, [tip]);
			} else {
				assert!(slot.points.is_empty());
			}
			continue;
		}
		let path = &slot.paths[0];
		assert_eq!(path.fill_rule, FillRule::EvenOdd);
		assert_eq!(path.stroke.as_ref().unwrap().width, 0.25);
		assert_eq!(path.contours[1].winding, Winding::Counterclockwise);
		assert!(path.contours[0].closed);
		if tick == 10. {
			assert_eq!(slot.mesh, MeshPose::Retessellate(MeshFallback::Morph));
			assert_eq!(slot.points[1], DVec2::new(7., 2.));
			let positions: Vec<_> = slot.surface_sockets.iter().map(|s| (s.id, s.position.to_array())).collect();
			assert_eq!(positions, [("line", [5.5, 1.5]), ("quad", [6.75, 2.25]), ("cubic", [4.625, 3.75])]);
		}
	}
}

#[test]
fn mesh_respects_inclusive_pose_and_display_scale_bounds_and_preserves_negative_winding() {
	let player = Player::compile(decode(&source())).unwrap();
	let mut actor = player.instance();
	for scale in [0.49, 0.5, 2., 2.001] {
		actor.set_display_scale(scale).unwrap();
		assert!(actor.set_display_scale(f64::NAN).is_err());
		let frame = actor.sample("draw", 0.).unwrap();
		let slot = &frame.root().slots()[0];
		if (0.5..=2.).contains(&scale) {
			let MeshPose::Reuse { vertices, triangles } = &slot.mesh else { panic!("cache rejected") };
			assert_eq!(*vertices, [0, 1, 3, 6, 7, 8, 9].map(|i| slot.points[i]));
			assert_eq!(triangles[0][0], [0, 6, 1]);
		} else {
			assert_eq!(slot.mesh, MeshPose::Retessellate(MeshFallback::Scale));
		}
	}
	actor.set_display_scale(1.).unwrap();
	actor.set_parameter("angle", animation_asset::Value::Scalar(1.7)).unwrap();
	assert_eq!(actor.sample("draw", 0.).unwrap().root().slots()[0].mesh, MeshPose::Retessellate(MeshFallback::Pose));
}

#[test]
fn unrelated_joints_do_not_invalidate_skin_cache_but_ancestors_do() {
	let mut data = source();
	let root = &mut data["definitions"][0];
	root["joints"].as_array_mut().unwrap().extend([json!({"id":"other","rest":{"scale":[4,4]}}), json!({"id":"parent"})]);
	root["joints"][0]["parent"] = json!("parent");
	let binds = &mut root["slots"][0]["attachments"][0]["skin"]["inverseBind"];
	binds.as_array_mut().unwrap().extend([json!([1, 0, 0, 1, 0, 0]), json!([1, 0, 0, 1, 0, 0])]);
	let channels = &mut root["clips"][0]["channels"];
	channels.as_array_mut().unwrap().push(json!({"parameter":"angle","target":"other","property":"rotation"}));
	let player = Player::compile(decode(&data)).unwrap();
	assert!(matches!(player.instance().sample("draw", 0.).unwrap().root().slots()[0].mesh, MeshPose::Reuse { .. }));
	data["definitions"][0]["clips"][0]["channels"][2]["target"] = json!("parent");
	let player = Player::compile(decode(&data)).unwrap();
	assert_eq!(player.instance().sample("draw", 0.).unwrap().root().slots()[0].mesh, MeshPose::Retessellate(MeshFallback::Pose));
}

#[test]
fn rigid_mesh_checks_both_axes_and_rejects_reflection() {
	for (scale, reason) in [([1., 1.], None), ([1., 0.4], Some(MeshFallback::Scale)), ([-1., 1.], Some(MeshFallback::FlippedOrDegenerate))] {
		let mut data = source();
		let slot = &mut data["definitions"][0]["slots"][0];
		slot["local"] = json!({"scale":scale});
		let art = &mut slot["attachments"][0];
		art["skin"] = Value::Null;
		art["mesh"]["weights"] = json!([]);
		let player = Player::compile(decode(&data)).unwrap();
		let frame = player.instance().sample("draw", 0.).unwrap();
		let mesh = &frame.root().slots()[0].mesh;
		if let Some(reason) = reason {
			assert_eq!(*mesh, MeshPose::Retessellate(reason));
		} else {
			assert!(matches!(mesh, MeshPose::Reuse { .. }));
		}
	}
}

#[test]
fn future_optional_mesh_version_leaves_a_complete_vector_fallback() {
	let mut bytes = Binary::encode(&decode(&source())).unwrap();
	let mesh = bytes.len() - 32;
	assert_eq!(&bytes[mesh..mesh + 8], &[5, 0, 1, 0, 0, 0, 0, 0]);
	bytes[mesh + 2] = 2;
	let player = Player::compile(Binary::decode(&bytes).unwrap()).unwrap();
	let frame = player.instance().sample("draw", 0.).unwrap();
	let slot = &frame.root().slots()[0];
	assert_eq!(slot.mesh, MeshPose::Uncached);
	assert_eq!(slot.points.len(), 10);
	assert_eq!(slot.paths[0].contours.len(), 2);
}

#[test]
fn invalid_contours_sockets_bindings_and_mesh_dimensions_fail_during_compile() {
	for (path, bad) in [
		("/paths/0/contours/0/start", json!(10)),
		("/paths/0/contours/0/segments/0/to", json!(10)),
		("/paths/0/contours/0/segments/1/control", json!(10)),
		("/paths/0/contours/0/segments/2/control2", json!(10)),
		("/paths/0/stroke/width", json!(-1)),
		("/surfaceSockets/0/t", json!(1.1)),
		("/surfaceSockets/1/segment", json!(3)),
		("/skin/inverseBind/0/0", json!(0)),
		("/skin/inverseBind", json!([])),
		("/skin/weights", json!([])),
		("/skin/weights/1/0/joint", json!(2)),
		("/skin/weights/1/0/joint", json!(1)),
		("/skin/weights/1/0/weight", json!(0.9)),
		("/skin/weights/1", json!([{"joint":0,"weight":-1},{"joint":1,"weight":2}])),
		("/mesh/weights", json!([])),
		("/mesh/weights/1/1/joint", json!(2)),
		("/mesh/triangles", json!([])),
		("/mesh/triangles/0/0/1", json!(7)),
		("/mesh/triangles/0/0/1", json!(0)),
		("/mesh/scaleRange", json!([2, 1])),
		("/mesh/poseRanges/0/joint", json!(2)),
		("/mesh/poseRanges/0/rotation", json!([1, 0])),
	] {
		let mut data = source();
		let art = &mut data["definitions"][0]["slots"][0]["attachments"][0];
		*art.pointer_mut(path).unwrap() = bad;
		assert!(matches!(Player::compile(decode(&data)), Err(Error::Invalid(_))), "{path}");
	}
}
