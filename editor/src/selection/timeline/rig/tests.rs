use super::*;
use crate::messages::animation::contract::authoring::AuthoringCommit;
use crate::messages::animation::panel::AnimationPanelState;
use crate::messages::input_mapper::utility_types::pointer::{EditorPointerState, MouseKeys};
use crate::messages::portfolio::document::overlays::document_view::DocumentView;
use crate::messages::prelude::*;
use crate::messages::tool::utility_types::ToolType;
use crate::selection::timeline::SampleTimeline;
use crate::test_utils::EditorTestUtils;
use glam::DVec2;
use serde_json::{Value, json};

fn panel(messages: Vec<FrontendMessage>) -> AnimationPanelState {
	messages
		.into_iter()
		.rev()
		.find_map(|m| match m {
			FrontendMessage::UpdateAnimationPanel { state } => Some(*state),
			_ => None,
		})
		.expect("panel update")
}

fn request(snapshot: &AnimationPanelState, operation: Value) -> AuthoringCommit {
	AuthoringCommit {
		transaction: snapshot.authoring_header().unwrap(),
		edit: AuthoringEdit::Rig {
			definition_id: DefinitionId(1),
			operation: serde_json::from_value(operation).unwrap(),
		},
	}
}

fn dispatch(editor: &mut EditorTestUtils, snapshot: &AnimationPanelState, operation: Value) -> AnimationPanelState {
	let commit = Box::new(request(snapshot, operation));
	let next = panel(editor.dispatch(AnimationMessage::CommitRig { commit }));
	assert_ne!(next.document_revision, snapshot.document_revision);
	next
}

fn ik() -> Value {
	json!({"root":"上臂","mid":"前臂","tip":"手腕","target":{"x":"aimX","y":"aimY"},"clockwise":true,"weight":1.})
}

async fn chain() -> (EditorTestUtils, AnimationPanelState) {
	let mut editor = EditorTestUtils::create();
	editor.new_document().await;
	let mut snapshot = panel(editor.dispatch(AnimationMessage::SubscribeView));
	assert!(snapshot.definitions.is_empty());
	for (id, parent, x) in [("根骨", None, 0), ("上臂", Some("根骨"), 20), ("前臂", Some("上臂"), 50), ("手腕", Some("前臂"), 40)] {
		snapshot = dispatch(&mut editor, &snapshot, json!({"op":"create_joint","joint":{"id":id,"parent":parent,"rest":{"translation":[x,0]}}}));
		if parent.is_none() {
			editor.handle_message(DocumentMessage::Undo).await;
			assert_eq!(editor.active_document().animation, Animation::default());
			editor.handle_message(DocumentMessage::Redo).await;
			assert_eq!(editor.editor.read_timeline().unwrap().revision, snapshot.document_revision);
		}
	}
	(editor, snapshot)
}

