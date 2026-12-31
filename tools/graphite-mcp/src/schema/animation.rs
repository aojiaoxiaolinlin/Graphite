//! Animation tools for headless sessions and live desktop documents.
//! AnimationRequest::parse is shared with desktop IPC. Timeline IDs use native project integers,
//! symbol and layer IDs use the editor's decimal strings.

use super::{ToolDefinition, layer_edit_schema, vec2_schema};
use serde_json::{Value, json};

fn object(required: &[&str], properties: Value) -> Value {
	json!({"type":"object", "additionalProperties":false, "required":required, "properties":properties})
}

fn text() -> Value {
	json!({"type":"string", "pattern":"\\S"})
}

fn tick() -> Value {
	json!({"type":"integer", "minimum":0, "maximum":u32::MAX})
}

fn id() -> Value {
	json!({"type":"integer", "minimum":0, "maximum":u64::MAX})
}

fn write(fields: &[&str], mut properties: Value) -> Value {
	properties["documentId"] = text();
	properties["revision"] = text();
	properties["requestId"] = text();
	properties["requestId"]["description"] = json!("Optional session key. Replaying it for this document returns the original outcome without another undo step.");
	let mut required = vec!["documentId", "revision"];
	required.extend_from_slice(fields);
	object(&required, properties)
}

fn symbol_operation() -> Value {
	let decimal = json!({"type":"string", "pattern":"^[0-9]+$"});
	let opacity = json!({"type":"number", "minimum":0, "maximum":1});
	let transform = object(
		&[],
		json!({"translation":vec2_schema(), "rotation":{"type":"number","description":"Clockwise radians"}, "scale":vec2_schema()}),
	);
	let mut edit = object(
		&["op", "instanceId"],
		json!({"op":{"const":"editInstance"}, "instanceId":decimal, "transform":transform, "opacity":opacity}),
	);
	edit["anyOf"] = json!([{"required":["transform"]},{"required":["opacity"]}]);
	json!({"oneOf":[
		object(&["op", "layerId"], json!({"op":{"const":"createDefinition"}, "layerId":decimal, "origin":vec2_schema()})),
		object(&["op", "definitionId"], json!({
			"op":{"const":"placeInstance"}, "definitionId":decimal, "parentId":decimal, "name":{"type":"string"}, "transform":transform, "opacity":opacity
		})),
		object(&["op", "definitionId", "edits"], json!({
			"op":{"const":"editDefinition"}, "definitionId":decimal, "edits":{"type":"array", "minItems":1, "items":layer_edit_schema()}
		})),
		edit
	]})
}

fn parameters() -> Value {
	json!({"type":"object", "additionalProperties":{"type":["number","boolean"]}})
}

fn rig_inputs() -> Value {
	let weight = json!({"type":"number", "minimum":0, "maximum":1});
	let layer = object(
		&[],
		json!({
			"tick":{"type":"number"}, "looping":{"type":"boolean"}, "weight":weight, "parameters":parameters()
		}),
	);
	let inputs = object(
		&[],
		json!({
			"skin":text(), "layers":{"type":"object", "additionalProperties":layer},
			"ikWeights":{"type":"object", "additionalProperties":weight}
		}),
	);
	json!({"type":"object", "propertyNames":{"pattern":"^[0-9]+$"}, "additionalProperties":inputs})
}

fn timeline_operation() -> Value {
	let mut overrides = object(
		&["op", "instanceId"],
		json!({
			"op":{"const":"setOverrides"}, "instanceId":id(), "parameters":parameters(),
			"offsets":{"type":"array", "items":object(&["path","offset"], json!({
				"path":{"type":"array","minItems":1,"items":id()}, "offset":{"type":"integer","minimum":i32::MIN,"maximum":i32::MAX}
			}))}
		}),
	);
	overrides["anyOf"] = json!([{"required":["parameters"]},{"required":["offsets"]}]);
	let rig = object(
		&[],
		json!({
			"parameters":{"type":"object"}, "joints":{"type":"array"}, "slots":{"type":"array"},
			"twoBoneIk":{"type":"array"}, "skins":{"type":"object"}, "layers":{"type":"array"}
		}),
	);
	let clip = object(
		&["definitionId", "name", "duration"],
		json!({
			"definitionId":id(), "name":{"type":"string"}, "duration":{"type":"integer","minimum":1,"maximum":u32::MAX},
			"samplers":{"type":"array"}, "channels":{"type":"array"}, "exposures":{"type":"array"}, "children":{"type":"array"}, "markers":{"type":"array"}
		}),
	);
	json!({"oneOf":[
		object(&["op", "definitionId", "rig"], json!({"op":{"const":"setRig"}, "definitionId":id(), "rig":rig})),
		object(&["op", "clipId", "clip"], json!({"op":{"const":"putClip"}, "clipId":id(), "clip":clip})),
		object(&["op", "instanceId", "clipId"], json!({"op":{"const":"bindInstance"}, "instanceId":id(), "clipId":{"anyOf":[id(), {"type":"null"}]}})),
		overrides,
		object(&["op", "clipId", "slot", "tick", "attachment"], json!({"op":{"const":"redrawFrame"}, "clipId":id(), "slot":text(), "tick":tick(), "attachment":text()}))
	]})
}

