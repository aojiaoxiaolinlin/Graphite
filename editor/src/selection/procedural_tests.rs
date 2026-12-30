use super::*;
use crate::test_utils::EditorTestUtils;
use serde_json::json;

#[tokio::test]
async fn procedural_repeat_array_edit_undo_redo_and_reopen() {
	let mut editor = EditorTestUtils::create();
	editor.new_document().await;

	let doc = editor.editor.document_snapshot().unwrap();
	let create_req: CreateShapes = serde_json::from_value(json!({
		"documentId": doc.document_id,
		"revision": doc.revision,
		"selectCreated": false,
		"shapes": [
			{
				"name": "Hilt",
				"fill": "#463575",
				"geometry": { "type": "rectangle", "center": [100.0, 200.0], "size": [40.0, 200.0] }
			},
			{
				"name": "HiltWrap",
				"fill": "#d4af37",
				"geometry": { "type": "rectangle", "center": [100.0, 120.0], "size": [46.0, 16.0] }
			}
		]
	}))
	.unwrap();
	editor.editor.create_shapes(&create_req).unwrap();
	editor.eval_graph_until_finished().await.unwrap();

	let snap = editor.editor.document_snapshot().unwrap();
	let wrap = snap.layers.iter().find(|l| l.name == "HiltWrap").unwrap();
	assert!(wrap.can_edit_parameters);
	assert!(wrap.can_add_modifier);
	assert!(wrap.procedural_nodes.iter().any(|n| n.reference.to_ascii_lowercase().contains("rectangle") || n.name.eq_ignore_ascii_case("Rectangle")));

	// Mount RepeatArray along the hilt with spacing [0, 30] and count 5 -> direction [0, 120].
	let add_mod_req: AddProceduralModifier = serde_json::from_value(json!({
		"documentId": snap.document_id,
		"revision": snap.revision,
		"requestId": "add-wrap-array",
		"layerId": wrap.id,
		"modifier": {
			"type": "repeatArray",
			"spacing": [0.0, 30.0],
			"angle": 0.0,
			"count": 5
		}
	}))
	.unwrap();
	let (_, outcome) = editor.editor.add_procedural_modifier(&add_mod_req).unwrap();
	assert!(!outcome.replayed);
	editor.eval_graph_until_finished().await.unwrap();

	// Replay with same requestId must be idempotent.
	let (_, replay) = editor.editor.add_procedural_modifier(&add_mod_req).unwrap();
	assert!(replay.replayed);

	// Read structured parameters and verify RepeatArray values.
	let snap2 = editor.editor.document_snapshot().unwrap();
	let params = editor
		.editor
		.read_layer_parameters(&ReadLayerParameters {
			document_id: snap2.document_id.clone(),
			revision: snap2.revision.clone(),
			layer_ids: vec![wrap.id.clone()],
		})
		.unwrap();
	assert_eq!(params.len(), 1);
	let repeat_node = params[0]
		.nodes
		.iter()
		.find(|n| n.reference.to_ascii_lowercase().contains("repeat") || n.name.eq_ignore_ascii_case("Repeat Array"))
		.expect("RepeatArray node should be present");
	let count_param = repeat_node.parameters.iter().find(|p| p.name.eq_ignore_ascii_case("Count")).unwrap();
	let dir_param = repeat_node.parameters.iter().find(|p| p.name.eq_ignore_ascii_case("Direction")).unwrap();
	assert_eq!(count_param.value, Some(ParameterValue::Integer(5)));
	assert_eq!(dir_param.value, Some(ParameterValue::Vec2([0.0, 120.0])));

	// Dynamically edit Count -> 7 and Direction -> [0, 180] in one undo step.
	let edit_params_req: EditLayerParameters = serde_json::from_value(json!({
		"documentId": snap2.document_id,
		"revision": snap2.revision,
		"requestId": "tune-wrap-array",
		"edits": [{
			"layerId": wrap.id,
			"node": "Repeat Array",
			"parameters": [
				{ "name": "Count", "value": 7 },
				{ "name": "Direction", "value": [0.0, 180.0] }
			]
		}]
	}))
	.unwrap();
	editor.editor.edit_layer_parameters(&edit_params_req).unwrap();
	editor.eval_graph_until_finished().await.unwrap();

	let snap3 = editor.editor.document_snapshot().unwrap();
	let params3 = editor
		.editor
		.read_layer_parameters(&ReadLayerParameters {
			document_id: snap3.document_id.clone(),
			revision: snap3.revision.clone(),
			layer_ids: vec![wrap.id.clone()],
		})
		.unwrap();
	let repeat3 = params3[0]
		.nodes
		.iter()
		.find(|n| n.reference.to_ascii_lowercase().contains("repeat") || n.name.eq_ignore_ascii_case("Repeat Array"))
		.unwrap();
	assert_eq!(repeat3.parameters.iter().find(|p| p.name.eq_ignore_ascii_case("Count")).unwrap().value, Some(ParameterValue::Integer(7)));
	assert_eq!(
		repeat3.parameters.iter().find(|p| p.name.eq_ignore_ascii_case("Direction")).unwrap().value,
		Some(ParameterValue::Vec2([0.0, 180.0]))
	);

	// Single-step undo restores Count=5, Direction=[0, 120].
	editor.handle_message(DocumentMessage::Undo).await;
	let snap_undo = editor.editor.document_snapshot().unwrap();
	let params_undo = editor
		.editor
		.read_layer_parameters(&ReadLayerParameters {
			document_id: snap_undo.document_id.clone(),
			revision: snap_undo.revision.clone(),
			layer_ids: vec![wrap.id.clone()],
		})
		.unwrap();
	let repeat_undo = params_undo[0]
		.nodes
		.iter()
		.find(|n| n.reference.to_ascii_lowercase().contains("repeat") || n.name.eq_ignore_ascii_case("Repeat Array"))
		.unwrap();
	assert_eq!(repeat_undo.parameters.iter().find(|p| p.name.eq_ignore_ascii_case("Count")).unwrap().value, Some(ParameterValue::Integer(5)));

	// Redo restores Count=7, Direction=[0, 180].
	editor.handle_message(DocumentMessage::Redo).await;

	// Save to .graphite bytes and reopen; verify RepeatArray parameters remain intact and editable.
	let serialized = editor.active_document().serialize_document();
	editor
		.handle_message(PortfolioMessage::OpenDocumentFile {
			document_name: Some("reopened".into()),
			document_path: None,
			content: serialized.into_bytes(),
			fresh_identity: true,
		})
		.await;
	editor.eval_graph_until_finished().await.unwrap();

	let reopened = editor.editor.document_snapshot().unwrap();
	let reopened_wrap = reopened.layers.iter().find(|l| l.name == "HiltWrap").unwrap();
	let reopened_params = editor
		.editor
		.read_layer_parameters(&ReadLayerParameters {
			document_id: reopened.document_id.clone(),
			revision: reopened.revision.clone(),
			layer_ids: vec![reopened_wrap.id.clone()],
		})
		.unwrap();
	let reopened_repeat = reopened_params[0]
		.nodes
		.iter()
		.find(|n| n.reference.to_ascii_lowercase().contains("repeat") || n.name.eq_ignore_ascii_case("Repeat Array"))
		.unwrap();
	assert_eq!(reopened_repeat.parameters.iter().find(|p| p.name.eq_ignore_ascii_case("Count")).unwrap().value, Some(ParameterValue::Integer(7)));

	// Confirm parameters remain editable after reopen.
	let post_reopen_edit: EditLayerParameters = serde_json::from_value(json!({
		"documentId": reopened.document_id,
		"revision": reopened.revision,
		"edits": [{
			"layerId": reopened_wrap.id,
			"node": "Repeat Array",
			"parameters": [{ "name": "Count", "value": 9 }]
		}]
	}))
	.unwrap();
	editor.editor.edit_layer_parameters(&post_reopen_edit).unwrap();
	editor.eval_graph_until_finished().await.unwrap();

	let final_snap = editor.editor.document_snapshot().unwrap();
	let final_params = editor
		.editor
		.read_layer_parameters(&ReadLayerParameters {
			document_id: final_snap.document_id,
			revision: final_snap.revision,
			layer_ids: vec![reopened_wrap.id.clone()],
		})
		.unwrap();
	let final_repeat = final_params[0]
		.nodes
		.iter()
		.find(|n| n.reference.to_ascii_lowercase().contains("repeat") || n.name.eq_ignore_ascii_case("Repeat Array"))
		.unwrap();
	assert_eq!(final_repeat.parameters.iter().find(|p| p.name.eq_ignore_ascii_case("Count")).unwrap().value, Some(ParameterValue::Integer(9)));
}

