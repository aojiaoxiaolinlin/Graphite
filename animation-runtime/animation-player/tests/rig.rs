use animation_asset::{AssetCodec, Binary, BinaryError, Json, Value};
use animation_player::{DVec2, Player, RigInputs};
use serde_json::json;
use std::f64::consts::FRAC_PI_2;

fn character() -> serde_json::Value {
	json!({
		"id":"hero",
		"parameters":[{"name":"x","type":"scalar","default":4}, {"name":"y","type":"scalar","default":3},
			{"name":"power","type":"scalar","default":1,"range":[0,2]}],
		"joints":[{"id":"elbow","parent":"arm","rest":{"translation":[4,0]}},{"id":"arm","parent":"body"},{"id":"body"},{"id":"leg"}],
		"sockets":[{"id":"hand","joint":"elbow","local":{"translation":[3,0]}}],
		"slots":[{"id":"art","defaultAttachment":"a","attachments":[{"id":"a"},{"id":"b"}]}],
		"rig":{
			"twoBoneIk":[{"root":"arm","mid":"elbow","tip":"hand","clockwise":true,"target":{"x":"x","y":"y"}}],
			"skins":{"night":{"art":"b"}},
			"layers":[{"id":"lower","clip":"run","mask":["leg"],"weight":1}, {"id":"upper","clip":"swing","mask":["hand"],"weight":0.5}]
		},
		"clips":[
			{"name":"base","duration":20,"exposures":[{"start":8,"end":10,"slot":"art","attachment":null}]},
			{"name":"run","duration":10,"samplers":[{"input":"time","keys":[0,10],"values":[0,10],"interpolation":"linear"}],
				"channels":[{"target":"leg","property":"x","sampler":0,"scaleBy":"power"}]},
			{"name":"swing","duration":10,"channels":[{"target":"hand","property":"rotation","parameter":"power"},{"target":"leg","property":"x","parameter":"power"}]}
		]
	})
}

fn asset(hero: serde_json::Value) -> animation_asset::Asset {
	let data = json!({"version":1,"ticksPerSecond":1000,"root":"hero","definitions":[hero]});
	Json::decode(&serde_json::to_vec(&data).unwrap()).unwrap()
}

#[test]
fn binary_roundtrip_layers_ik_and_skin_inputs_are_isolated_and_atomic() {
	let bytes = Binary::encode(&asset(character())).unwrap();
	let block = bytes.len() - 32;
	assert_eq!(&bytes[block..block + 8], &[6, 0, 1, 0, 1, 0, 0, 0]);
	let decoded = Binary::decode(&bytes).unwrap();
	assert_eq!(Binary::encode(&decoded).unwrap(), bytes);
	let mut damaged = bytes;
	damaged[block + 2] = 2;
	assert!(matches!(Binary::decode(&damaged), Err(BinaryError::UnsupportedRequired { kind: 6, version: 2 })));
	let player = Player::compile(decoded).unwrap();
	let mut actor = player.instance();
	let other = player.instance();
	let mut inputs: RigInputs = serde_json::from_value(json!({"skin":"night","layers":{
		"lower":{"tick":-2.5,"looping":true,"parameters":{"power":2}},
		"upper":{"weight":0.25,"parameters":{"power":0.5}}
	}}))
	.unwrap();
	actor.set_rig(&[], &inputs).unwrap();
	let frame = actor.sample("base", 5.).unwrap();
	let root = frame.root();
	assert_eq!(root.transform("leg").unwrap().local.translation[0], 15.);
	assert_eq!(root.transform("hand").unwrap().local.rotation, 0.125);
	assert_eq!(root.parameter("power"), Some(Value::Scalar(1.)));
	assert_eq!(root.slot("art").unwrap().attachment, Some("b"));
	assert_eq!(actor.sample("base", 8.).unwrap().root().slot("art").unwrap().attachment, None);
	let untouched = other.sample("base", 5.).unwrap();
	assert_eq!(untouched.root().transform("hand").unwrap().local.rotation, 0.5);
	assert_eq!(untouched.root().slot("art").unwrap().attachment, Some("a"));
	inputs.layers.get_mut("lower").unwrap().parameters.insert("power".into(), Value::Scalar(3.));
	assert!(actor.set_rig(&[], &inputs).is_err());
	assert!(actor.set_rig(&["missing"], &RigInputs::default()).is_err());
	assert_eq!(frame, actor.sample("base", 5.).unwrap());
	actor.set_rig(&[], &RigInputs::default()).unwrap();
	assert_eq!(untouched, actor.sample("base", 5.).unwrap());
}

