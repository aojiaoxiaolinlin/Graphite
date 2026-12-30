use super::*;
use crate::messages::portfolio::document::graph_operation::utility_types::TransformIn;
use crate::messages::portfolio::document::storage_tests::test_support::round_trip_through_gdd;
use crate::messages::portfolio::document::utility_types::misc::GroupFolderType;
use crate::messages::portfolio::document::utility_types::network_interface::InputConnector;
use crate::selection::{CreateShapes, LayerFill};
use crate::test_utils::EditorTestUtils;
use graph_craft::document::NodeInput;
use serde_json::{Value, json};

async fn artwork() -> EditorTestUtils {
	let mut editor = EditorTestUtils::create();
	editor.new_document().await;
	let snapshot = editor.editor.selection_snapshot().unwrap();
	let request: CreateShapes = serde_json::from_value(json!({
		"documentId":snapshot.document_id, "revision":snapshot.revision,
		"shapes":[
			{"name":"护手", "fill":"#5d72a8", "geometry":{"type":"path", "start":[20,180], "segments":[
				{"type":"quadratic", "control":[100,210], "to":[180,180]},
				{"type":"line", "to":[171,210]}, {"type":"line", "to":[29,210]}
			], "closed":true}},
			{"name":"剑身", "fill":"#c7e1f7", "geometry":{"type":"path", "start":[100,40], "segments":[
				{"type":"line", "to":[125,90]},
				{"type":"cubic", "control1":[125,120], "control2":[122,160], "to":[120,200]}
			]}}
		]
	}))
	.unwrap();
	editor.editor.create_shapes(&request).unwrap();
	editor.eval_graph_until_finished().await.unwrap();
	editor
}

fn query(editor: &EditorTestUtils) -> ReadSelectionPaths {
	let snapshot = editor.editor.selection_snapshot().unwrap();
	ReadSelectionPaths {
		document_id: snapshot.document_id,
		revision: snapshot.revision,
		layer_ids: snapshot.layers.into_iter().map(|layer| layer.id).collect(),
	}
}

fn paths(editor: &EditorTestUtils) -> [LayerPath; 2] {
	editor.editor.read_selection_paths(&query(editor)).unwrap().try_into().unwrap()
}

fn batch(editor: &EditorTestUtils, edits: Value) -> LayerEdits {
	let snapshot = editor.editor.selection_snapshot().unwrap();
	serde_json::from_value(json!({"documentId":snapshot.document_id, "revision":snapshot.revision, "edits":edits})).unwrap()
}

async fn apply(editor: &mut EditorTestUtils, request: &LayerEdits) {
	editor.editor.edit_selected_layers(request).unwrap();
	editor.eval_graph_until_finished().await.unwrap();
	assert!(editor.active_document().network_interface.validate_invariants().is_empty());
}