#[tokio::test]
async fn blank_canvas_to_ik_drag_undo_redo_and_both_project_formats() {
	let (mut editor, snapshot) = chain().await;
	let snapshot = dispatch(
		&mut editor,
		&snapshot,
		json!({"op":"create_socket","name":"剑尖","binding":{"kind":"transform","joint":"手腕","local":{"translation":[25,0]}}}),
	);
	let snapshot = dispatch(&mut editor, &snapshot, json!({"op":"create_ik","chain":ik(),"targetLocal":[110,0]}));
	assert!(snapshot.authoring_rig().unwrap().1.sockets.contains("剑尖"));
	let before = editor.active_document().animation.clone();
	editor.set_viewport_size(DVec2::ZERO, DVec2::new(800., 600.)).await;
	editor.select_tool(ToolType::Select).await;
	let viewport = editor.editor.dispatcher.message_handlers.viewport_message_handler;
	let matrix = DocumentView::of(editor.active_document(), &viewport).document_to_viewport;
	let from = matrix.transform_point2(DVec2::new(110., 0.));
	let to = matrix.transform_point2(DVec2::new(75., 35.));
	editor.move_mouse(from.x, from.y, Default::default(), Default::default()).await;
	editor.left_mousedown(from.x, from.y, Default::default()).await;
	assert!(editor.editor.animation_handler().is_rig_dragging(Some(snapshot.document_id)));
	editor.move_mouse(to.x, to.y, Default::default(), MouseKeys::LEFT).await;
	editor.mouseup(EditorPointerState::from_keys_and_editor_position(0, to), Default::default()).await;
	let posed = editor.active_document().animation.clone();
	assert_eq!(posed.instances[&InstanceId(1)].overrides.parameters["aimY"], ParameterValue::Scalar(35.));
	assert_eq!(posed.clips[&ClipId(1)].timeline.channels.len(), 2);
	let poses = editor
		.editor
		.sample_timeline(&SampleTimeline {
			instance_id: InstanceId(1),
			tick: Some(0),
			looping: false,
			parameters: Default::default(),
			clocks: Default::default(),
			rigs: Default::default(),
		})
		.unwrap();
	let wrist = poses[0].joints["手腕"].world;
	assert!(wrist.translation.distance(DVec2::new(75., 35.)) < 1e-6);
	assert!(poses[0].joints["剑尖"].world.translation.distance(wrist.transform_point2(DVec2::new(25., 0.))) < 1e-6);
	editor.handle_message(DocumentMessage::Undo).await;
	assert_eq!(editor.active_document().animation, before);
	editor.handle_message(DocumentMessage::Redo).await;
	assert_eq!(editor.active_document().animation, posed);
	round_trip(&mut editor);
}

fn round_trip(editor: &mut EditorTestUtils) -> Vec<u8> {
	let json = editor.active_document().serialize_document();
	let saved = editor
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
			content: saved.clone(),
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
		assert_eq!(reopened.active_document().animation, editor.active_document().animation);
		let doc = reopened.active_document();
		doc.validate_attachment_layers(&doc.animation).unwrap();
		skin::validate_sources(&doc.animation, &doc.network_interface).unwrap();
	}
	saved
}

#[tokio::test]
async fn invalid_edits_never_enter_history_or_corrupt_references() {
	let (mut editor, snapshot) = chain().await;
	for operation in [
		json!({"op":"connect_joint","joint":"根骨","parent":"手腕"}),
		json!({"op":"rename_joint","joint":"上臂","name":"前臂"}),
		json!({"op":"rename_joint","joint":"上臂","name":" X"}),
		json!({"op":"create_joint","joint":{"id":"\n"}}),
		json!({"op":"delete_joint","joint":"前臂"}),
		json!({"op":"create_socket","name":"上臂","binding":{"kind":"transform","joint":"根骨","local":{}}}),
		json!({"op":"create_ik","chain":{"root":"根骨","mid":"前臂","tip":"手腕","clockwise":false,"target":{"x":"x","y":"y"}},"targetLocal":[0,0]}),
		json!({"op":"set_rest_pose","joint":"前臂","rest":{"scale":[0,1]}}),
	] {
		assert!(editor.editor.commit_rig(&request(&snapshot, operation)).is_err());
		assert_eq!(editor.editor.read_timeline().unwrap().revision, snapshot.document_revision);
	}
	let mut stale = request(&snapshot, json!({"op":"set_rest_pose","joint":"手腕","rest":{"translation":[42,1]}}));
	stale.transaction.request_id = Some("pose".into());
	let (_, result) = editor.editor.commit_rig(&stale).unwrap();
	assert!(editor.editor.commit_rig(&stale).unwrap().1.replayed);
	stale.transaction.request_id = None;
	assert_eq!(editor.editor.commit_rig(&stale).unwrap_err().code(), "StaleDocument");
	editor.dispatch(AnimationMessage::CommitRig { commit: Box::new(stale) });
	assert_eq!(editor.editor.read_timeline().unwrap().revision, result.revision);
	editor.handle_message(DocumentMessage::Undo).await;
	assert_eq!(editor.editor.read_timeline().unwrap().revision, snapshot.document_revision);
	editor.handle_message(DocumentMessage::Undo).await;
	assert_eq!(editor.active_document().animation.definitions[&DefinitionId(1)].rig.joints.len(), 3);
}

