use animation_asset::{AssetCodec, Binary, Segment, Value};
use animation_player::{DVec2, Layer, Player};
use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn export(manifest: &Path, output: &Path) -> Output {
	Command::new(env!("CARGO_BIN_EXE_graphite-animation-export"))
		.args(["examples/dagger.graphite".as_ref(), manifest, output])
		.output()
		.unwrap()
}

#[test]
fn dagger_round_trip_samples_real_layers_sockets_and_loop_markers() {
	let tmp = tempfile::tempdir().unwrap();
	let file = tmp.path().join("swing.g2da");
	let compile = || {
		let run = export(Path::new("examples/swing.json"), &file);
		assert!(run.status.success(), "{}", String::from_utf8_lossy(&run.stderr));
		let warnings = String::from_utf8_lossy(&run.stderr);
		assert!(warnings.lines().any(|line| line.contains("'facet'") && line.contains("midpoint color")), "{warnings}");
		assert!(warnings.lines().any(|line| line.contains("'halo'") && line.contains("blend mode to normal")), "{warnings}");
		fs::read(&file).unwrap()
	};
	let bytes = compile();
	assert_eq!(bytes, compile());
	let player = Player::compile(Binary::decode(&bytes).unwrap()).unwrap();
	let mut actor = player.instance();

	// The MCP sword group is translated by (282, 320). Its tip and the hand socket must stay coincident.
	for (tick, angle, cloth) in [
		(0., -0.75, "sleeve"),
		(9000., -0.3125, "sleeve"),
		(12000., 0., "smear"),
		(13999., 0.249875, "smear"),
		(14000., 0.25, "sleeve"),
	] {
		let frame = actor.sample("swing", tick).unwrap();
		let pose = frame.root();
		let blade = pose.slot("weapon").unwrap();
		let steel = blade.paths.iter().find(|p| p.fill == Some([129, 230, 238, 255])).unwrap();
		let tip = blade.points[steel.contours[0].start as usize];
		let expected = DVec2::new(170., 320.) + DVec2::from_angle(angle).rotate(DVec2::new(112., -236.));
		assert!(tip.distance(expected) < 1e-8);
		assert!(pose.transform("tip").unwrap().world.translation.distance(expected) < 1e-8);
		assert_eq!(pose.slot("cloth").unwrap().attachment, Some(cloth));
		assert_eq!(frame, actor.sample("swing", tick).unwrap());
	}

	let rest = actor.sample("swing", 12000.).unwrap();
	let weapon = rest.root().slot("weapon").unwrap();
	assert_eq!(weapon.paths[0].stroke.as_ref().unwrap().width, 3.);
	let wraps: Vec<_> = weapon
		.paths
		.iter()
		.filter(|p| p.fill == Some([157, 131, 236, 255]))
		.map(|p| weapon.points[p.contours[0].start as usize].y)
		.collect();
	assert_eq!(wraps.len(), 6);
	assert!(wraps.windows(2).all(|ys| ((ys[1] - ys[0]).abs() - 11.).abs() < 1e-6));
	assert_eq!(rest.root().slot("halo").unwrap().paths[1].fill, Some([25, 217, 225, 82]));
	let hand = &rest.root().slot("glove").unwrap().paths[0].contours;
	assert_eq!(hand.len(), 1);
	assert!(hand[0].closed && matches!(hand[0].segments[1], Segment::Quadratic { .. }));

	let sleeve = &player.asset().definitions[0].slots[4].attachments[0];
	assert!(sleeve.paths[0].contours[0].segments.len() > 8);
	assert!(sleeve.skin.as_ref().unwrap().weights.iter().any(|row| row.len() == 2));
	let raised = actor.sample("swing", 18000.).unwrap();
	let arm = raised.root().transform("arm").unwrap();
	let cuff = &raised.root().slot("cloth").unwrap().surface_sockets[0];
	assert_eq!(cuff.id, "cuff");
	assert!(cuff.position.distance(arm.world.transform_point2(DVec2::new(69.5, -19.5))) < 1e-8);
	let mut looped = Layer::new("swing", 42000.);
	looped.looping = true;
	assert_eq!(actor.blend(&[looped], 0).unwrap(), raised);
	let hits: Vec<_> = player.markers("swing", 11999, 36000, true).unwrap().map(|m| (m.tick, m.name)).collect();
	assert_eq!(hits, [(12000, "sword_pass"), (24000, "finish"), (24000, "ready"), (36000, "sword_pass")]);

	for wind in [0., 2.] {
		actor.set_parameter("wind", Value::Scalar(wind)).unwrap();
		let frame = actor.sample("swing", 12000.).unwrap();
		assert_eq!(frame.root().transform("flame").unwrap().local.rotation, -0.375 * wind);
		assert_ne!(frame.root().slot("fire").unwrap().points, rest.root().slot("fire").unwrap().points);
		assert_eq!(frame.root().slot("weapon"), Some(weapon));
	}
}