#[tokio::test]
async fn reshape_blade_and_recolor_guard_without_overwriting_the_artists_curve() {
	let mut editor = artwork().await;
	let original = query(&editor);
	let [guard, blade] = paths(&editor);
	assert!(editor.editor.selection_snapshot().unwrap().layers.iter().all(|layer| layer.can_edit_path));
	assert_eq!(guard.segments[0].start_id, guard.segments.last().unwrap().end_id);
	assert!(guard.segments[0].begins_path && !guard.segments[1].begins_path);
	assert_eq!(blade.segments[1].controls, [DVec2::new(125., 120.), DVec2::new(122., 160.)]);
	let artist_edit = batch(&editor, json!([{"layerId":guard.layer_id,"segments":[{"id":guard.segments[0].id,"controls":[[90,240]]}]}]));
	apply(&mut editor, &artist_edit).await;
	assert_eq!(editor.editor.read_selection_paths(&original).unwrap_err(), SelectionError::StaleDocument);
	let [adjusted, unchanged] = paths(&editor);
	assert_eq!(adjusted.segments[0].controls, [DVec2::new(90., 240.)]);
	assert_eq!(unchanged, blade);
	let request = batch(
		&editor,
		json!([
			{"layerId":blade.layer_id, "anchors":[{"id":blade.segments[0].start_id,"position":[100,15]}],
			 "segments":[{"id":blade.segments[0].id,"controls":[[109,44],[123,60]]}]},
			{"layerId":guard.layer_id, "fill":"#ffbe54", "stroke":{"width":5}}
		]),
	);
	apply(&mut editor, &request).await;
	let [recolored, reshaped] = paths(&editor);
	assert_eq!(recolored, adjusted);
	assert_eq!(reshaped.anchors[0].position, DVec2::new(100., 15.));
	assert_eq!(reshaped.anchors[1..], blade.anchors[1..]);
	assert_eq!(reshaped.segments[0].id, blade.segments[0].id);
	assert_eq!(reshaped.segments[0].controls, [DVec2::new(109., 44.), DVec2::new(123., 60.)]);
	assert_eq!(reshaped.segments[1], blade.segments[1]);
	let after = editor.editor.selection_snapshot().unwrap();
	assert_eq!(after.layers[0].fill, LayerFill::Solid { color: "#ffbe54".into() });
	assert_eq!(after.layers[0].stroke.as_ref().unwrap().width, Some(5.));
	assert_eq!(editor.editor.edit_selected_layers(&request).unwrap_err(), SelectionError::StaleDocument);
	editor.handle_message(DocumentMessage::Undo).await;
	assert_eq!(query(&editor).revision, request.revision);
	assert_eq!(paths(&editor), [adjusted, blade]);
	editor.handle_message(DocumentMessage::Redo).await;
	assert_eq!(query(&editor).revision, after.revision);
	let reopened = round_trip_through_gdd(editor.active_document()).await;
	editor.active_document_mut().network_interface = reopened.rebuilt;
	editor.active_document_mut().network_interface.load_structure();
	let nodes = editor.active_document().metadata().all_layers().map(|layer| layer.to_node()).collect();
	editor.handle_message(NodeGraphMessage::SelectedNodesSet { nodes }).await;
	assert_eq!(paths(&editor), [recolored, reshaped]);
}

#[tokio::test]
async fn document_positions_and_unchanged_controls_round_trip_under_a_transformed_parent() {
	let mut editor = artwork().await;
	let children = editor.active_document().metadata().all_layers().collect::<Vec<_>>();
	editor
		.handle_message(DocumentMessage::GroupSelectedLayers {
			group_folder_type: GroupFolderType::Layer,
		})
		.await;
	let group = children[0].parent(editor.active_document().metadata()).unwrap();
	let transform = DAffine2::from_scale_angle_translation(DVec2::new(-2., 0.75), 0.42, DVec2::new(-65., 17.));
	editor
		.handle_message(GraphOperationMessage::TransformSet {
			layer: group,
			transform,
			transform_in: TransformIn::Local,
			skip_rerender: false,
		})
		.await;
	editor
		.handle_message(NodeGraphMessage::SelectedNodesSet {
			nodes: children.iter().map(|layer| layer.to_node()).collect(),
		})
		.await;
	let [_, blade] = paths(&editor);
	assert!(blade.anchors[0].position.abs_diff_eq(transform.transform_point2(DVec2::new(100., 40.)), 1e-7));
	let unchanged = batch(
		&editor,
		json!([{"layerId":blade.layer_id, "anchors":blade.anchors,
		"segments":[{"id":blade.segments[1].id,"controls":blade.segments[1].controls}]}]),
	);
	assert!(editor.editor.edit_selected_layers(&unchanged).unwrap().is_empty());
	let update = batch(
		&editor,
		json!([{"layerId":blade.layer_id, "anchors":[{"id":blade.segments[1].end_id, "position":[43.5,90]}],
		"segments":[{"id":blade.segments[1].id, "controls":[[63,128],[39,114.5]]}]}]),
	);
	apply(&mut editor, &update).await;
	let [_, changed] = paths(&editor);
	assert!(changed.anchors[2].position.abs_diff_eq(DVec2::new(43.5, 90.), 1e-7));
	assert!(changed.segments[1].controls[0].abs_diff_eq(DVec2::new(63., 128.), 1e-7));
	assert!(changed.segments[1].controls[1].abs_diff_eq(DVec2::new(39., 114.5), 1e-7));
}

