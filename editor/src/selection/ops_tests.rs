#[cfg(test)]
mod tests {
	use crate::messages::portfolio::document::graph_operation::utility_types::TransformIn;
	use crate::messages::portfolio::document::utility_types::document_metadata::LayerNodeIdentifier;
	use crate::messages::portfolio::document::utility_types::network_interface::TransactionStatus;
	use crate::messages::prelude::*;
	use crate::selection::{
		BatchDocumentOps, CreateShapes, DeleteLayers, DocumentLayerEdit, DuplicateLayerItem, DuplicateLayers, EditLayers, GroupLayers, InsertPathAnchor, LayerFill, LayerKind,
		MoveLayers, ReadLayers, ReadPaths, RemovePathAnchor, SelectionError, SelectionTransform,
	};
	use crate::test_utils::EditorTestUtils;
	use glam::{DAffine2, DVec2};
	use serde_json::json;

	async fn create_three_layers(editor: &mut EditorTestUtils) -> (String, String, String) {
		editor.new_document().await;
		let snap = editor.editor.document_snapshot().unwrap();
		let req: CreateShapes = serde_json::from_value(json!({
			"documentId": snap.document_id,
			"revision": snap.revision,
			"shapes": [
				{
					"name": "Top",
					"fill": "#ff0000",
					"geometry": {
						"type": "path",
						"start": [0.0, 0.0],
						"closed": true,
						"segments": [
							{ "type": "line", "to": [40.0, 0.0] },
							{ "type": "line", "to": [40.0, 40.0] },
							{ "type": "line", "to": [0.0, 40.0] }
						]
					}
				},
				{
					"name": "Mid",
					"fill": "#00ff00",
					"geometry": { "type": "rectangle", "center": [100.0, 20.0], "size": [30.0, 30.0] }
				},
				{
					"name": "Bot",
					"fill": "#0000ff",
					"geometry": { "type": "rectangle", "center": [180.0, 20.0], "size": [30.0, 30.0] }
				}
			]
		}))
		.unwrap();
		editor.editor.create_shapes(&req).unwrap();
		editor.eval_graph_until_finished().await.unwrap();
		let doc = editor.editor.document_snapshot().unwrap();
		assert_eq!(doc.layers.len(), 3);
		(doc.layers[0].id.clone(), doc.layers[1].id.clone(), doc.layers[2].id.clone())
	}

	#[tokio::test]
	async fn read_document_and_edit_layers_preserve_artist_selection() {
		let mut editor = EditorTestUtils::create();
		let (top, mid, bot) = create_three_layers(&mut editor).await;

		// Artist selects only `bot`.
		editor
			.handle_message(NodeGraphMessage::SelectedNodesSet {
				nodes: vec![graph_craft::document::NodeId(bot.parse().unwrap())],
			})
			.await;

		let doc = editor.editor.document_snapshot().unwrap();
		assert_eq!(doc.selected_layer_ids, vec![bot.clone()]);
		assert_eq!(doc.layers.len(), 3);
		assert_eq!(doc.layers[0].panel_index, 0);
		assert_eq!(doc.layers[0].kind, LayerKind::Layer);
		assert!(!doc.layers[0].selected);
		assert!(doc.layers[2].selected);

		// Read subset via read_layers without changing selection.
		let subset = editor
			.editor
			.read_layers(&ReadLayers {
				document_id: Some(doc.document_id.clone()),
				revision: Some(doc.revision.clone()),
				layer_ids: Some(vec![top.clone(), mid.clone()]),
			})
			.unwrap();
		assert_eq!(subset.layers.len(), 2);
		assert_eq!(subset.selected_layer_ids, vec![bot.clone()]);

		// Read path of unselected `top` via read_paths.
		let paths = editor
			.editor
			.read_paths(&ReadPaths {
				document_id: doc.document_id.clone(),
				revision: doc.revision.clone(),
				layer_ids: vec![top.clone()],
			})
			.unwrap();
		assert_eq!(paths.len(), 1);
		assert_eq!(paths[0].anchors.len(), 4);

		// Cross-selection edit on unselected `top` and `mid`.
		let (_, outcome) = editor
			.editor
			.edit_layers(&EditLayers {
				document_id: doc.document_id.clone(),
				revision: doc.revision.clone(),
				request_id: Some("req-cross-1".into()),
				edits: vec![
					DocumentLayerEdit {
						layer_id: top.clone(),
						fill: Some("#abcdef".into()),
						transform: Some(SelectionTransform {
							translate: Some(DVec2::new(15., -10.)),
							..Default::default()
						}),
						..Default::default()
					},
					DocumentLayerEdit {
						layer_id: mid.clone(),
						fill: Some("#123456".into()),
						..Default::default()
					},
				],
			})
			.unwrap();
		assert!(!outcome.replayed);
		editor.eval_graph_until_finished().await.unwrap();

		let after = editor.editor.document_snapshot().unwrap();
		// Artist selection is completely untouched!
		assert_eq!(after.selected_layer_ids, vec![bot.clone()]);
		assert_eq!(after.layers[0].fill, LayerFill::Solid { color: "#abcdef".into() });
		assert_eq!(after.layers[1].fill, LayerFill::Solid { color: "#123456".into() });
		assert_eq!(after.layers[0].document_bounds.unwrap()[0], [15., -10.]);

		// Replaying the same request_id returns cached result without moving again.
		let (_, replay) = editor
			.editor
			.edit_layers(&EditLayers {
				document_id: doc.document_id.clone(),
				revision: doc.revision.clone(),
				request_id: Some("req-cross-1".into()),
				edits: vec![DocumentLayerEdit {
					layer_id: top.clone(),
					fill: Some("#abcdef".into()),
					transform: Some(SelectionTransform {
						translate: Some(DVec2::new(15., -10.)),
						..Default::default()
					}),
					..Default::default()
				}],
			})
			.unwrap();
		assert!(replay.replayed);
		assert_eq!(editor.editor.document_snapshot().unwrap().layers[0].document_bounds.unwrap()[0], [15., -10.]);

		// Single undo reverts both edits and keeps selection intact.
		editor.handle_message(DocumentMessage::Undo).await;
		let undone = editor.editor.document_snapshot().unwrap();
		assert_eq!(undone.revision, doc.revision);
		assert_eq!(undone.selected_layer_ids, vec![bot]);
	}