#[tokio::test]
async fn rig_lifecycle_preserves_the_chain_and_rewrites_names() {
	let (mut editor, mut snapshot) = chain().await;
	let mut edited = ik();
	edited["clockwise"] = json!(false);
	edited["weight"] = json!(0.4);
	for operation in [
		json!({"op":"connect_joint","joint":"上臂","parent":null}),
		json!({"op":"connect_joint","joint":"上臂","parent":"根骨"}),
		json!({"op":"create_ik","chain":ik(),"targetLocal":[110,0]}),
		json!({"op":"edit_ik","tip":"手腕","chain":edited,"targetLocal":[77,22]}),
		json!({"op":"create_socket","name":"tip","binding":{"kind":"transform","joint":"根骨","local":{}}}),
		json!({"op":"edit_socket","name":"tip","binding":{"kind":"transform","joint":"手腕","local":{"translation":[5,1]}}}),
		json!({"op":"rename_joint","joint":"手腕","name":"wrist"}),
	] {
		snapshot = dispatch(&mut editor, &snapshot, operation);
	}
	let rig = snapshot.authoring_rig().unwrap().1;
	assert_eq!(rig.ik[0].tip, "wrist");
	assert!(!rig.ik[0].clockwise);
	assert_eq!(rig.ik[0].weight, 0.4);
	assert_eq!(rig.parameters["aimY"].default_value(), ParameterValue::Scalar(22.));
	assert_eq!(rig.joints.last().unwrap().parent.as_deref(), Some("wrist"));
	for operation in [
		json!({"op":"delete_socket","name":"tip"}),
		json!({"op":"delete_ik","tip":"wrist"}),
		json!({"op":"delete_joint","joint":"wrist"}),
	] {
		snapshot = dispatch(&mut editor, &snapshot, operation);
	}
	assert_eq!(snapshot.authoring_rig().unwrap().1.joints.len(), 3);
}

