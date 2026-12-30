use super::*;
use crate::messages::portfolio::document::storage_tests::test_support::round_trip_through_gdd;
use crate::selection::LayerFill;
use crate::test_utils::EditorTestUtils;
use graphene_std::vector::VectorModificationType;
use serde_json::json;

fn request(editor: &EditorTestUtils, shapes: serde_json::Value) -> CreateShapes {
	let snapshot = editor.editor.selection_snapshot().unwrap();
	serde_json::from_value(json!({"documentId": snapshot.document_id, "revision": snapshot.revision, "shapes": shapes})).unwrap()
}

fn sword(editor: &EditorTestUtils) -> CreateShapes {
	request(
		editor,
		json!([
			{"name":"宝石", "geometry":{"type":"circle", "center":[100,180], "radius":12}, "fill":"#267aaf"},
			{"name":"护手", "geometry":{"type":"ellipse", "center":[100,180], "radii":[50,15]}, "fill":"#ffcc00", "stroke":{"width":4, "color":"#291734"}},
			{"name":"剑身", "geometry":{"type":"path", "start":[100,20], "closed":true, "segments":[
				{"type":"quadratic", "control":[120,45], "to":[120,80]},
				{"type":"line", "to":[120,180]}, {"type":"line", "to":[80,180]},
				{"type":"cubic", "control1":[84,100], "control2":[72,66], "to":[100,20]}
			]}, "fill":"#a5dbf380"},
			{"name":"剑柄", "geometry":{"type":"rectangle", "center":[100,220], "size":[28,80]}}
		]),
	)
}

#[tokio::test]
async fn create_native_layers_in_panel_order_with_one_undo_step() {
	let mut editor = EditorTestUtils::create();
	editor.new_document().await;
	let batch = sword(&editor);
	editor.editor.create_shapes(&batch).unwrap();
	editor.eval_graph_until_finished().await.unwrap();
	let snapshot = editor.editor.selection_snapshot().unwrap();
	assert_eq!(snapshot.layers.iter().map(|layer| &layer.name).collect::<Vec<_>>(), ["宝石", "护手", "剑身", "剑柄"]);
	assert!(
		snapshot
			.layers
			.iter()
			.all(|layer| layer.parent_id.is_none() && layer.can_transform && layer.can_set_fill && layer.can_set_stroke)
	);
	let layers = &snapshot.layers;
	assert_eq!(layers[0].document_bounds, Some([[88., 168.], [112., 192.]]));
	assert_eq!(layers[1].document_bounds, Some([[50., 165.], [150., 195.]]));
	assert_eq!(layers[1].stroke.as_ref().unwrap().width, Some(4.));
	assert_eq!(layers[1].stroke.as_ref().unwrap().paint, LayerFill::Solid { color: "#291734".into() });
	assert_eq!(layers[2].fill, LayerFill::Solid { color: "#a5dbf380".into() });
	assert_eq!(layers[3].document_bounds, Some([[86., 180.], [114., 260.]]));
	assert_eq!(layers[3].fill, LayerFill::Solid { color: "#000000".into() });
	let network = &editor.active_document().network_interface;
	let ids = network.selected_nodes().selected_layers(network.document_metadata()).collect::<Vec<_>>();
	assert!(graph_modification_utils::get_circle_id(ids[0], network).is_some());
	assert!(graph_modification_utils::get_ellipse_id(ids[1], network).is_some());
	assert!(network.layer_path_node(ids[2]).is_some());
	assert!(graph_modification_utils::get_rectangle_id(ids[3], network).is_some());
	assert_eq!(editor.editor.create_shapes(&batch).unwrap_err(), SelectionError::StaleDocument);
	editor.handle_message(DocumentMessage::Undo).await;
	assert_eq!(editor.editor.selection_snapshot().unwrap().revision, batch.revision);
	editor.handle_message(DocumentMessage::Redo).await;
	assert_eq!(editor.editor.selection_snapshot().unwrap().revision, snapshot.revision);
}