	#[tokio::test]
	async fn delete_duplicate_and_reparent_preserve_visual_position_and_undo() {
		let mut editor = EditorTestUtils::create();
		let (top, mid, bot) = create_three_layers(&mut editor).await;

		// Duplicate `mid` with rename and offset, without changing selection.
		editor
			.handle_message(NodeGraphMessage::SelectedNodesSet {
				nodes: vec![graph_craft::document::NodeId(bot.parse().unwrap())],
			})
			.await;
		let snap = editor.editor.document_snapshot().unwrap();
		let (_, dup_out) = editor
			.editor
			.duplicate_layers(&DuplicateLayers {
				document_id: snap.document_id.clone(),
				revision: snap.revision.clone(),
				request_id: Some("dup-1".into()),
				items: vec![DuplicateLayerItem {
					layer_id: mid.clone(),
					client_id: Some("midCopy".into()),
					name: Some("Mid Copy".into()),
					offset: Some(DVec2::new(0., 50.)),
				}],
			})
			.unwrap();
		editor.eval_graph_until_finished().await.unwrap();
		assert_eq!(dup_out.created_layer_ids.len(), 1);
		let mid_copy = dup_out.created_layer_ids[0].clone();
		assert_eq!(dup_out.refs.get("midCopy"), Some(&mid_copy));

		let after_dup = editor.editor.document_snapshot().unwrap();
		assert_eq!(after_dup.selected_layer_ids, vec![bot.clone()]);
		let copy_layer = after_dup.layers.iter().find(|l| l.id == mid_copy).unwrap();
		assert_eq!(copy_layer.name, "Mid Copy");
		let orig_bounds = after_dup.layers.iter().find(|l| l.id == mid).unwrap().document_bounds.unwrap();
		let copy_bounds = copy_layer.document_bounds.unwrap();
		assert!((copy_bounds[0][1] - (orig_bounds[0][1] + 50.)).abs() < 1e-5);

		// Group `bot` into a group and transform that group (scale + rotate + translate).
		let (_, grp_out) = editor
			.editor
			.group_layers(&GroupLayers {
				document_id: after_dup.document_id.clone(),
				revision: after_dup.revision.clone(),
				request_id: None,
				client_id: None,
				layer_ids: vec![bot.clone()],
				name: "TransformedGroup".into(),
			})
			.unwrap();
		editor.eval_graph_until_finished().await.unwrap();
		let group_id = grp_out.created_layer_ids[0].clone();
		let group_layer = LayerNodeIdentifier::new_unchecked(graph_craft::document::NodeId(group_id.parse().unwrap()));
		editor
			.handle_message(GraphOperationMessage::TransformSet {
				layer: group_layer,
				transform: DAffine2::from_scale_angle_translation(DVec2::new(1.5, 0.8), 0.35, DVec2::new(30., -20.)),
				transform_in: TransformIn::Local,
				skip_rerender: false,
			})
			.await;

		// Reparent `mid_copy` into `TransformedGroup` with preserve_visual_transform = true.
		let before_move = editor.editor.document_snapshot().unwrap();
		let copy_bounds_before = before_move.layers.iter().find(|l| l.id == mid_copy).unwrap().document_bounds.unwrap();
		editor
			.editor
			.move_layers(&MoveLayers {
				document_id: before_move.document_id.clone(),
				revision: before_move.revision.clone(),
				request_id: None,
				layer_ids: vec![mid_copy.clone()],
				parent_id: Some(group_id.clone()),
				insert_index: Some(0),
				preserve_visual_transform: true,
			})
			.unwrap();
		editor.eval_graph_until_finished().await.unwrap();

		let after_move = editor.editor.document_snapshot().unwrap();
		let moved_copy = after_move.layers.iter().find(|l| l.id == mid_copy).unwrap();
		assert_eq!(moved_copy.parent_id.as_deref(), Some(group_id.as_str()));
		let copy_bounds_after = moved_copy.document_bounds.unwrap();
		for c in 0..2 {
			for axis in 0..2 {
				assert!(
					(copy_bounds_after[c][axis] - copy_bounds_before[c][axis]).abs() < 1e-4,
					"bounds drifted: before={copy_bounds_before:?} after={copy_bounds_after:?}"
				);
			}
		}

		// Delete `top` and `mid_copy` in one undo step.
		editor
			.editor
			.delete_layers(&DeleteLayers {
				document_id: after_move.document_id.clone(),
				revision: after_move.revision.clone(),
				request_id: None,
				layer_ids: vec![top.clone(), mid_copy.clone()],
			})
			.unwrap();
		editor.eval_graph_until_finished().await.unwrap();
		let after_del = editor.editor.document_snapshot().unwrap();
		assert!(after_del.layers.iter().all(|l| l.id != top && l.id != mid_copy));

		// Undo deletion restores both layers.
		editor.handle_message(DocumentMessage::Undo).await;
		let restored = editor.editor.document_snapshot().unwrap();
		assert_eq!(restored.revision, after_move.revision);
		assert!(restored.layers.iter().any(|l| l.id == top));
		assert!(restored.layers.iter().any(|l| l.id == mid_copy));
	}