#[tokio::test]
async fn gradient_fill_opacity_blend_mode_and_undo() {
	let mut editor = EditorTestUtils::create();
	editor.new_document().await;

	let doc = editor.editor.document_snapshot().unwrap();
	let create_req: CreateShapes = serde_json::from_value(json!({
		"documentId": doc.document_id,
		"revision": doc.revision,
		"selectCreated": false,
		"shapes": [
			{
				"name": "LinearBlade",
				"fill": {
					"gradientType": "linear",
					"start": [0.0, 0.0],
					"end": [100.0, 0.0],
					"stops": [
						{ "position": 0.0, "color": "#e8f6ff" },
						{ "position": 0.5, "color": "#89c4f4" },
						{ "position": 1.0, "color": "#2c4c7e" }
					]
				},
				"opacity": 0.85,
				"blendMode": "Multiply",
				"geometry": { "type": "rectangle", "center": [50.0, 50.0], "size": [100.0, 40.0] }
			},
			{
				"name": "SolidGem",
				"fill": "#ff2244",
				"geometry": { "type": "circle", "center": [50.0, 50.0], "radius": 20.0 }
			}
		]
	}))
	.unwrap();
	editor.editor.create_shapes(&create_req).unwrap();
	editor.eval_graph_until_finished().await.unwrap();

	let snap = editor.editor.document_snapshot().unwrap();
	let blade = snap.layers.iter().find(|l| l.name == "LinearBlade").unwrap();
	let gem = snap.layers.iter().find(|l| l.name == "SolidGem").unwrap();

	match &blade.fill {
		LayerFill::Gradient { gradient_type, start, end, stops } => {
			assert_eq!(*gradient_type, GradientType::Linear);
			assert!(start.is_some() && end.is_some());
			assert_eq!(stops.len(), 3);
			assert_eq!(stops[0].color, "#e8f6ff");
			assert_eq!(stops[2].color, "#2c4c7e");
		}
		other => panic!("Expected linear gradient, got {other:?}"),
	}
	assert!((blade.opacity.unwrap() - 0.85).abs() < 1e-6);
	assert_eq!(blade.blend_mode.as_deref(), Some("Multiply"));
	assert_eq!(gem.fill, LayerFill::Solid { color: "#ff2244".into() });
	assert_eq!(gem.opacity, Some(1.0));
	assert_eq!(gem.blend_mode.as_deref(), Some("Normal"));

	// Edit SolidGem to radial gradient + opacity 0.5 + blendMode "Add" in one undo step.
	let edit_req: EditLayers = serde_json::from_value(json!({
		"documentId": snap.document_id,
		"revision": snap.revision,
		"edits": [{
			"layerId": gem.id,
			"fill": {
				"gradientType": "radial",
				"start": [50.0, 50.0],
				"end": [70.0, 50.0],
				"stops": [
					{ "position": 0.0, "color": "#ffffff" },
					{ "position": 1.0, "color": "#ff2244" }
				]
			},
			"opacity": 0.5,
			"blendMode": "Add"
		}]
	}))
	.unwrap();
	editor.editor.edit_layers(&edit_req).unwrap();
	editor.eval_graph_until_finished().await.unwrap();

	let after = editor.editor.document_snapshot().unwrap();
	let gem_after = after.layers.iter().find(|l| l.id == gem.id).unwrap();
	match &gem_after.fill {
		LayerFill::Gradient { gradient_type, stops, .. } => {
			assert_eq!(*gradient_type, GradientType::Radial);
			assert_eq!(stops.len(), 2);
		}
		other => panic!("Expected radial gradient, got {other:?}"),
	}
	assert!((gem_after.opacity.unwrap() - 0.5).abs() < 1e-6);
	assert_eq!(gem_after.blend_mode.as_deref(), Some("Linear Dodge (Add)"));

	// Undo restores solid fill, opacity 1.0, Normal blend mode.
	editor.handle_message(DocumentMessage::Undo).await;
	let undone = editor.editor.document_snapshot().unwrap();
	let gem_undone = undone.layers.iter().find(|l| l.id == gem.id).unwrap();
	assert_eq!(gem_undone.fill, LayerFill::Solid { color: "#ff2244".into() });
	assert_eq!(gem_undone.opacity, Some(1.0));
	assert_eq!(gem_undone.blend_mode.as_deref(), Some("Normal"));

	// Invalid opacity / blend mode / gradient rejected before mutating.
	let bad_opacity: EditLayers = serde_json::from_value(json!({
		"documentId": undone.document_id,
		"revision": undone.revision,
		"edits": [{ "layerId": gem.id, "opacity": 1.5 }]
	}))
	.unwrap();
	assert_eq!(editor.editor.edit_layers(&bad_opacity).unwrap_err(), SelectionError::InvalidOpacity);

	let bad_blend: EditLayers = serde_json::from_value(json!({
		"documentId": undone.document_id,
		"revision": undone.revision,
		"edits": [{ "layerId": gem.id, "blendMode": "InvalidMode" }]
	}))
	.unwrap();
	assert!(matches!(editor.editor.edit_layers(&bad_blend), Err(SelectionError::InvalidBlendMode(_))));
}

