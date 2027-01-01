use super::*;
use crate::messages::animation::contract::authoring::{AuthoringCommit, AuthoringEdit, SymbolEdit, TimelineEdit};
use crate::messages::animation::panel::AnimationPanelState;
use crate::messages::prelude::*;
use crate::selection::EditSymbol;
use crate::test_utils::EditorTestUtils;
use graph_craft::document::NodeId;
use serde_json::{Value, json};

fn snapshot(editor: &EditorTestUtils) -> AnimationPanelState {
	let timeline = editor.editor.read_timeline().unwrap();
	AnimationPanelState::new(DocumentId(timeline.document_id.parse().unwrap()), timeline.revision, timeline.animation, false, Some(ClipId(101)), None)
}

fn request(editor: &EditorTestUtils, edit: AuthoringEdit) -> AuthoringCommit {
	AuthoringCommit {
		transaction: snapshot(editor).authoring_header().unwrap(),
		edit,
	}
}

fn symbol(value: Value) -> AuthoringEdit {
	AuthoringEdit::Symbol {
		operation: serde_json::from_value::<SymbolEdit>(value).unwrap(),
	}
}

fn timeline(value: Value) -> AuthoringEdit {
	AuthoringEdit::Timeline {
		operation: serde_json::from_value::<TimelineEdit>(value).unwrap(),
	}
}

// Exercise the same read-only dispatcher and queued graph transaction as egui.
async fn apply(editor: &mut EditorTestUtils, edit: AuthoringEdit) -> AnimationPanelState {
	let commit = request(editor, edit);
	let before = commit.transaction.revision.clone();
	let responses = editor.dispatch(AnimationMessage::CommitAuthoring { commit: Box::new(commit) });
	let next = responses
		.into_iter()
		.rev()
		.find_map(|message| match message {
			FrontendMessage::UpdateAnimationPanel { state } => Some(*state),
			_ => None,
		})
		.expect("panel after edit");
	editor.eval_graph_until_finished().await.unwrap();
	assert_ne!(next.document_revision, before);
	editor.handle_message(DocumentMessage::Undo).await;
	assert_eq!(snapshot(editor).document_revision, before);
	editor.handle_message(DocumentMessage::Redo).await;
	assert_eq!(snapshot(editor).document_revision, next.document_revision);
	next
}

async fn sword() -> (EditorTestUtils, u64, u64) {
	let mut editor = EditorTestUtils::create();
	editor.new_document().await;
	let before = snapshot(&editor);
	let batch = serde_json::from_value(json!({"documentId":before.document_id.0.to_string(),"revision":before.document_revision,"operations":[
		{"op":"createShapes","shapes":[
			{"clientId":"blade","name":"剑身","fill":"#ddeeef","geometry":{"type":"path","closed":true,"start":[10,-80],"segments":[{"type":"line","to":[15,0]},{"type":"line","to":[5,0]}]}},
			{"clientId":"hilt","name":"剑柄","fill":"#bb8833","geometry":{"type":"path","closed":true,"start":[0,0],"segments":[{"type":"line","to":[20,0]},{"type":"line","to":[10,20]}]}}
		]}
	]}))
	.unwrap();
	let (_, result) = editor.editor.apply_document_batch(&batch).unwrap();
	editor.eval_graph_until_finished().await.unwrap();
	let blade = result.refs["blade"].parse().unwrap();
	let hilt = result.refs["hilt"].parse().unwrap();
	editor.dispatch(NodeGraphMessage::SelectedNodesSet {
		nodes: vec![NodeId(blade), NodeId(hilt)],
	});
	editor.dispatch(AnimationMessage::SubscribeView);
	(editor, blade, hilt)
}

fn conversion(ids: &[u64]) -> AuthoringEdit {
	symbol(json!({"op":"convert_to_symbol","layerIds":ids,"name":"共享短剑","origin":[10,0]}))
}

fn positions(editor: &EditorTestUtils) -> Vec<[f64; 2]> {
	let layers = editor.editor.document_snapshot().unwrap().layers;
	let mut origins: Vec<_> = editor
		.active_document()
		.animation
		.instances
		.values()
		.map(|instance| {
			let layer = layers.iter().find(|l| l.id == instance.layer_id.unwrap().to_string()).unwrap();
			assert!(layer.visible && layer.child_ids.is_empty());
			layer.document_bounds.unwrap()[0]
		})
		.collect();
	origins.sort_by(|a, b| a[0].total_cmp(&b[0]));
	origins
}