	#[tokio::test]
	async fn path_topology_insert_and_remove_anchors_in_document_space() {
		let mut editor = EditorTestUtils::create();
		let (top, _, _) = create_three_layers(&mut editor).await;
		let snap = editor.editor.document_snapshot().unwrap();
		let initial_path = editor
			.editor
			.read_paths(&ReadPaths {
				document_id: snap.document_id.clone(),
				revision: snap.revision.clone(),
				layer_ids: vec![top.clone()],
			})
			.unwrap()
			.pop()
			.unwrap();
		assert_eq!(initial_path.anchors.len(), 4);
		let first_seg = initial_path.segments[0].id.clone();

		// Split the first segment at t = 0.5 with an explicit document-space position.
		editor
			.editor
			.edit_layers(&EditLayers {
				document_id: snap.document_id.clone(),
				revision: snap.revision.clone(),
				request_id: None,
				edits: vec![DocumentLayerEdit {
					layer_id: top.clone(),
					insert_anchors: vec![InsertPathAnchor::SplitSegment {
						segment_id: first_seg,
						t: Some(0.5),
						position: Some(DVec2::new(20., -15.)),
					}],
					..Default::default()
				}],
			})
			.unwrap();
		editor.eval_graph_until_finished().await.unwrap();

		let after_insert = editor.editor.document_snapshot().unwrap();
		let path_after_insert = editor
			.editor
			.read_paths(&ReadPaths {
				document_id: after_insert.document_id.clone(),
				revision: after_insert.revision.clone(),
				layer_ids: vec![top.clone()],
			})
			.unwrap()
			.pop()
			.unwrap();
		assert_eq!(path_after_insert.anchors.len(), 5);
		let inserted_anchor = path_after_insert
			.anchors
			.iter()
			.find(|a| a.position.abs_diff_eq(DVec2::new(20., -15.), 1e-5))
			.expect("inserted anchor at [20, -15]");
		let inserted_id = inserted_anchor.id.clone();

		// Remove the inserted anchor with bridge = true; count returns to 4.
		editor
			.editor
			.edit_layers(&EditLayers {
				document_id: after_insert.document_id.clone(),
				revision: after_insert.revision.clone(),
				request_id: None,
				edits: vec![DocumentLayerEdit {
					layer_id: top.clone(),
					remove_anchors: vec![RemovePathAnchor { id: inserted_id, bridge: true }],
					..Default::default()
				}],
			})
			.unwrap();
		editor.eval_graph_until_finished().await.unwrap();

		let after_remove = editor.editor.document_snapshot().unwrap();
		let path_after_remove = editor
			.editor
			.read_paths(&ReadPaths {
				document_id: after_remove.document_id.clone(),
				revision: after_remove.revision.clone(),
				layer_ids: vec![top.clone()],
			})
			.unwrap()
			.pop()
			.unwrap();
		assert_eq!(path_after_remove.anchors.len(), 4);
		assert_eq!(path_after_remove.segments.len(), 4);

		// Undo remove -> 5 anchors; undo insert -> 4 anchors (original revision).
		editor.handle_message(DocumentMessage::Undo).await;
		assert_eq!(editor.editor.document_snapshot().unwrap().revision, after_insert.revision);
		editor.handle_message(DocumentMessage::Undo).await;
		assert_eq!(editor.editor.document_snapshot().unwrap().revision, snap.revision);
	}