/// Read-only snapshots, sampling and export followed by three single-undo writes. A busy
/// transaction returns Busy. An unmatched documentId or revision returns StaleDocument.
pub fn animation_tools() -> Vec<ToolDefinition> {
	vec![
		ToolDefinition {
			name: "read_symbols",
			description: "Read definitions and placements with documentId and revision, preserving selection.",
			input_schema: object(&[], json!({})),
		},
		ToolDefinition {
			name: "read_timeline",
			description: "Read the v1 animation, documentId and revision without moving the playhead.",
			input_schema: object(&[], json!({})),
		},
		ToolDefinition {
			name: "sample_timeline",
			description: "Sample an instance and its children at a document tick or the live playhead without editing.",
			input_schema: object(
				&["instanceId"],
				json!({
					"instanceId":id(), "tick":tick(), "looping":{"type":"boolean"}, "parameters":parameters(),
					"clocks":{"type":"object", "additionalProperties":{"type":"number"}}, "rigs":rig_inputs()
				}),
			),
		},
		ToolDefinition {
			name: "export_g2da",
			description: "Export a G2DA v1 asset to path without changing the document.",
			input_schema: object(&["path"], json!({"path":text()})),
		},
		ToolDefinition {
			name: "edit_symbols",
			description: "Apply one symbol operation to the graph and metadata in one undo step.",
			input_schema: write(&["operation"], json!({"operation":symbol_operation()})),
		},
		ToolDefinition {
			name: "edit_timeline",
			description: "Apply v1 rig, clip, binding, override or exposure operations atomically in one undo step.",
			input_schema: write(&["operations"], json!({"operations":{"type":"array", "minItems":1, "items":timeline_operation()}})),
		},
		ToolDefinition {
			name: "propose_inbetween",
			description: "Preview a slot at startTick < tick < endTick. Returns a comparison PNG and an accept payload for edit_timeline. Submit it with a new requestId to replace one frame in one undo step.",
			input_schema: write(
				&["clipId", "slot", "startTick", "tick", "endTick"],
				json!({
					"clipId":id(), "slot":text(), "startTick":tick(), "tick":tick(), "endTick":tick()
				}),
			),
		},
	]
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::schema::AnimationRequest;

	#[test]
	fn seven_schemas_match_typed_reads_and_single_undo_writes() {
		let cases = [
			("read_symbols", json!({}), false),
			("read_timeline", json!({}), false),
			(
				"sample_timeline",
				json!({"instanceId":10,"tick":12000,"parameters":{"wind":0.4},"clocks":{"glow":400},"rigs":{"10":{"skin":"day","layers":{"upper":{"tick":250}},"ikWeights":{"wrist":0.8}}}}),
				false,
			),
			("export_g2da", json!({"path":"swing.g2da"}), false),
			("edit_symbols", json!({"operation":{"op":"editInstance","instanceId":"10","opacity":0.5}}), true),
			(
				"edit_timeline",
				json!({"operations":[{"op":"redrawFrame","clipId":101,"slot":"armArt","tick":12000,"attachment":"redrawn"}]}),
				true,
			),
			("propose_inbetween", json!({"clipId":101,"slot":"armArt","startTick":11000,"tick":12000,"endTick":13000}), true),
		];
		let tools = animation_tools();
		assert_eq!(tools.len(), cases.len());
		for (name, mut args, write) in cases {
			assert!(crate::animation::is_tool(name));
			let schema = &tools.iter().find(|tool| tool.name == name).unwrap().input_schema;
			assert_eq!(schema["type"], "object");
			assert_eq!(schema["additionalProperties"], false);
			let required = schema["required"].as_array().unwrap();
			for field in ["documentId", "revision"] {
				assert_eq!(required.contains(&json!(field)), write);
			}
			assert_eq!(schema["properties"].get("requestId").is_some(), write);
			assert!(!required.contains(&json!("requestId")));
			if write {
				args["documentId"] = json!("42");
				args["revision"] = json!("rev-1");
				assert!(AnimationRequest::parse(name, args.clone()).is_ok());
				args["requestId"] = json!("retry");
				for field in ["documentId", "revision", "requestId"] {
					for bad in [json!(" "), json!(null), json!(2)] {
						let mut invalid = args.clone();
						invalid[field] = bad;
						assert!(AnimationRequest::parse(name, invalid).is_err(), "{name} {field}");
					}
				}
			}
			let request = AnimationRequest::parse(name, args.clone()).unwrap();
			assert_eq!(request.write_identity(), write.then_some(("42", "rev-1", Some("retry"))));
			for field in required {
				let mut incomplete = args.clone();
				incomplete.as_object_mut().unwrap().remove(field.as_str().unwrap()).unwrap();
				assert!(AnimationRequest::parse(name, incomplete).is_err(), "{name} {field}");
			}
			args["unexpected"] = json!(true);
			assert!(AnimationRequest::parse(name, args).is_err(), "{name}");
		}
	}

	#[test]
	fn reject_bad_animation_payloads_before_dispatch() {
		for (name, args) in [
			("read_symbols", json!({"requestId":"retry"})),
			("read_timeline", json!({"operations":[]})),
			("sample_timeline", json!({"instanceId":10,"tick":4294967296_u64})),
			("sample_timeline", json!({"instanceId":10,"parameters":{"wind":"high"}})),
			("sample_timeline", json!({"instanceId":10,"rigs":{"10":{"layers":{"upper":{"tick":"fast"}}}}})),
			("export_g2da", json!({"path":" "})),
			(
				"edit_symbols",
				json!({"documentId":"1","revision":"r","operation":{"op":"editInstance","instanceId":"10","opacity":1.1}}),
			),
			("edit_timeline", json!({"documentId":"1","revision":"r","operations":[]})),
			("edit_timeline", json!({"documentId":"1","revision":"r","operations":[{"op":"bindInstance","instanceId":10}]})),
			(
				"propose_inbetween",
				json!({"documentId":"1","revision":"r","clipId":101,"slot":"armArt","startTick":5,"tick":5,"endTick":6}),
			),
		] {
			assert!(AnimationRequest::parse(name, args).is_err(), "{name}");
		}
	}
}