#[tokio::test]
async fn blank_canvas_to_shared_swords_exposure_marker_and_round_trip() {
	let (mut editor, blade, hilt) = sword().await;
	let initial = editor.editor.document_snapshot().unwrap().layers.iter().map(|l| l.id.clone()).collect::<Vec<_>>();
	let converted = apply(&mut editor, conversion(&[blade, hilt])).await;
	let definition = &converted.definitions[0];
	let id = definition.definition_id.0;
	assert_eq!(definition.name, "共享短剑");
	let layers = editor.editor.document_snapshot().unwrap().layers;
	let source = layers.iter().find(|l| l.id == definition.layer_id.unwrap().to_string()).unwrap();
	assert_eq!(source.child_ids, initial);
	let rig = &editor.active_document().animation.definitions[&definition.definition_id].rig;
	let drawing_order: Vec<_> = rig.slots.iter().map(|slot| slot.attachments[&slot.id].unwrap().to_string()).collect();
	assert_eq!(drawing_order, initial.iter().rev().cloned().collect::<Vec<_>>());
	assert!(!source.visible);
	assert_eq!(positions(&editor), [[0., -80.]]);
	let first = converted.instances[0].instance_id.0;
	let duplicated = apply(&mut editor, symbol(json!({"op":"duplicate_instance","instanceId":first,"transform":{"translation":[150,0]}}))).await;
	assert_eq!(duplicated.definitions[0].instance_count, 2);
	assert_eq!(positions(&editor), [[0., -80.], [150., -80.]]);
	let created = apply(&mut editor, timeline(json!({"op":"create_clip","definitionId":id,"clipId":101,"duration":24000,"name":"挥剑"}))).await;
	assert!(created.instances.iter().all(|i| i.clip_id == Some(ClipId(101))));
	assert_eq!(created.active_clip.as_ref().unwrap().name, "挥剑");
	apply(
		&mut editor,
		timeline(json!({"op":"set_exposure","clipId":101,"exposure":{"slot":"剑身","start":0,"end":24000,"attachment":"剑身"}})),
	)
	.await;
	let marked = apply(&mut editor, timeline(json!({"op":"create_marker","clipId":101,"marker":{"time":12000,"name":"sword_pass"}}))).await;
	let clip = marked.active_clip.unwrap();
	assert_eq!(clip.markers[0].name, "sword_pass");
	assert_eq!(clip.slots.iter().find(|s| s.slot == "剑身").unwrap().exposures[0].end, 24000);
	let edit = EditSymbol {
		document_id: marked.document_id.0.to_string(),
		revision: marked.document_revision,
		request_id: None,
		operation: serde_json::from_value(json!({"op":"editDefinition","definitionId":id.to_string(),"edits":[{"layerId":blade.to_string(),"transform":{"translate":[0,-20]}}]})).unwrap(),
	};
	editor.editor.edit_symbol(&edit).unwrap();
	editor.eval_graph_until_finished().await.unwrap();
	let expected = [[0., -100.], [150., -100.]];
	assert_eq!(positions(&editor), expected);
	editor.handle_message(DocumentMessage::Undo).await;
	assert_eq!(positions(&editor), [[0., -80.], [150., -80.]]);
	editor.handle_message(DocumentMessage::Redo).await;
	assert_eq!(positions(&editor), expected);
	let json = editor.active_document().serialize_document();
	let gdd = editor
		.dispatch(DocumentMessage::SaveDocumentAs)
		.into_iter()
		.find_map(|message| match message {
			FrontendMessage::TriggerSaveDocument { content, .. } => Some(content.to_vec()),
			_ => None,
		})
		.unwrap();
	for open in [
		PortfolioMessage::OpenDocumentFile {
			document_name: None,
			document_path: None,
			content: gdd,
			fresh_identity: true,
		},
		PortfolioMessage::OpenLegacyDocumentFile {
			document_name: None,
			document_path: None,
			document_serialized_content: json,
		},
	] {
		let mut reopened = EditorTestUtils::create();
		reopened.dispatch(open);
		reopened.eval_graph_until_finished().await.unwrap();
		assert_eq!(reopened.active_document().animation, editor.active_document().animation);
		assert_eq!(positions(&reopened), expected);
	}
}