#[tokio::test]
async fn blade_remains_point_editable_after_gdd_round_trip() {
	let mut editor = EditorTestUtils::create();
	editor.new_document().await;
	let batch = sword(&editor);
	editor.editor.create_shapes(&batch).unwrap();
	editor.eval_graph_until_finished().await.unwrap();
	let document = editor.active_document();
	let blade = document.metadata().all_layers().nth(2).unwrap();
	let original = document.network_interface.compute_modified_vector(blade).unwrap();
	assert_eq!(original.anchor_points().count(), 4);
	assert_eq!(original.anchor_endpoints().count(), 0);
	assert!(original.segment_iter().any(|(_, segment, ..)| matches!(segment, kurbo::PathSeg::Cubic(_))));
	let (tip, _) = original.anchors().find(|(_, point)| *point == DVec2::ZERO).unwrap();
	let reopened = round_trip_through_gdd(document).await;
	assert_eq!(reopened.rebuilt.document_network(), document.network_interface.document_network());
	assert_eq!(reopened.rebuilt.display_name(&blade.to_node(), &[]), "剑身");
	editor.active_document_mut().network_interface = reopened.rebuilt;
	editor.active_document_mut().network_interface.load_structure();
	editor.handle_message(NodeGraphMessage::RunDocumentGraph).await;
	let vector = editor.active_document().network_interface.upstream_path_node_vector(blade).unwrap();
	assert_eq!(vector, original);
	let delta = DVec2::new(0., -14.);
	editor
		.handle_message(GraphOperationMessage::Vector {
			layer: blade,
			modification_type: VectorModificationType::ApplyPointDelta { point: tip, delta },
		})
		.await;
	let changed = editor.active_document().network_interface.compute_modified_vector(blade).unwrap();
	for (id, position) in original.anchors() {
		assert_eq!(changed.position_from_id(id), Some(if id == tip { position + delta } else { position }));
	}
}

#[tokio::test]
async fn open_curve_lands_in_document_coordinates_on_a_transformed_artboard() {
	let mut editor = EditorTestUtils::create();
	editor.new_document().await;
	let id = NodeId::new();
	editor
		.handle_message(GraphOperationMessage::NewArtboard {
			id,
			location: DVec2::new(-120., 35.),
			dimensions: DVec2::splat(600.),
			background: Color::WHITE,
			clip: true,
		})
		.await;
	editor
		.handle_message(GraphOperationMessage::TransformSet {
			layer: LayerNodeIdentifier::new_unchecked(id),
			transform: DAffine2::from_scale_angle_translation(DVec2::new(1.5, 0.8), 0.3, DVec2::new(10., -5.)),
			transform_in: TransformIn::Local,
			skip_rerender: false,
		})
		.await;
	editor.handle_message(NavigationMessage::CanvasZoomSet { zoom_factor: 1.5 }).await;
	let batch = request(
		&editor,
		json!([{"name":"曲线", "geometry":{"type":"path", "start":[10,60], "segments":[
			{"type":"quadratic", "control":[23,80], "to":[48,100]}
		]}}]),
	);
	editor.editor.create_shapes(&batch).unwrap();
	editor.eval_graph_until_finished().await.unwrap();
	let snapshot = editor.editor.selection_snapshot().unwrap();
	let layer = &snapshot.layers[0];
	assert_eq!(layer.parent_id, Some(id.0.to_string()));
	assert_eq!(layer.fill, LayerFill::None);
	assert_eq!(layer.stroke.as_ref().unwrap().width, Some(DEFAULT_STROKE_WIDTH));
	let path = editor.get_selected_layer().await.unwrap();
	let document = editor.active_document();
	let vector = document.network_interface.compute_modified_vector(path).unwrap();
	let to_document = document.metadata().transform_to_document_as_rendered(path);
	let endpoints = vector
		.anchor_endpoints()
		.map(|id| to_document.transform_point2(vector.position_from_id(id).unwrap()))
		.collect::<Vec<_>>();
	assert_eq!(endpoints.len(), 2);
	for expected in [DVec2::new(10., 60.), DVec2::new(48., 100.)] {
		assert!(endpoints.iter().any(|point| point.abs_diff_eq(expected, 1e-6)), "{endpoints:?}");
	}
	editor.handle_message(DocumentMessage::Undo).await;
	assert_eq!(editor.editor.selection_snapshot().unwrap().revision, batch.revision);
	editor.handle_message(DocumentMessage::Redo).await;
	assert_eq!(editor.editor.selection_snapshot().unwrap().revision, snapshot.revision);
}

