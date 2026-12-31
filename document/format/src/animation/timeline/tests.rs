use super::*;
use crate::animation::{AnimationError, VERSION};
use serde_json::{Value, json};

fn project() -> Value {
	json!({
		"version": VERSION, "ticksPerSecond": 24000, "fps": {"p":24,"q":1},
		"definitions": {
			"1": {"name":"actor", "origin":[0,0], "rig": {
				"parameters":{"wind":{"type":"scalar","default":1,"range":[0,2]},"on":{"type":"bool","default":true}},
				"joints":[{"id":"tip","parent":"arm"},{"id":"arm"}],
				"slots":[{"id":"art","defaultAttachment":"a","attachments":{"a":null,"b":100}}]
			}},
			"2":{"name":"child", "origin":[0,0]}
		},
		"instances": {"1":{"definitionId":1,"clipId":1}, "2":{"definitionId":2,"parentDefinitionId":1}},
		"clips": {
			"1":{"name":"main","definitionId":1,"duration":2000,
				"samplers":[{"keys":[0,2000],"values":[0,1],"interpolation":"cubic_bezier","handles":[[[0.1,0],[0.2,1]]]}],
				"channels":[{"source":{"sampler":0},"target":{"kind":"instance","instance":2,"property":"x"},"scaleBy":"wind"}],
				"exposures":[{"slot":"art","start":1000,"end":2000,"attachment":null},{"slot":"art","start":0,"end":1000,"attachment":"b"}],
				"children":[{"instance":2,"clip":2,"offset":-100,"rate":0.5,"mode":"loop"}],
				"markers":[{"time":2000,"name":"end"}]},
			"2":{"name":"sub","definitionId":2,"duration":1000}
		}
	})
}

#[test]
fn optional_v1_fields_round_trip_and_hidden_exposures_must_be_explicit() {
	let mut input = project();
	let animation = Animation::migrate(Some(input.clone())).unwrap();
	let delta = animation.attribute_delta().unwrap();
	let output = Value::from(delta.value.unwrap());
	assert_eq!(output["clips"]["2"], input["clips"]["2"]);
	assert!(output["definitions"]["2"].get("rig").is_none());
	assert!(output["definitions"]["1"]["rig"]["slots"][0].get("deformations").is_none());
	assert!(output["instances"]["1"].get("overrides").is_none());
	assert_eq!(Animation::migrate(Some(output)).unwrap(), animation);
	input["clips"]["1"]["exposures"][0].as_object_mut().unwrap().remove("attachment");
	assert!(matches!(Animation::migrate(Some(input)), Err(AnimationError::Invalid(_))));
}

fn bound() -> Value {
	let mut input = project();
	input["definitions"]["1"]["rig"]["slots"][0]["deformations"] = json!({"b": {
		"pointCount": 2,
		"skin": {
			"inverseBind": [[1,0,0,1,-10,0],[1,0,0,1,0,0]],
			"weights": [[{"joint":0,"weight":1}], [{"joint":0,"weight":0.75},{"joint":1,"weight":0.25}]]
		},
		"morphs":[{"name":"fold","offsets":[{"point":1,"delta":[2,-3]}]}]
	}});
	input["clips"]["1"]["channels"][0]["target"] = json!({"kind":"morph","slot":"art","name":"fold"});
	input
}

fn advanced() -> Value {
	let mut input = project();
	let rig = &mut input["definitions"]["1"]["rig"];
	rig["parameters"]["aimX"] = json!({"type":"scalar","default":10,"range":[-20,20]});
	rig["parameters"]["aimY"] = json!({"type":"scalar","default":5});
	rig["joints"] = json!([
		{"id":"arm"}, {"id":"elbow","parent":"arm","rest":{"translation":[10,0]}},
		{"id":"tip","parent":"elbow","rest":{"translation":[8,0]}}, {"id":"leg"}
	]);
	rig["twoBoneIk"] = json!([{"root":"arm","mid":"elbow","tip":"tip","clockwise":true,"weight":0.75,"target":{"x":"aimX","y":"aimY"}}]);
	rig["skins"] = json!({"day":{"art":"a"},"night":{"art":"b"}});
	rig["layers"] = json!([{"id":"lower","clipId":1,"mask":["leg"],"weight":1.0},{"id":"upper","clipId":3,"mask":["arm","elbow"],"weight":0.5}]);
	input["clips"]["3"] = json!({"definitionId":1,"name":"swing","duration":1000});
	input["instances"]["1"]["overrides"] = json!({"parameters":{"aimX":12}});
	input
}