#[tokio::test]
async fn controls_follow_anchors_once_and_can_be_removed() {
	let mut editor = artwork().await;
	let [guard, blade] = paths(&editor);
	let request = batch(
		&editor,
		json!([
			{"layerId":guard.layer_id,"anchors":[{"id":guard.segments[0].end_id,"position":[180,190]}]},
			{"layerId":blade.layer_id,"anchors":[{"id":blade.segments[1].end_id,"position":[130,195]}]}
		]),
	);
	apply(&mut editor, &request).await;
	let [first, second] = paths(&editor);
	assert_eq!(first.segments[0].controls, [DVec2::new(100., 220.)]);
	assert_eq!(second.segments[1].controls, [DVec2::new(125., 120.), DVec2::new(132., 155.)]);
	let next = batch(
		&editor,
		json!([
			{"layerId":guard.layer_id,"anchors":[{"id":guard.segments[0].start_id,"position":[30,180]},{"id":guard.segments[0].end_id,"position":[190,190]}]},
			{"layerId":blade.layer_id,"segments":[{"id":blade.segments[1].id, "controls":[]}]}
		]),
	);
	apply(&mut editor, &next).await;
	let [first, second] = paths(&editor);
	assert_eq!(first.segments[0].controls, [DVec2::new(110., 220.)]);
	assert!(second.segments[1].controls.is_empty());
	assert_eq!(second.segments[1].id, blade.segments[1].id);
}

#[tokio::test]
async fn invalid_or_stale_path_rejects_the_whole_batch() {
	let mut editor = artwork().await;
	let [guard, blade] = paths(&editor);
	let before = query(&editor);
	let paint = json!({"layerId":guard.layer_id, "fill":"#0088ff"});
	let anchor = json!({"id":blade.anchors[0].id, "position":[120,5]});
	let segment = json!({"id":blade.segments[0].id, "controls":[]});
	for invalid in [
		json!({"anchors":[anchor,anchor]}),
		json!({"segments":[segment,segment]}),
		json!({"anchors":[{"id":"999999", "position":[0,0]}]}),
		json!({"segments":[{"id":"unknown", "controls":[]}]}),
		json!({"segments":[{"id":blade.segments[1].id, "controls":[[1,2],[3,4],[5,6]]}]}),
	] {
		let mut item = invalid;
		item["layerId"] = json!(blade.layer_id);
		let request = batch(&editor, json!([paint, item]));
		assert_eq!(editor.editor.edit_selected_layers(&request).unwrap_err(), SelectionError::InvalidPathEdit(blade.layer_id.clone()));
	}
	let mut request = batch(&editor, json!([paint,{"layerId":blade.layer_id,"anchors":[anchor]}]));
	request.edits[1].anchors[0].position = DVec2::NAN;
	assert!(matches!(editor.editor.edit_selected_layers(&request), Err(SelectionError::InvalidPathEdit(_))));
	request.edits[1].anchors[0].position = DVec2::ONE;
	editor.render_without_applying().await;
	assert_eq!(editor.editor.read_selection_paths(&before).unwrap_err(), SelectionError::GeometryPending);
	assert_eq!(editor.editor.edit_selected_layers(&request).unwrap_err(), SelectionError::GeometryPending);
	assert_eq!(query(&editor).revision, before.revision);
}