	#[tokio::test]
	async fn document_batch_supports_in_batch_refs_idempotency_and_atomic_rollback() {
		let mut editor = EditorTestUtils::create();
		editor.new_document().await;
		let blank = editor.editor.document_snapshot().unwrap();

		// Failing batch: create a shape, then try to group with an unknown $ref -> must roll back completely!
		let bad_batch: BatchDocumentOps = serde_json::from_value(json!({
			"documentId": blank.document_id,
			"revision": blank.revision,
			"operations": [
				{
					"op": "createShapes",
					"shapes": [
						{ "clientId": "s1", "name": "Temp", "fill": "#ff0000", "geometry": { "type": "rectangle", "center": [0, 0], "size": [20, 20] } }
					]
				},
				{
					"op": "groupLayers",
					"name": "Broken",
					"layerIds": ["$s1", "$missing"]
				}
			]
		}))
		.unwrap();
		let err = editor.editor.apply_document_batch(&bad_batch).unwrap_err();
		assert_eq!(err, SelectionError::InvalidReference("$missing".into()));
		assert_eq!(editor.active_document().network_interface.transaction_status(), TransactionStatus::Finished);
		let after_fail = editor.editor.document_snapshot().unwrap();
		assert!(after_fail.layers.is_empty());

		// Valid batch: create 2 shapes -> group them via $refs -> recolor one via $ref -> all in ONE undo step.
		let good_batch: BatchDocumentOps = serde_json::from_value(json!({
			"documentId": after_fail.document_id,
			"revision": after_fail.revision,
			"requestId": "batch-sword-1",
			"operations": [
				{
					"op": "createShapes",
					"shapes": [
						{ "clientId": "blade", "name": "Blade", "fill": "#aaaaaa", "geometry": { "type": "rectangle", "center": [0, -50], "size": [20, 80] } },
						{ "clientId": "hilt", "name": "Hilt", "fill": "#444444", "geometry": { "type": "rectangle", "center": [0, 20], "size": [60, 16] } }
					]
				},
				{
					"op": "groupLayers",
					"clientId": "sword",
					"name": "Sword",
					"layerIds": ["$blade", "$hilt"]
				},
				{
					"op": "editLayers",
					"edits": [
						{ "layerId": "$hilt", "fill": "#d4af37" }
					]
				}
			]
		}))
		.unwrap();
		let (_, outcome) = editor.editor.apply_document_batch(&good_batch).unwrap();
		assert!(!outcome.replayed);
		assert!(outcome.refs.contains_key("blade"));
		assert!(outcome.refs.contains_key("hilt"));
		assert!(outcome.refs.contains_key("sword"));
		editor.eval_graph_until_finished().await.unwrap();

		let after_batch = editor.editor.document_snapshot().unwrap();
		let sword_id = outcome.refs["sword"].clone();
		let hilt_id = outcome.refs["hilt"].clone();
		let sword_layer = after_batch.layers.iter().find(|l| l.id == sword_id).unwrap();
		assert_eq!(sword_layer.kind, LayerKind::Group);
		assert_eq!(sword_layer.child_ids.len(), 2);
		let hilt_layer = after_batch.layers.iter().find(|l| l.id == hilt_id).unwrap();
		assert_eq!(hilt_layer.fill, LayerFill::Solid { color: "#d4af37".into() });
		assert_eq!(hilt_layer.parent_id.as_deref(), Some(sword_id.as_str()));

		// Replay same requestId returns cached refs and does not duplicate layers.
		let (_, replay) = editor.editor.apply_document_batch(&good_batch).unwrap();
		assert!(replay.replayed);
		assert_eq!(replay.refs, outcome.refs);
		assert_eq!(editor.editor.document_snapshot().unwrap().layers.len(), after_batch.layers.len());

		// Single undo reverts the entire batch back to empty document.
		editor.handle_message(DocumentMessage::Undo).await;
		assert!(editor.editor.document_snapshot().unwrap().layers.is_empty());
		editor.handle_message(DocumentMessage::Redo).await;
		assert_eq!(editor.editor.document_snapshot().unwrap().layers.len(), after_batch.layers.len());
	}
}