#[test]
fn optional_bindings_round_trip_through_v1_json_and_gdd_and_affect_revision() {
	use crate::{GddV1, GddV1Layout};
	use document_container::{AnyContainer, backends::memory::MemoryBackend};
	use document_graph_storage::{PeerId, UserId};
	let mut gdd = GddV1::create_in(AnyContainer::Memory(MemoryBackend::new()), GddV1Layout, PeerId(1), UserId(1), 1, "ed".into(), "std".into()).unwrap();
	let revision = |animation: &Animation| {
		let mut state = std::collections::hash_map::DefaultHasher::new();
		animation.hash_into(&mut state);
		state.finish()
	};
	for input in [project(), advanced()] {
		let animation = Animation::migrate(Some(input.clone())).unwrap();
		gdd.stage_animation(&animation).unwrap();
		assert_eq!(gdd.animation().unwrap(), animation);
		let saved = serde_json::to_value(&animation).unwrap();
		assert_eq!(saved["version"], 1);
		assert_eq!(Animation::migrate(Some(saved.clone())).unwrap(), animation);
		for field in ["twoBoneIk", "skins", "layers"] {
			let mut changed = saved.clone();
			let removed = changed["definitions"]["1"]["rig"].as_object_mut().unwrap().remove(field);
			assert_eq!(removed.is_some(), input["definitions"]["1"]["rig"].get(field).is_some());
			assert_eq!(revision(&Animation::migrate(Some(changed)).unwrap()) != revision(&animation), removed.is_some());
		}
	}
}

#[test]
fn reject_invalid_ik_links_targets_skins_and_motion_layers() {
	for (path, invalid) in [
		("/twoBoneIk/0/weight", json!(1.1)),
		("/twoBoneIk/0/root", json!("leg")),
		("/joints/2/rest/translation", json!([0, 0])),
		("/twoBoneIk/0/target/y", json!("aimX")),
		("/twoBoneIk/0/target/y", json!("on")),
		("/twoBoneIk/0/target/y", json!("missing")),
		("/parameters/aimX/range", json!([0, 11])),
		("/skins/day", json!({})),
		("/skins/day", json!({"other":"b"})),
		("/skins/day/art", json!("missing")),
		("/layers/0/id", json!("upper")),
		("/layers/0/clipId", json!(2)),
		("/layers/0/mask", json!([])),
		("/layers/0/mask", json!(["arm", "arm"])),
		("/layers/0/mask", json!(["missing"])),
		("/layers/0/weight", json!(-0.1)),
		("/layers/0/weight", json!(1.1)),
	] {
		let mut input = advanced();
		*input["definitions"]["1"]["rig"].pointer_mut(path).unwrap() = invalid;
		assert!(Animation::migrate(Some(input)).is_err(), "accepted {path}");
	}
	let mut animation = Animation::migrate(Some(advanced())).unwrap();
	animation.definitions.get_mut(&DefinitionId(1)).unwrap().rig.layers[0].weight = f64::NAN;
	assert!(animation.attribute_delta().is_err());
}