#[tokio::test]
async fn editing_one_handle_of_a_smooth_pair_leaves_its_neighbor_in_place() {
	let mut editor = artwork().await;
	let layer = editor.active_document().metadata().all_layers().nth(1).unwrap();
	let vector = editor.active_document().network_interface.compute_modified_vector(layer).unwrap();
	let ids = vector.segment_ids();
	let handles = [HandleId::end(ids[0]), HandleId::primary(ids[1])];
	editor
		.handle_message(GraphOperationMessage::VectorEdits {
			layer,
			modification_types: vec![
				VectorModificationType::SetHandles {
					segment: ids[0],
					handles: [Some(DVec2::new(8., 3.)), Some(DVec2::new(0., -10.))],
				},
				VectorModificationType::SetSmoothPair { handles, smooth: true },
			],
		})
		.await;
	let [_, blade] = paths(&editor);
	let smooth = |editor: &EditorTestUtils| editor.active_document().network_interface.compute_modified_vector(layer).unwrap().other_smooth_handle(handles[0]);
	assert_eq!(smooth(&editor), Some(handles[1]));
	let edit = batch(
		&editor,
		json!([{
			"layerId":blade.layer_id,
			"segments":[{"id":blade.segments[1].id,"controls":[[142,110],[122,160]]}]
		}]),
	);
	apply(&mut editor, &edit).await;
	assert_eq!(paths(&editor)[1].segments[0], blade.segments[0]);
	assert_eq!(smooth(&editor), None);
	editor.handle_message(DocumentMessage::Undo).await;
	assert_eq!(smooth(&editor), Some(handles[1]));
}

#[tokio::test]
async fn locked_path_nodes_and_parametric_shapes_reject_path_edits() {
	let mut editor = artwork().await;
	let layer = editor.active_document().metadata().all_layers().next().unwrap();
	let (node, _) = editor.active_document().network_interface.layer_path_node(layer).unwrap();
	editor
		.handle_message(NodeGraphMessage::SetLocked {
			node_id: node,
			network_path: Vec::new(),
			locked: true,
		})
		.await;
	editor.handle_message(NodeGraphMessage::SelectedNodesSet { nodes: vec![layer.to_node()] }).await;
	let guard = editor.editor.read_selection_paths(&query(&editor)).unwrap().pop().unwrap();
	assert!(!editor.editor.selection_snapshot().unwrap().layers[0].can_edit_path);
	let edit = batch(&editor, json!([{"layerId":guard.layer_id,"anchors":[{"id":guard.anchors[0].id,"position":[25,50]}]}]));
	assert_eq!(editor.editor.edit_selected_layers(&edit).unwrap_err(), SelectionError::UnsupportedPath(guard.layer_id));
	editor.draw_rect(0., 0., 20., 20.).await;
	let request = query(&editor);
	let rectangle = &request.layer_ids[0];
	assert!(!editor.editor.selection_snapshot().unwrap().layers[0].can_edit_path);
	assert_eq!(editor.editor.read_selection_paths(&request).unwrap_err(), SelectionError::UnsupportedPath(rectangle.clone()));
	let edit = batch(&editor, json!([{"layerId":rectangle, "fill":"#ffffff", "anchors":[{"id":"1", "position":[2,2]}]}]));
	assert_eq!(editor.editor.edit_selected_layers(&edit).unwrap_err(), SelectionError::UnsupportedPath(rectangle.clone()));
	assert_eq!(query(&editor).revision, request.revision);
}

#[tokio::test]
async fn shared_paths_remain_readable_but_are_protected_from_edits() {
	let mut editor = artwork().await;
	let layers = editor.active_document().metadata().all_layers().collect::<Vec<_>>();
	let network = &mut editor.active_document_mut().network_interface;
	let (node, _) = network.layer_path_node(layers[1]).unwrap();
	network.set_input(&InputConnector::layer_secondary_input(layers[0].to_node()), NodeInput::node(node, 0), &[]);
	editor.handle_message(NodeGraphMessage::SelectedNodesSet { nodes: vec![layers[1].to_node()] }).await;
	let mut request = query(&editor);
	request.layer_ids.push(layer_id(layers[0]));
	assert_eq!(editor.editor.read_selection_paths(&request).unwrap_err(), SelectionError::NotSelected(layer_id(layers[0])));
	let blade = editor.editor.read_selection_paths(&query(&editor)).unwrap().pop().unwrap();
	assert!(!editor.editor.selection_snapshot().unwrap().layers[0].can_edit_path);
	let edit = batch(&editor, json!([{"layerId":blade.layer_id, "anchors":[{"id":blade.anchors[0].id, "position":[5,6]}]}]));
	assert_eq!(editor.editor.edit_selected_layers(&edit).unwrap_err(), SelectionError::UnsupportedPath(blade.layer_id));
	assert_eq!(query(&editor).revision, edit.revision);
}
