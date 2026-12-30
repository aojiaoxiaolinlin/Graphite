use animation_asset::{AssetCodec, Json, Value};
use animation_player::{Error, Layer, Player};
use serde_json::{Value as Data, json};

const SAMPLE: &[u8] = include_bytes!("../../samples/swing.json");

fn reject(edit: impl FnOnce(&mut Data)) -> Error {
	let mut source: Data = serde_json::from_slice(SAMPLE).unwrap();
	edit(&mut source);
	let asset = Json::decode(&serde_json::to_vec(&source).unwrap()).unwrap();
	Player::compile(asset).unwrap_err()
}

#[test]
fn cycles_identify_the_reference_chain_even_in_unused_definitions() {
	let error = reject(|asset| {
		asset["definitions"][1]["instances"] = json!([{"id": "owner", "definition": "character"}]);
	});
	assert_eq!(error.to_string(), "definition cycle: character -> sword -> character");
	let error = reject(|asset| {
		asset["definitions"][0]["joints"][1]["parent"] = json!("hand");
	});
	assert_eq!(error.to_string(), "joint cycle: hand -> arm -> hand");
	let error = reject(|asset| {
		asset["definitions"].as_array_mut().unwrap().push(json!({
			"id": "unused", "clips": [], "instances": [{"id": "child", "definition": "unused"}]
		}));
	});
	assert!(matches!(error, Error::Cycle { kind: "definition", .. }));
}

#[test]
fn dangling_references_and_ambiguous_ids_fail_during_compilation() {
	for (path, kind) in [
		("/root", "root definition"),
		("/definitions/0/instances/0/definition", "definition"),
		("/definitions/0/instances/0/parent", "joint or socket"),
		("/definitions/1/sockets/0/joint", "joint"),
		("/definitions/0/clips/0/channels/0/target", "target"),
		("/definitions/0/clips/0/channels/0/property", "transform property"),
		("/definitions/0/clips/0/channels/1/property", "parameter"),
		("/definitions/0/clips/0/exposures/0/attachment", "attachment"),
		("/definitions/0/clips/0/children/0/clip", "child clip"),
		("/definitions/0/clips/0/children/0/instance", "instance"),
	] {
		let error = reject(|asset| *asset.pointer_mut(path).unwrap() = json!("missing"));
		assert_eq!(error, Error::Unknown { kind, id: "missing".into() });
	}
	let error = reject(|asset| asset["definitions"][0]["slots"][0]["id"] = json!("arm"));
	assert_eq!(error, Error::Duplicate { kind: "target", id: "arm".into() });
}

#[test]
fn overlapping_exposures_are_rejected_even_when_unsorted_or_hidden() {
	let error = reject(|asset| {
		let spans = asset["definitions"][0]["clips"][0]["exposures"].as_array_mut().unwrap();
		spans.push(json!({"start": 11000, "end": 12001, "slot": "armArt", "attachment": null}));
	});
	assert_eq!(
		error,
		Error::Overlap {
			clip: "swing".into(),
			slot: "armArt".into()
		}
	);
}

#[test]
fn typed_parameters_are_checked_at_every_binding_site() {
	for kind in ["scale", "input", "direct", "child"] {
		let error = reject(|asset| {
			let root = &mut asset["definitions"][0];
			root["parameters"][0] = json!({"name": "wind", "type": "bool", "default": false});
			let clip = &mut root["clips"][0];
			match kind {
				"scale" => (),
				"input" => clip["samplers"][0]["input"] = json!("wind"),
				"direct" => clip["channels"][0] = json!({"target": "arm", "property": "rotation", "parameter": "wind"}),
				"child" => asset["definitions"][1]["parameters"][0] = json!({"name": "flameTilt", "type": "bool", "default": true}),
				_ => unreachable!(),
			}
		});
		let name = if kind == "child" { "flameTilt" } else { "wind" };
		assert_eq!(error, Error::Type(name.into()));
	}
	let error = reject(|asset| asset["definitions"][0]["parameters"][0]["default"] = json!(true));
	assert_eq!(error, Error::Parameter("wind".into()));
}

#[test]
fn two_sources_cannot_write_one_property_in_the_same_clip() {
	let error = reject(|asset| {
		let channels = asset["definitions"][0]["clips"][0]["channels"].as_array_mut().unwrap();
		channels.push(json!({"target": "arm", "property": "rotation", "parameter": "wind"}));
	});
	assert_eq!(
		error,
		Error::DuplicateWrite {
			clip: "swing".into(),
			target: "arm".into(),
			property: "rotation".into()
		}
	);
}

#[test]
fn invalid_times_curves_and_offsets_do_not_reach_sampling() {
	assert_eq!(reject(|asset| asset["version"] = json!(2)), Error::Version(2));
	assert!(matches!(reject(|asset| asset["ticksPerSecond"] = json!(0)), Error::Invalid(_)));
	for (path, value) in [
		("/duration", json!(0)),
		("/markers/0/time", json!(24001)),
		("/children/0/start", json!(24000)),
		("/exposures/0/end", json!(12000)),
		("/samplers/0/keys", json!([0, 0])),
		("/samplers/0/keys", json!([1, 0])),
		("/samplers/0/keys", json!([0, 1.5])),
		("/samplers/0/values", json!([0])),
		("/samplers/0/interpolation", json!("cubic_bezier")),
	] {
		let error = reject(|asset| *asset["definitions"][0]["clips"][0].pointer_mut(path).unwrap() = value);
		assert!(matches!(error, Error::Invalid(_)), "{path}: {error}");
	}
	let error = reject(|asset| {
		asset["definitions"][0]["slots"][0]["attachments"][0]["morphs"] = json!([{"name": "bad", "offsets": [{"point": 4, "delta": [0, 1]}]}]);
	});
	assert!(matches!(error, Error::Invalid(_)));
}

#[test]
fn invalid_host_inputs_do_not_mutate_valid_state() {
	let encoded = Json::encode(&Json::decode(SAMPLE).unwrap()).unwrap();
	let player = Player::compile(Json::decode(&encoded).unwrap()).unwrap();
	let mut actor = player.instance();
	let before = actor.sample("swing", 12000.).unwrap();
	for value in [Value::Bool(true), Value::Scalar(-1.), Value::Scalar(3.), Value::Scalar(f64::NAN)] {
		assert!(actor.set_parameter("wind", value).is_err());
	}
	assert!(actor.set_time("flame", Some(f64::INFINITY)).is_err());
	assert!(actor.sample("swing", f64::NAN).is_err());
	assert!(actor.sample("missing", 0.).is_err());
	assert!(actor.blend(&[], 0).is_err());
	assert!(
		actor
			.blend(
				&[Layer {
					weight: 1.1,
					..Layer::new("swing", 0.)
				}],
				0
			)
			.is_err()
	);
	assert_eq!(actor.sample("swing", 12000.).unwrap(), before);
}