#[test]
fn skin_survives_v1_json_and_attribute_storage_and_changes_the_revision() {
	let animation = Animation::migrate(Some(bound())).unwrap();
	let json = serde_json::to_vec(&animation).unwrap();
	assert_eq!(Animation::migrate(Some(serde_json::from_slice(&json).unwrap())).unwrap(), animation);
	let delta = animation.attribute_delta().unwrap();
	assert_eq!(Animation::migrate(Some(delta.value.unwrap().into())).unwrap(), animation);
	let revision = |animation: &Animation| {
		let mut state = std::collections::hash_map::DefaultHasher::new();
		animation.hash_into(&mut state);
		state.finish()
	};
	let mut changed = animation.clone();
	let rig = &mut changed.definitions.get_mut(&DefinitionId(1)).unwrap().rig;
	rig.slots[0].deformations.get_mut("b").unwrap().morphs[0].offsets[0].delta[0] += 1.;
	assert_ne!(revision(&animation), revision(&changed));
}

#[test]
fn reject_mismatched_skins_morphs_and_nonfinite_bindings() {
	for (path, invalid) in [
		("/pointCount", json!(1)),
		("/skin/inverseBind", json!([])),
		("/skin/inverseBind/1", json!([1, 2, 2, 4, 0, 0])),
		("/skin/weights/0", json!([])),
		("/skin/weights/1/0/weight", json!(0.74)),
		("/skin/weights/1/0/joint", json!(1)),
		("/skin/weights/1/0/joint", json!(2)),
		("/skin/weights/1", json!([{"joint":0,"weight":-1},{"joint":1,"weight":2}])),
		("/morphs/0/name", json!("missing")),
		("/morphs/0/offsets/0/point", json!(2)),
		("/morphs/0/offsets", json!([{"point":1,"delta":[2,1]},{"point":1,"delta":[3,1]}])),
	] {
		let mut input = bound();
		*input["definitions"]["1"]["rig"]["slots"][0]["deformations"]["b"].pointer_mut(path).unwrap() = invalid;
		assert!(Animation::migrate(Some(input)).is_err(), "accepted {path}");
	}
	let mut animation = Animation::migrate(Some(bound())).unwrap();
	let rig = &mut animation.definitions.get_mut(&DefinitionId(1)).unwrap().rig;
	let data = rig.slots[0].deformations.get_mut("b").unwrap();
	data.skin.as_mut().unwrap().weights[0][0].weight = f64::NAN;
	assert!(data.validate("b", 2).is_err());
	data.skin.as_mut().unwrap().weights[0][0].weight = 1.;
	data.morphs[0].offsets[0].delta[1] = f64::INFINITY;
	assert!(animation.attribute_delta().is_err());
}

#[test]
fn reject_overlap_bad_keys_mappings_parameters_and_dangling_references() {
	for (path, invalid) in [
		("/clips/1/exposures/0/start", json!(999)),
		("/clips/1/exposures/0/start", json!(2000)),
		("/clips/1/exposures/0/end", json!(2001)),
		("/clips/1/exposures/0/attachment", json!("missing")),
		("/clips/1/exposures/0/slot", json!("missing")),
		("/clips/1/children/0/clip", json!(1)),
		("/clips/1/children/0/instance", json!(1)),
		("/clips/1/children/0", json!({"instance":2,"clip":2,"timeChannel":"clock","mode":"fixed"})),
		("/clips/1/markers/0/time", json!(2001)),
		("/clips/1/samplers/0/keys", json!([1, 1])),
		("/clips/1/samplers/0/keys", json!([1, 4294967296_u64])),
		("/clips/1/samplers/0/keys", json!([0, 1.5])),
		("/clips/1/samplers/0/handles", json!([])),
		("/clips/1/samplers/0/handles/0/0/0", json!(-0.5)),
		("/clips/1/channels/0/scaleBy", json!("on")),
		("/clips/1/channels/0/source/sampler", json!(1)),
		("/definitions/1/rig/parameters/wind/default", json!(3)),
		("/definitions/1/rig/joints/1", json!({"id":"arm","parent":"tip"})),
		("/instances/1", json!({"definitionId":1,"clipId":1,"overrides":{"offsets":[{"path":[2,2],"offset":4}]}})),
	] {
		let mut input = project();
		*input.pointer_mut(path).unwrap() = invalid;
		assert!(Animation::migrate(Some(input)).is_err(), "accepted {path}");
	}
}
