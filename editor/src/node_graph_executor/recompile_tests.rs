use crate::messages::portfolio::document::utility_types::network_interface::FlowType;
use crate::test_utils::test_prelude::*;
use glam::UVec2;
use graph_craft::document::NodeId;
use graph_executor::NodeKey;
use graphene_std::application_io::TimingInformation;
use std::collections::HashSet;

async fn compile_and_run(editor: &mut EditorTestUtils) {
	let portfolio = editor.portfolio_message_handler_mut();
	let document_id = portfolio.active_document_id.unwrap();
	let (executor, documents) = (&mut portfolio.executor, &mut portfolio.documents);
	let document = documents.get_mut(&document_id).unwrap();
	executor
		.submit_node_graph_evaluation(document, document_id, UVec2::ONE, 1., TimingInformation::default(), Vec::new(), true, DVec2::ZERO, None)
		.unwrap();
	editor.runtime.update();
	editor.runtime.run().await;
	editor.dispatch(Message::Wake);
}

#[tokio::test]
async fn playback_and_scrubbing_reuse_only_settled_time_independent_artwork() {
	use crate::messages::portfolio::document::node_graph::document_node_definitions::resolve_proto_node_type;
	use graphene_std::animation::animation_time;

	let mut editor = EditorTestUtils::create();
	editor.new_document().await;
	editor.draw_rect(0., 0., 10., 10.).await;
	compile_and_run(&mut editor).await;
	let execution_id = |editor: &EditorTestUtils| editor.editor.dispatcher.message_handlers.portfolio_message_handler.executor.current_execution_id();
	let initial = execution_id(&editor);
	editor.dispatch(AnimationMessage::SubscribeView);
	editor.dispatch(AnimationMessage::EnableLivePreview);
	editor.dispatch(AnimationMessage::SetTime { time: 125. });
	let messages = editor.dispatch(AnimationMessage::SetTick { tick: 12_000 });
	assert!(messages.iter().any(|message| matches!(message, FrontendMessage::UpdateAnimationPlayhead { tick: 12_000, .. })));
	assert_eq!(execution_id(&editor), initial);

	editor.dispatch(PortfolioMessage::SubmitActiveGraphRender);
	let portfolio = editor.portfolio_message_handler_mut();
	let id = portfolio.active_document_id.unwrap();
	assert!(portfolio.executor.geometry_pending(id));
	assert!(!portfolio.executor.can_reuse_artwork_at_new_time(id, &portfolio.documents[&id]));
	compile_and_run(&mut editor).await;
	let settled = execution_id(&editor);

	let template = resolve_proto_node_type(animation_time::IDENTIFIER).unwrap().default_node_template();
	editor.active_document_mut().network_interface.insert_node(NodeId::new(), template, &[]);
	editor.dispatch(AnimationMessage::SetTick { tick: 13_000 });
	assert!(execution_id(&editor) > settled, "a graph edit invalidates the previous classification");
	compile_and_run(&mut editor).await;
	let animated = execution_id(&editor);
	editor.dispatch(AnimationMessage::SetTime { time: 250. });
	assert!(execution_id(&editor) > animated, "a time input needs fresh artwork every tick");
}

/// The keys of the nodes compiled for the document node paths that pass `keep`. The runtime keeps the output of the network
/// an update replaces for one more update, so a first update clears the nodes of the graph before it.
async fn compiled_keys(editor: &mut EditorTestUtils, keep: impl Fn(&[NodeId]) -> bool) -> HashSet<NodeKey> {
	compile_and_run(editor).await;
	compile_and_run(editor).await;
	let network = editor.active_document().network_interface.document_network().clone();
	let keys = editor.runtime.compiled_keys(&editor.runtime.viewport, &network);
	keys.into_iter().filter(|(path, _)| keep(path)).map(|(_, key)| key).collect()
}

#[tokio::test]
async fn recompiling_keeps_the_keys_of_an_image_chain() {
	let mut editor = EditorTestUtils::create();
	editor.new_document().await;
	editor.create_raster_image(PixelGrid::new(16, 16, Color::BLUE), Some((0., 0.))).await;
	let layer = editor.get_selected_layer().await.expect("the dropped image should be selected").to_node();

	// The nodes feeding the image layer's content, which the resource node feeds
	let network_interface = &editor.active_document().network_interface;
	let chain: Vec<_> = network_interface
		.upstream_flow_back_from_nodes(vec![layer], &[], FlowType::HorizontalFlow)
		.filter(|&node| node != layer)
		.collect();
	let in_chain = |path: &[NodeId]| path.iter().any(|node| chain.contains(node));

	let all = compiled_keys(&mut editor, |_| true).await;
	assert_eq!(compiled_keys(&mut editor, |_| true).await, all, "compiling the same document again changed its node keys");
	let image_chain = compiled_keys(&mut editor, in_chain).await;
	assert!(!image_chain.is_empty(), "the image layer has no compiled content");

	// The new layer above takes the image layer as its input, a change downstream of the image
	editor.draw_rect(0., 0., 10., 10.).await;
	assert_eq!(
		compiled_keys(&mut editor, in_chain).await,
		image_chain,
		"an edit downstream of the image changed the image chain's node keys"
	);
}

#[tokio::test]
async fn the_runtime_follows_the_document_network_through_deltas() {
	let mut editor = EditorTestUtils::create();
	editor.new_document().await;
	editor.draw_rect(0., 0., 10., 10.).await;
	editor.draw_ellipse(20., 20., 40., 30.).await;
	let ellipse = editor.get_selected_layer().await.expect("the drawn ellipse should be selected");

	compile_and_run(&mut editor).await;
	let delta_updates_before = editor.runtime.delta_updates;

	let edits: [(&str, Message); 3] = [
		("fading the ellipse", GraphOperationMessage::OpacitySet { layer: ellipse, opacity: 0.5 }.into()),
		("deleting the ellipse", DocumentMessage::DeleteSelectedLayers.into()),
		("undoing the deletion", DocumentMessage::Undo.into()),
	];
	for (edit, message) in edits {
		editor.dispatch(message);
		compile_and_run(&mut editor).await;

		let runtime_network = editor.runtime.executor.document(&editor.runtime.viewport);
		assert_eq!(runtime_network, Some(editor.active_document().network_interface.document_network()), "{edit}");
	}

	assert_eq!(editor.runtime.delta_updates - delta_updates_before, 3, "each edit reached the runtime as deltas");
}