#[test]
fn split_curve_preserves_the_authored_socket_and_morph() {
	let tmp = tempfile::tempdir().unwrap();
	let manifest = tmp.path().join("morph.json");
	let file = tmp.path().join("swing.g2da");
	let mut json: serde_json::Value = serde_json::from_str(include_str!("../examples/swing.json")).unwrap();
	let def = &mut json["definitions"][0];
	let sleeve = &mut def["slots"][4]["attachments"][0];
	sleeve["surfaceSockets"] = serde_json::json!([{"id":"fold","path":0,"contour":0,"segment":0,"t":0.5}]);
	sleeve["morphs"] = serde_json::json!([{"name":"shift","offsets":[{"point":0,"delta":[0,8]}]}]);
	let clip = &mut def["clips"][0];
	clip["exposures"] = serde_json::json!([]);
	clip["channels"]
		.as_array_mut()
		.unwrap()
		.push(serde_json::json!({"target":"cloth","property":"shift","parameter":"wind"}));
	fs::write(&manifest, json.to_string()).unwrap();
	let run = export(&manifest, &file);
	assert!(run.status.success(), "{}", String::from_utf8_lossy(&run.stderr));
	let player = Player::compile(Binary::decode(&fs::read(file).unwrap()).unwrap()).unwrap();
	let mut actor = player.instance();
	// At t=1/2 on the first source cubic, moving the first anchor contributes 1/8 of its delta.
	let mid = DVec2::new(135. + 3. * 180. + 3. * 222. + 240., 288. + 3. * 290. + 3. * 307. + 303.) / 8.;
	for wind in [0., 1., 2.] {
		actor.set_parameter("wind", Value::Scalar(wind)).unwrap();
		let frame = actor.sample("swing", 12000.).unwrap();
		let socket = &frame.root().slot("cloth").unwrap().surface_sockets[0];
		assert!(socket.position.distance(mid + DVec2::Y * wind) < 1e-8);
	}
}

#[test]
fn invalid_layer_cycle_or_mesh_preserves_previous_file() {
	let tmp = tempfile::tempdir().unwrap();
	let manifest = tmp.path().join("invalid.json");
	let file = tmp.path().join("out.g2da");
	fs::write(&file, b"previous").unwrap();
	for (pointer, value, reason) in [
		("/slots/0/attachments/0/layer", serde_json::json!("missing"), "unknown layer 'missing'"),
		("/joints/0", serde_json::json!({"id":"shoulder","parent":"arm"}), "joint cycle"),
		(
			"/slots/0/attachments/0",
			serde_json::json!({"id":"light","layer":"glow","mesh":{
				"scaleRange":[1,2],"vertices":[[0,0],[1,0],[0,1]],"triangles":[[[0,1,10]],[[0,1,2]]]
			}}),
			"mesh triangle index",
		),
	] {
		let mut json: serde_json::Value = serde_json::from_str(include_str!("../examples/swing.json")).unwrap();
		*json["definitions"][0].pointer_mut(pointer).unwrap() = value;
		fs::write(&manifest, json.to_string()).unwrap();
		let run = export(&manifest, &file);
		let error = String::from_utf8_lossy(&run.stderr);
		assert!(!run.status.success() && error.contains(reason), "{error}");
		assert_eq!(fs::read(&file).unwrap(), b"previous");
	}
}

#[test]
fn swing_inspector_preserves_socket_visibility_and_paint_order_on_every_frame() {
	use animation_player::PoseOverrides;
	use graphite_animation_export::{
		preview::Scene,
		sequence::{SequenceExportOptions, SequenceFormat, render_frame_svg},
	};
	let tmp = tempfile::tempdir().unwrap();
	let file = tmp.path().join("swing.g2da");
	assert!(export(Path::new("examples/swing.json"), &file).status.success());
	let bytes = fs::read(file).unwrap();
	let player = Player::compile(Binary::decode(&bytes).unwrap()).unwrap();
	let exported = Player::compile(Binary::decode(&bytes).unwrap()).unwrap();
	let options = SequenceExportOptions::new("swing", SequenceFormat::Svg, 0, 23);
	let mut max_error = 0_f64;
	for index in 0..24 {
		let tick = index * 1000;
		let wind = Value::Scalar((index % 3) as f64);
		let mut inputs = PoseOverrides::default();
		inputs.parameters.insert("wind".into(), wind);
		let actual = Scene::sample(&player, "swing", tick, &[], &Default::default(), inputs).unwrap();
		let mut actor = exported.instance();
		actor.set_parameter("wind", wind).unwrap();
		let reference = actor.sample("swing", tick as f64).unwrap();
		let tip = actual.sockets.iter().find(|s| s.id == "tip").unwrap();
		max_error = max_error.max(tip.position.distance(reference.root().transform("tip").unwrap().world.translation));
		let cuff = actual.sockets.iter().find(|s| s.id == "cuff");
		let sleeve = reference.root().slot("cloth").unwrap();
		assert_eq!(cuff.is_some(), !(12..14).contains(&index));
		assert_eq!(cuff.is_some(), !sleeve.surface_sockets.is_empty());
		if let Some(cuff) = cuff {
			max_error = max_error.max(cuff.position.distance(sleeve.surface_sockets[0].position));
		}
		let order = |frame: &animation_player::Frame| frame.root().slots().iter().map(|slot| slot.id.to_owned()).collect::<Vec<_>>();
		assert_eq!(order(&actual.frame), order(&reference));
		assert_eq!(
			render_frame_svg(&actual.frame, &options, 512, 512).unwrap(),
			render_frame_svg(&reference, &options, 512, 512).unwrap(),
			"paint order at F{index}"
		);
	}
	eprintln!("swing: 24 frames, 24 tips, 22 cuffs, max error {max_error:.6} px");
	assert!(max_error < 0.5);
}
