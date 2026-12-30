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
	assert!(output["instances"]["1"].get("overrides").is_none());
	assert_eq!(Animation::migrate(Some(output)).unwrap(), animation);
	input["clips"]["1"]["exposures"][0].as_object_mut().unwrap().remove("attachment");
	assert!(matches!(Animation::migrate(Some(input)), Err(AnimationError::Invalid(_))));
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