#[tokio::test]
async fn invalid_shape_aborts_the_batch_before_any_change() {
	let mut editor = EditorTestUtils::create();
	editor.new_document().await;
	editor.draw_rect(0., 0., 10., 20.).await;
	let before = editor.editor.selection_snapshot().unwrap();
	for invalid in [
		json!({"name":"  ", "geometry":{"type":"circle", "center":[0,0], "radius":1}}),
		json!({"name":"bad", "geometry":{"type":"ellipse", "center":[0,0], "radii":[0,2]}}),
		json!({"name":"bad", "geometry":{"type":"rectangle", "center":[0,0], "size":[2,-1]}}),
		json!({"name":"bad", "geometry":{"type":"path", "start":[0,0], "segments":[]}}),
		json!({"name":"bad", "geometry":{"type":"circle", "center":[0,0], "radius":1}, "fill":"red"}),
		json!({"name":"bad", "geometry":{"type":"circle", "center":[0,0], "radius":1}, "stroke":{"width":-2}}),
	] {
		let batch = request(&editor, json!([invalid, {"name":"valid", "geometry":{"type":"circle", "center":[0,0], "radius":1}}]));
		assert!(editor.editor.create_shapes(&batch).is_err());
	}
	let mut batch = sword(&editor);
	batch.shapes[0].geometry = ShapeGeometry::Path {
		start: DVec2::ZERO,
		segments: vec![PathSegment::Quadratic { control: DVec2::NAN, to: DVec2::ONE }],
		closed: false,
	};
	assert!(matches!(editor.editor.create_shapes(&batch), Err(SelectionError::InvalidGeometry(_))));
	batch.shapes.clear();
	assert_eq!(editor.editor.create_shapes(&batch).unwrap_err(), SelectionError::InvalidShapes);
	let after = editor.editor.selection_snapshot().unwrap();
	assert_eq!(serde_json::to_value(after).unwrap(), serde_json::to_value(before).unwrap());
}

#[tokio::test]
async fn multiple_artboards_require_an_explicit_unlocked_destination() {
	let mut editor = EditorTestUtils::create();
	editor.new_document().await;
	let ids = [NodeId::new(), NodeId::new()];
	for (index, id) in ids.into_iter().enumerate() {
		editor
			.handle_message(GraphOperationMessage::NewArtboard {
				id,
				location: DVec2::new(350. * index as f64, 0.),
				dimensions: DVec2::splat(300.),
				background: Color::WHITE,
				clip: true,
			})
			.await;
	}
	editor
		.handle_message(NodeGraphMessage::SetLocked {
			node_id: ids[1],
			network_path: vec![],
			locked: true,
		})
		.await;
	let mut batch = sword(&editor);
	assert_eq!(editor.editor.create_shapes(&batch).unwrap_err(), SelectionError::InvalidArtboard);
	batch.artboard_id = Some(ids[1].0.to_string());
	assert_eq!(editor.editor.create_shapes(&batch).unwrap_err(), SelectionError::Locked(ids[1].0.to_string()));
	batch.artboard_id = Some(ids[0].0.to_string());
	editor.editor.create_shapes(&batch).unwrap();
	editor.eval_graph_until_finished().await.unwrap();
	let snapshot = editor.editor.selection_snapshot().unwrap();
	assert_eq!(snapshot.layers.len(), 4);
	assert!(snapshot.layers.iter().all(|layer| layer.parent_id == batch.artboard_id));
}