#[tokio::test]
async fn single_path_placement_replay_locks_and_cycle_rejection() {
	let (mut editor, blade, _) = sword().await;
	let mut commit = request(&editor, conversion(&[blade]));
	editor.dispatch(AnimationMessage::SetScrubbing { scrubbing: true });
	assert_eq!(editor.editor.commit_symbol(&commit).unwrap_err().code(), "Busy");
	editor.dispatch(AnimationMessage::SetScrubbing { scrubbing: false });
	editor.dispatch(NodeGraphMessage::SelectedNodesSet { nodes: vec![] });
	assert!(editor.editor.commit_symbol(&commit).is_err());
	editor.dispatch(NodeGraphMessage::SelectedNodesSet { nodes: vec![NodeId(blade)] });
	commit.transaction.request_id = Some("one-gesture".into());
	editor.editor.commit_symbol(&commit).unwrap();
	assert!(editor.editor.commit_symbol(&commit).unwrap().1.replayed);
	commit.transaction.request_id = None;
	assert_eq!(editor.editor.commit_symbol(&commit).unwrap_err().code(), "StaleDocument");
	let panel = snapshot(&editor);
	let def = &panel.definitions[0];
	let place = |parent: Option<u64>| symbol(json!({"op":"place_instance","definitionId":def.definition_id.0,"parentLayerId":parent,"transform":{"translation":[40,0]}}));
	assert_eq!(editor.editor.commit_symbol(&request(&editor, place(def.layer_id))).unwrap_err().code(), "ReferenceCycle");
	assert_eq!(snapshot(&editor).document_revision, panel.document_revision);
	apply(&mut editor, place(None)).await;
	assert_eq!(positions(&editor), [[5., -80.], [45., -80.]]);
}

#[tokio::test]
async fn sorted_markers_exact_spans_and_guarded_deletions() {
	let (mut editor, blade, _) = sword().await;
	let converted = apply(&mut editor, conversion(&[blade])).await;
	let id = converted.definitions[0].definition_id.0;
	let new_clip = json!({"op":"create_clip","definitionId":id,"clipId":101,"duration":100,"name":"起手"});
	apply(&mut editor, timeline(new_clip.clone())).await;
	apply(&mut editor, timeline(json!({"op":"create_slot","definitionId":id,"slot":"残影","joint":null}))).await;
	for time in [90, 10, 10] {
		apply(&mut editor, timeline(json!({"op":"create_marker","clipId":101,"marker":{"time":time,"name":"同名"}}))).await;
	}
	let markers = snapshot(&editor).active_clip.unwrap().markers;
	assert_eq!(markers[0].source_index, Some(1));
	apply(&mut editor, timeline(json!({"op":"delete_marker","clipId":101,"sourceIndex":markers[0].source_index}))).await;
	let exposure = |start, end| json!({"op":"set_exposure","clipId":101,"exposure":{"slot":"残影","start":start,"end":end,"attachment":null}});
	let remove = |start, end| json!({"op":"remove_exposure","clipId":101,"slot":"残影","start":start,"end":end});
	apply(&mut editor, timeline(exposure(0, 100))).await;
	apply(&mut editor, timeline(exposure(25, 75))).await;
	let clip = &editor.active_document().animation.clips[&ClipId(101)];
	assert_eq!(clip.timeline.markers.iter().map(|m| m.time).collect::<Vec<_>>(), [90, 10]);
	assert_eq!(clip.timeline.exposures.len(), 3);
	let delete = json!({"op":"delete_slot","definitionId":id,"slot":"残影"});
	for invalid in [
		new_clip,
		delete.clone(),
		exposure(90, 101),
		remove(0, 100),
		json!({"op":"create_slot","definitionId":id,"slot":"残影"}),
		json!({"op":"create_slot","definitionId":id,"slot":"空","joint":"missing"}),
		json!({"op":"delete_marker","clipId":101,"sourceIndex":2}),
		json!({"op":"create_marker","clipId":101,"marker":{"time":101,"name":"late"}}),
	] {
		let edit = request(&editor, timeline(invalid));
		assert!(editor.editor.commit_timeline(&edit).is_err());
		assert_eq!(snapshot(&editor).document_revision, edit.transaction.revision);
	}
	for (start, end) in [(0, 25), (25, 75), (75, 100)] {
		apply(&mut editor, timeline(remove(start, end))).await;
	}
	apply(&mut editor, timeline(delete)).await;
	let deleted = apply(&mut editor, timeline(json!({"op":"delete_clip","clipId":101}))).await;
	assert!(deleted.active_clip.is_none() && deleted.instances[0].clip_id.is_none());
}