#[tokio::test]
async fn unclipped_surface_binding_validates_real_source_and_rebinds_in_storage_order() {
	let (mut editor, created) = super::super::authoring::tests::artwork().await;
	let layer = created.refs["art"].parse::<u64>().unwrap();
	let definition = serde_json::from_value(json!({"documentId":created.document_id,"revision":created.revision,
		"operation":{"op":"createDefinition","layerId":created.refs["group"]}}))
	.unwrap();
	let (_, symbol) = editor.editor.edit_symbol(&definition).unwrap();
	editor.eval_graph_until_finished().await.unwrap();
	let id = DefinitionId(symbol.refs["definitionId"].parse().unwrap());
	let rig = json!({
		"joints":[{"id":"unused"},{"id":"hand","parent":"arm","rest":{"translation":[6,0]}},{"id":"arm"}],
		"slots":[{"id":"cloth","joint":"arm","attachments":{"sleeve":layer},"defaultAttachment":"sleeve","deformations":{"sleeve":{"pointCount":3,"skin":{
			"inverseBind":[[1,0,0,1,0,0],[1,0,0,1,-6,0],[1,0,0,1,0,0]],
			"bend":{"joints":[2,1],"from":[0,0],"to":[6,0]}
		}}}}]
	});
	let setup = serde_json::from_value(json!({"documentId":symbol.document_id,"revision":symbol.revision,
		"operations":[{"op":"setRig","definitionId":id,"rig":rig}]}))
	.unwrap();
	editor.editor.edit_timeline(&setup).unwrap();
	let document_id = editor.editor.active_document().unwrap().0;
	let mut snapshot = panel(editor.dispatch(AnimationMessage::EnterSymbolEdit {
		document_id,
		path: crate::messages::animation::view::SymbolEditPath {
			definition_id: id,
			instance_path: vec![],
		},
	}));
	let commit = |snapshot: &AnimationPanelState, op| AuthoringCommit {
		transaction: snapshot.authoring_header().unwrap(),
		edit: AuthoringEdit::Rig {
			definition_id: id,
			operation: serde_json::from_value(op).unwrap(),
		},
	};
	let socket = |segment| json!({"op":"create_socket","name":"袖口","binding":{"kind":"surface","binding":{"slot":"cloth","attachment":"sleeve"},"path":0,"contour":0,"segment":segment,"t":0.25}});
	assert!(editor.editor.commit_rig(&commit(&snapshot, socket(99))).is_err());
	assert!(editor.editor.commit_rig(&commit(&snapshot, json!({"op":"delete_joint","joint":"hand"}))).is_err());
	for op in [
		socket(0),
		json!({"op":"set_rest_pose","joint":"arm","rest":{"translation":[3,0]}}),
		json!({"op":"delete_joint","joint":"unused"}),
	] {
		let (messages, _) = editor.editor.commit_rig(&commit(&snapshot, op)).unwrap();
		snapshot = panel(messages);
		assert!(snapshot.active_clip.is_none());
	}
	let rig = &editor.active_document().animation.definitions[&id].rig;
	assert_eq!(rig.sockets["袖口"].as_ref().unwrap().t, 0.25);
	let skin = rig.slots[0].deformations["sleeve"].skin.as_ref().unwrap();
	assert_eq!(skin.inverse_bind.len(), 3);
	assert_eq!(skin.inverse_bind[0][4], -9.);
	assert_eq!(skin.bend.unwrap().joints, [1, 0]);
	assert_eq!(snapshot.authoring_rig().unwrap().1.socket_bindings.len(), 1);

	// Sample a temporary placement without adding a clip to the user's definition.
	let mut animation = editor.active_document().animation.clone();
	let definition = animation.definitions[&id].clone();
	bootstrap(&mut animation, id);
	animation.definitions.insert(id, definition);
	let request = SampleTimeline {
		instance_id: InstanceId(1),
		tick: Some(0),
		looping: false,
		parameters: Default::default(),
		clocks: Default::default(),
		rigs: Default::default(),
	};
	let poses = super::super::evaluate_timeline(&animation, &editor.active_document().network_interface, &request, crate::messages::animation::PlaybackPosition::ZERO).unwrap();
	let pose = &poses[0];
	let contour = &pose.slots[0].contours[0];
	assert!(contour.segments.len() > 3);
	let quarter = pose.slots[0].points[contour.segments[1][0] as usize];
	assert!(pose.joints["袖口"].world.translation.distance(quarter) < 1e-8);
	round_trip(&mut editor);
}