#[test]
fn bend_direction_weight_unreachable_targets_and_collapsed_bones() {
	for clockwise in [true, false] {
		let sign = if clockwise { 1. } else { -1. };
		let mut hero = character();
		hero["rig"]["twoBoneIk"][0]["clockwise"] = json!(clockwise);
		hero["rig"]["twoBoneIk"][0]["weight"] = json!(0.5);
		let player = Player::compile(asset(hero)).unwrap();
		let mut actor = player.instance();
		let angle = |actor: &animation_player::Instance| actor.sample("base", 0.).unwrap().root().transform("elbow").unwrap().local.rotation;
		assert!((angle(&actor) - sign * FRAC_PI_2 / 2.).abs() < 1e-12);
		let mut inputs = RigInputs::default();
		for weight in [0., 0.25, 1.] {
			inputs.ik_weights.insert("hand".into(), weight);
			actor.set_rig(&[], &inputs).unwrap();
			assert!((angle(&actor) - sign * FRAC_PI_2 * weight).abs() < 1e-12);
		}
		actor.set_parameter("x", Value::Scalar(0.)).unwrap();
		actor.set_parameter("y", Value::Scalar(0.)).unwrap();
		inputs.ik_weights.insert("hand".into(), 0.5);
		actor.set_rig(&[], &inputs).unwrap();
		assert!((angle(&actor) - sign * FRAC_PI_2).abs() < 1e-12);
		inputs.ik_weights.insert("hand".into(), 1.);
		actor.set_rig(&[], &inputs).unwrap();
		for (x, y, expected) in [(4., 3., 5.), (1e4, 0., 7.), (0., 0., 1.), (0., -0.5, 1.), (-3., -4., 5.)] {
			actor.set_parameter("x", Value::Scalar(x)).unwrap();
			actor.set_parameter("y", Value::Scalar(y)).unwrap();
			let frame = actor.sample("base", 0.).unwrap();
			let hand = frame.root().transform("hand").unwrap().world.translation;
			assert!((hand.length() - expected).abs() < 1e-10);
			if x != 0. || y != 0. {
				assert!(hand.distance(DVec2::new(x, y).normalize() * expected) < 1e-10);
			}
		}
	}
	let mut hero = character();
	hero["joints"][1]["rest"] = json!({"scale":[0,1]});
	let player = Player::compile(asset(hero)).unwrap();
	let frame = player.instance().sample("base", 0.).unwrap();
	assert_eq!(frame.root().transform("elbow").unwrap().local.rotation, 0.);
}

#[test]
fn scaled_and_reflected_ancestors_preserve_definition_space_bend() {
	let mut hero = character();
	hero["joints"][2]["rest"] = json!({"translation":[1,1],"scale":[-1,2],"rotation":0.3});
	hero["joints"][1]["rest"] = json!({"scale":[1.2,0.7]});
	hero["joints"][0]["rest"] = json!({"translation":[3,2],"scale":[-1,1]});
	let player = Player::compile(asset(hero)).unwrap();
	let frame = player.instance().sample("base", 0.).unwrap();
	let position = |name| frame.root().transform(name).unwrap().world.translation;
	assert!(position("hand").distance(DVec2::new(4., 3.)) < 1e-10);
	assert!((position("elbow") - position("arm")).perp_dot(position("hand") - position("elbow")) > 0.);
}

#[test]
fn compile_rejects_invalid_extension_references_and_ranges() {
	for (path, invalid) in [
		("/twoBoneIk/0/mid", json!("leg")),
		("/twoBoneIk/0/target/y", json!("x")),
		("/twoBoneIk/0/target/x", json!("bad")),
		("/skins/night/art", json!("bad")),
		("/layers/1/clip", json!("bad")),
		("/layers/1/weight", json!(-0.5)),
		("/layers/1/mask", json!(["art"])),
		("/layers/1/mask", json!(["leg", "leg"])),
	] {
		let mut hero = character();
		*hero["rig"].pointer_mut(path).unwrap() = invalid;
		assert!(Player::compile(asset(hero)).is_err(), "{path}");
	}
}

#[test]
fn pose_overrides_drive_layers_before_ik_and_never_mutate_other_instances() {
	use animation_player::PoseOverrides;
	let player = Player::compile(asset(character())).unwrap();
	let mut actor = player.instance();
	let before = player.instance().sample("base", 5.).unwrap();
	let mut pose = PoseOverrides::default();
	pose.parameters.insert("power".into(), Value::Scalar(2.));
	pose.rotations.insert("leg".into(), 0.25);
	pose.ik_clockwise.insert("hand".into(), false);
	actor.set_pose_overrides(&[], pose.clone()).unwrap();
	let changed = actor.sample("base", 5.).unwrap();
	let leg = &changed.root().transform("leg").unwrap().local;
	assert_eq!((leg.translation[0], leg.rotation), (10., 0.25));
	assert!((changed.root().transform("elbow").unwrap().local.rotation + FRAC_PI_2).abs() < 1e-12);
	pose.parameters.insert("power".into(), Value::Scalar(3.));
	assert!(actor.set_pose_overrides(&[], pose).is_err());
	assert_eq!(actor.sample("base", 5.).unwrap(), changed);
	assert_eq!(player.instance().sample("base", 5.).unwrap(), before);
	actor.set_pose_overrides(&[], PoseOverrides::default()).unwrap();
	assert_eq!(actor.sample("base", 5.).unwrap(), before);
}