#[tokio::test]
async fn transformed_group_stays_in_place_and_duplicate_inherits_clip_and_opacity() {
	let (mut editor, art) = super::authoring::tests::artwork().await;
	let group = art.refs["group"].parse().unwrap();
	let batch = serde_json::from_value(json!({"documentId":art.document_id,"revision":art.revision,"operations":[
		{"op":"editLayers","edits":[{"layerId":art.refs["group"],"transform":{"translate":[20,35]}}]}
	]}))
	.unwrap();
	editor.editor.apply_document_batch(&batch).unwrap();
	editor.eval_graph_until_finished().await.unwrap();
	editor.dispatch(NodeGraphMessage::SelectedNodesSet { nodes: vec![NodeId(group)] });
	editor.dispatch(AnimationMessage::SubscribeView);
	let converted = apply(&mut editor, conversion(&[group])).await;
	assert_eq!(positions(&editor), [[20., 33.]]);
	let id = converted.definitions[0].definition_id.0;
	let instance = converted.instances[0].instance_id;
	let clip = apply(&mut editor, timeline(json!({"op":"create_clip","definitionId":id,"clipId":101,"duration":100,"name":"挥剑"}))).await;
	let edit = EditSymbol {
		document_id: clip.document_id.0.to_string(),
		revision: clip.document_revision,
		request_id: None,
		operation: serde_json::from_value(json!({"op":"editInstance","instanceId":instance.0.to_string(),"opacity":0.6})).unwrap(),
	};
	editor.editor.edit_symbol(&edit).unwrap();
	editor.eval_graph_until_finished().await.unwrap();
	let duplicated = apply(
		&mut editor,
		symbol(json!({"op":"duplicate_instance","instanceId":instance.0,"transform":{"translation":[100,0],"scale":[2,1]}})),
	)
	.await;
	assert_eq!(positions(&editor), [[20., 33.], [130., 33.]]);
	assert!(duplicated.instances.iter().all(|i| i.opacity == Some(0.6) && i.clip_id == Some(ClipId(101))));
	let group = editor.editor.document_snapshot().unwrap().layers.into_iter().find(|l| l.id == art.refs["group"]).unwrap();
	assert_eq!(group.name, "character");
	assert_eq!(group.child_ids.len(), 2);
}

#[tokio::test]
async fn slot_joint_and_second_clip_use_the_correct_definition_and_lock() {
	let (mut editor, blade, _) = sword().await;
	let converted = apply(&mut editor, conversion(&[blade])).await;
	let id = converted.definitions[0].definition_id.0;
	let clip = |clip_id| timeline(json!({"op":"create_clip","definitionId":id,"clipId":clip_id,"duration":100,"name":"挥剑"}));
	apply(&mut editor, clip(101)).await;
	let stale = request(&editor, clip(102));
	let other = apply(&mut editor, clip(102)).await;
	assert_eq!(other.active_clip.unwrap().clip_id, ClipId(102));
	assert_eq!(other.instances[0].clip_id, Some(ClipId(101)));
	assert_eq!(editor.editor.commit_timeline(&stale).unwrap_err().code(), "StaleDocument");
	apply(
		&mut editor,
		serde_json::from_value(json!({"domain":"rig","definitionId":id,"operation":{"op":"create_joint","joint":{"id":"腕"}}})).unwrap(),
	)
	.await;
	let slot = timeline(json!({"op":"create_slot","definitionId":id,"slot":"剑穗","joint":"腕"}));
	let commit = request(&editor, slot.clone());
	editor.dispatch(AnimationMessage::EnableLivePreview);
	assert_eq!(editor.editor.commit_timeline(&commit).unwrap_err().code(), "Busy");
	editor.dispatch(AnimationMessage::DisableLivePreview);
	let panel = apply(&mut editor, slot).await;
	let track = panel.active_clip.unwrap().slots.into_iter().find(|s| s.slot == "剑穗").unwrap();
	assert_eq!(track.joint.as_deref(), Some("腕"));
}