#[tokio::test]
async fn drawn_sleeve_bind_paint_ik_and_round_trip() {
	use crate::messages::animation::contract::authoring::{AttachmentRef, Influence, SkinEdit, WeightPool, WeightRow};
	let (mut editor, snapshot) = chain().await;
	let snapshot = dispatch(&mut editor, &snapshot, json!({"op":"create_ik","chain":ik(),"targetLocal":[110,0]}));
	let draw = serde_json::from_value(json!({"documentId":snapshot.document_id.0.to_string(),"revision":snapshot.document_revision,"shapes":[{
		"name":"袖子","fill":"#2299ff","geometry":{"type":"path","closed":true,"start":[20,-6],"segments":[
			{"type":"line","to":[70,-6]}, {"type":"line","to":[110,-4]},
			{"type":"cubic","control1":[114,-3],"control2":[114,3],"to":[110,4]},
			{"type":"line","to":[70,6]},{"type":"line","to":[20,6]}]}
	}]}))
	.unwrap();
	editor.editor.create_shapes(&draw).unwrap();
	editor.eval_graph_until_finished().await.unwrap();
	let layer_id = editor.get_selected_layer().await.unwrap().to_node().0;
	let make = |panel: &AnimationPanelState, operation| AuthoringCommit {
		transaction: panel.authoring_header().unwrap(),
		edit: AuthoringEdit::Skin {
			definition_id: DefinitionId(1),
			binding: AttachmentRef {
				slot: "衣袖".into(),
				attachment: "蓝".into(),
			},
			operation,
		},
	};
	let submit = |editor: &mut EditorTestUtils, p: &AnimationPanelState, op| {
		let commit = Box::new(make(p, op));
		let messages = editor.dispatch(AnimationMessage::CommitRig { commit });
		for m in &messages {
			if let FrontendMessage::DisplayDialog { .. } = m {
				panic!("{m:?}");
			}
		}
		let next = panel(messages);
		assert_ne!(p.document_revision, next.document_revision);
		next
	};
	let initial = panel(editor.dispatch(AnimationMessage::SubscribeView));
	let before = editor.active_document().animation.clone();
	let bind = SkinEdit::BindLayer { layer_id, make_default: true };
	let bound = submit(&mut editor, &initial, bind.clone());
	editor.eval_graph_until_finished().await.unwrap();
	let bound_animation = editor.active_document().animation.clone();
	editor.active_document().validate_attachment_layers(&bound_animation).unwrap();
	let slot = &bound_animation.definitions[&DefinitionId(1)].rig.slots[0];
	assert_eq!(slot.default_attachment.as_deref(), Some("蓝"));
	assert_eq!(slot.attachments["蓝"], Some(layer_id));
	editor.handle_message(DocumentMessage::Undo).await;
	assert_eq!(editor.active_document().animation, before);
	assert_eq!(editor.active_document().metadata().all_layers().count(), 1);
	editor.handle_message(DocumentMessage::Redo).await;
	assert_eq!(editor.active_document().animation, bound_animation);
	assert_eq!(editor.editor.read_timeline().unwrap().revision, bound.document_revision);
	assert_eq!(editor.editor.commit_skin(&make(&initial, bind)).unwrap_err().code(), "StaleDocument");
	let auto = SkinEdit::AutoSkin {
		joints: vec!["前臂".into(), "上臂".into()],
	};
	let skinned = submit(&mut editor, &bound, auto);
	let canvas = |skin| AnimationMessage::RequestRigCanvas {
		document_id: snapshot.document_id,
		key: 123,
		center: [400., 300.],
		path: vec![InstanceId(1)],
		skin: Some(skin),
	};
	use crate::messages::animation::panel::SkinRequest;
	let weights = panel(editor.dispatch(canvas(SkinRequest::Weights(AttachmentRef {
		slot: "衣袖".into(),
		attachment: "蓝".into(),
	}))))
	.skin_canvas
	.unwrap();
	let skin_state = editor.active_document().animation.clone();
	let skin = &skin_state.definitions[&DefinitionId(1)].rig.slots[0].deformations["蓝"].skin.as_ref().unwrap();
	let mesh = skin.mesh.as_ref().unwrap();
	assert_eq!(skin.weights.len(), 8);
	assert_eq!(weights.point_weights, skin.weights);
	assert_eq!(weights.mesh_weights, mesh.weights);
	assert_eq!(weights.vertices, mesh.vertices);
	assert_eq!(weights.faces, mesh.triangles[0]);
	assert_eq!(weights.contours[0].first(), weights.contours[0].last());
	assert!(mesh.vertices.len() > 8 && !mesh.triangles[0].is_empty());
	for row in skin.weights.iter().chain(&mesh.weights) {
		assert!(row.iter().all(|i| matches!(i.joint, 1 | 2) && (0.0..=1.).contains(&i.weight)));
		assert!((row.iter().map(|i| i.weight).sum::<f64>() - 1.).abs() < 1e-12);
	}
	let stroke = |pool, end| SkinEdit::SetWeights {
		pool,
		rows: [1, end]
			.map(|index| WeightRow {
				index,
				influences: vec![Influence { joint: 1, weight: 0.4 }, Influence { joint: 2, weight: 0.6 }],
			})
			.into(),
	};
	assert!(editor.editor.commit_skin(&make(&skinned, stroke(WeightPool::ControlPoint, 500))).is_err());
	assert_eq!(editor.active_document().animation, skin_state);
	// Paint both sides of the elbow and a handle on the cuff. The latter
	// exercises a transient curve crossing while the IK target is moving.
	let mut brush = stroke(WeightPool::ControlPoint, 6);
	if let SkinEdit::SetWeights { rows, .. } = &mut brush {
		assert_eq!(weights.points[4], [70., 6.]);
		rows.push(WeightRow {
			index: 4,
			influences: rows[0].influences.clone(),
		});
	}
	let painted = submit(&mut editor, &skinned, brush);
	let painted_state = editor.active_document().animation.clone();
	editor.handle_message(DocumentMessage::Undo).await;
	assert_eq!(editor.active_document().animation, skin_state);
	editor.handle_message(DocumentMessage::Redo).await;
	assert_eq!(editor.active_document().animation, painted_state);
	let _ = submit(&mut editor, &painted, stroke(WeightPool::MeshVertex, 2));
	let final_skin = editor.active_document().animation.definitions[&DefinitionId(1)].rig.slots[0].deformations["蓝"].skin.as_ref().unwrap();
	assert_eq!(final_skin.weights[1], final_skin.mesh.as_ref().unwrap().weights[2]);
	assert_eq!(final_skin.weights[2], skin.weights[2]);

	editor.set_viewport_size(DVec2::ZERO, DVec2::new(800., 600.)).await;
	editor.select_tool(ToolType::Select).await;
	let viewport = editor.editor.dispatcher.message_handlers.viewport_message_handler;
	let matrix = DocumentView::of(editor.active_document(), &viewport).document_to_viewport;
	let from = matrix.transform_point2(DVec2::new(110., 0.));
	let to = matrix.transform_point2(DVec2::new(85., 35.));
	editor.move_mouse(from.x, from.y, Default::default(), Default::default()).await;
	editor.left_mousedown(from.x, from.y, Default::default()).await;
	assert!(editor.editor.animation_handler().is_rig_dragging(Some(snapshot.document_id)));
	let mut previous = weights.contours[0].clone();
	for step in 1..=8 {
		let cursor = from.lerp(to, f64::from(step) / 8.);
		editor.move_mouse(cursor.x, cursor.y, Default::default(), MouseKeys::LEFT).await;
		let preview = panel(editor.dispatch(canvas(SkinRequest::Pose))).skin_canvas.unwrap();
		let outline = &preview.contours[0];
		assert_eq!(outline.first(), outline.last());
		assert!(!preview.faces.is_empty(), "step {step} {outline:?}");
		assert!(preview.vertices.iter().flatten().all(|v| v.is_finite()));
		assert_ne!(&previous, outline);
		previous.clone_from(outline);
	}
	editor.mouseup(EditorPointerState::from_keys_and_editor_position(0, to), Default::default()).await;
	let sample: SampleTimeline = serde_json::from_value(json!({"instanceId":1,"tick":0})).unwrap();
	let poses = editor.editor.sample_timeline(&sample).unwrap();
	assert!(poses[0].joints["手腕"].world.translation.distance(DVec2::new(85., 35.)) < 1e-6);
	let slot = &poses[0].slots[0];
	let contour = &slot.contours[0];
	assert!(contour.closed && slot.points.iter().all(|p| p.is_finite()));
	assert_eq!(contour.segments.last().unwrap().last(), Some(&contour.start));
	assert!(slot.points.iter().any(|p| p.y > 30.));
	let saved = round_trip(&mut editor);
	if let Some(bin) = std::env::var_os("GRAPHITE_SKIN_TEST_BIN") {
		check_rendered_sleeve(&saved, slot, std::path::Path::new(&bin));
	}
}