#[tokio::test]
async fn boolean_layers_batch_and_single_undo() {
	let mut editor = EditorTestUtils::create();
	editor.new_document().await;

	let doc = editor.editor.document_snapshot().unwrap();
	let batch: BatchDocumentOps = serde_json::from_value(json!({
		"documentId": doc.document_id,
		"revision": doc.revision,
		"requestId": "create-crescent",
		"operations": [
			{
				"op": "createShapes",
				"shapes": [
					{
						"clientId": "base",
						"name": "OuterCircle",
						"fill": "#f4d03f",
						"geometry": { "type": "circle", "center": [100.0, 100.0], "radius": 50.0 }
					},
					{
						"clientId": "cutout",
						"name": "InnerCircle",
						"fill": "#ffffff",
						"geometry": { "type": "circle", "center": [125.0, 100.0], "radius": 40.0 }
					}
				]
			},
			{
				"op": "booleanLayers",
				"clientId": "crescent",
				"layerIds": ["$base", "$cutout"],
				"operation": "subtract",
				"name": "Crescent"
			},
			{
				"op": "editLayers",
				"edits": [{
					"layerId": "$crescent",
					"opacity": 0.9,
					"blendMode": "Screen"
				}]
			}
		]
	}))
	.unwrap();
	let (_, outcome) = editor.editor.apply_document_batch(&batch).unwrap();
	editor.eval_graph_until_finished().await.unwrap();

	let crescent_id = outcome.refs.get("crescent").expect("crescent ref").clone();
	let snap = editor.editor.document_snapshot().unwrap();
	let crescent = snap.layers.iter().find(|l| l.id == crescent_id).unwrap();
	assert_eq!(crescent.name, "Crescent");
	assert_eq!(crescent.child_ids.len(), 2);
	assert!((crescent.opacity.unwrap() - 0.9).abs() < 1e-6);
	assert_eq!(crescent.blend_mode.as_deref(), Some("Screen"));
	assert!(crescent.procedural_nodes.iter().any(|n| n.reference.to_ascii_lowercase().contains("boolean") || n.name.eq_ignore_ascii_case("Boolean Operation")));

	// Switch boolean operation parameter from SubtractFront to Union via editLayerParameters.
	let switch_op: EditLayerParameters = serde_json::from_value(json!({
		"documentId": snap.document_id,
		"revision": snap.revision,
		"edits": [{
			"layerId": crescent_id,
			"node": "Boolean Operation",
			"parameters": [{ "name": "Operation", "value": "Union" }]
		}]
	}))
	.unwrap();
	editor.editor.edit_layer_parameters(&switch_op).unwrap();
	editor.eval_graph_until_finished().await.unwrap();

	let snap_union = editor.editor.document_snapshot().unwrap();
	let params = editor
		.editor
		.read_layer_parameters(&ReadLayerParameters {
			document_id: snap_union.document_id,
			revision: snap_union.revision,
			layer_ids: vec![crescent_id.clone()],
		})
		.unwrap();
	let bool_node = params[0]
		.nodes
		.iter()
		.find(|n| n.reference.to_ascii_lowercase().contains("boolean") || n.name.eq_ignore_ascii_case("Boolean Operation"))
		.unwrap();
	assert_eq!(
		bool_node.parameters.iter().find(|p| p.name.eq_ignore_ascii_case("Operation")).unwrap().value,
		Some(ParameterValue::String("Union".into()))
	);

	// Undo once reverts Operation switch; undo twice reverts the entire batch!
	editor.handle_message(DocumentMessage::Undo).await;
	editor.handle_message(DocumentMessage::Undo).await;
	let empty_snap = editor.editor.document_snapshot().unwrap();
	assert!(empty_snap.layers.is_empty());
}