pub(super) fn sequence_tools() -> Vec<ToolDefinition> {
	let positive = json!({"type":"integer","minimum":1,"maximum":u32::MAX});
	let clip = object(&["clip"], json!({"clip":text(), "startFrame":tick(), "endFrame":tick(), "step":positive}));
	let mut schema = object(
		&["outputDir", "format"],
		json!({
			"outputDir":text(), "format":{"enum":["png","svg"]},
			"clip":text(), "clips":{"type":"array","minItems":1,"items":clip},
			"startFrame":tick(), "endFrame":tick(), "step":positive,
			"width":positive, "height":positive, "scale":{"type":"number","minimum":0.1,"maximum":16},
			"fps":positive, "fpsDenominator":positive, "transparentBackground":{"type":"boolean"}, "background":{"type":"boolean"}
		}),
	);
	schema["oneOf"] = json!([{"required":["clip","startFrame","endFrame"],"not":{"required":["clips"]}},{"required":["clips"],"not":{"required":["clip"]}}]);
	let ticket = object(&["jobId"], json!({"jobId":text()}));
	vec![
		ToolDefinition {
			name: "export_sequence",
			description: "Render a clip or a batch of clips to PNG/SVG. Supply inclusive startFrame/endFrame globally or per clip. Defaults to 512×512, 24 fps, step 1. Set background=true to receive a jobId.",
			input_schema: schema,
		},
		ToolDefinition {
			name: "sequence_status",
			description: "Read progress and the completed report for the latest background sequence export.",
			input_schema: ticket.clone(),
		},
		ToolDefinition {
			name: "cancel_sequence",
			description: "Cancel a background sequence export before publication. Wait for cancelled before retrying.",
			input_schema: ticket,
		},
	]
}