// Set GRAPHITE_SKIN_TEST_BIN to a directory containing the exporter and the
// standalone animation-render to exercise the actual binary boundary.
fn check_rendered_sleeve(saved: &[u8], slot: &crate::selection::timeline::SlotPose, bin: &std::path::Path) {
	use std::{fs, process::Command};
	let dir = bin.join("skin-acceptance");
	fs::create_dir_all(&dir).unwrap();
	let project = dir.join("sleeve.graphite");
	let asset = dir.join("sleeve.g2da");
	fs::write(&project, saved).unwrap();
	assert!(Command::new(bin.join("graphite-animation-export")).arg(project).arg(&asset).status().unwrap().success());
	assert!(
		Command::new(bin.join("animation-render"))
			.arg(asset)
			.arg("scene")
			.arg(&dir)
			.args(["--end", "1", "--format", "svg"])
			.status()
			.unwrap()
			.success()
	);
	let svg = fs::read_to_string(dir.join("frame-000000.svg")).unwrap();
	let path = svg.split_once(" d=\"").unwrap().1.split('"').next().unwrap();
	let numbers = path
		.split(['M', 'L', 'C', 'Q', 'Z', ' '])
		.filter(|s| !s.is_empty())
		.map(|v| v.parse::<f64>().unwrap())
		.collect::<Vec<_>>();
	let contour = &slot.contours[0];
	let indices = std::iter::once(&contour.start).chain(contour.segments.iter().flatten());
	assert_eq!(numbers.len(), indices.clone().count() * 2);
	let error = indices
		.zip(numbers.chunks_exact(2))
		.map(|(&i, p)| slot.points[i as usize].distance(DVec2::new(p[0], p[1])))
		.fold(0., f64::max);
	println!("G2DA sleeve control polygon maximum error {error:.9} px");
	assert!(error < 0.5);
}

#[tokio::test]
async fn direct_binding_checks_selection_before_moving_and_can_leave_a_slot_blank() {
	use crate::messages::animation::contract::authoring::{AttachmentRef, SkinEdit};
	let (mut editor, snapshot) = chain().await;
	let draw = serde_json::from_value(json!({"documentId":snapshot.document_id.0.to_string(),"revision":snapshot.document_revision,"shapes":[{
		"name":"cloth","fill":"#0099ff","geometry":{"type":"path","closed":true,"start":[0,0],"segments":[{"type":"line","to":[20,0]},{"type":"line","to":[10,6]}]}
	}]}))
	.unwrap();
	editor.editor.create_shapes(&draw).unwrap();
	editor.eval_graph_until_finished().await.unwrap();
	let layer_id = editor.get_selected_layer().await.unwrap().to_node().0;
	let p = panel(editor.dispatch(AnimationMessage::SubscribeView));
	let bind = |layer_id| AuthoringCommit {
		transaction: p.authoring_header().unwrap(),
		edit: AuthoringEdit::Skin {
			definition_id: DefinitionId(1),
			binding: AttachmentRef {
				slot: "cloth".into(),
				attachment: "blue".into(),
			},
			operation: SkinEdit::BindLayer { layer_id, make_default: false },
		},
	};
	assert!(editor.editor.commit_skin(&bind(12345)).is_err());
	assert_eq!(editor.active_document().metadata().all_layers().count(), 1);
	editor.editor.commit_skin(&bind(layer_id)).unwrap();
	let def = &editor.active_document().animation.definitions[&DefinitionId(1)];
	assert!(def.layer_id.is_some());
	assert_eq!(def.rig.slots[0].default_attachment, None);
	assert_eq!(def.rig.slots[0].attachments["blue"], Some(layer_id));
	editor.handle_message(DocumentMessage::Undo).await;
	assert_eq!(editor.editor.read_timeline().unwrap().revision, p.document_revision);
	assert_eq!(editor.active_document().metadata().all_layers().count(), 1);
}
