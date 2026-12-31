use super::{legacy_copy, open_project, save_project};
use crate::messages::animation::AnimationTimeMode;
use crate::selection::timeline::{EditTimeline, MarkerHit, Pose, SampleTimeline};
use crate::test_utils::test_prelude::*;
use document_format::animation::{ClipId, InstanceId};
use serde_json::{Value, json};

const SWING: &[u8] = include_bytes!("../fixtures/swing.graphite");

fn sample(editor: &EditorTestUtils, instance: u64, tick: Option<u64>) -> Vec<Pose> {
	editor
		.editor
		.sample_timeline(&SampleTimeline {
			instance_id: InstanceId(instance),
			tick,
			looping: false,
			parameters: Default::default(),
			clocks: Default::default(),
			rigs: Default::default(),
		})
		.unwrap()
}

fn edit(editor: &mut EditorTestUtils, operations: Value) {
	let snapshot = editor.editor.read_timeline().unwrap();
	let request = EditTimeline {
		document_id: snapshot.document_id,
		revision: snapshot.revision,
		request_id: None,
		operations: serde_json::from_value(operations).unwrap(),
	};
	editor.editor.edit_timeline(&request).unwrap();
}

#[tokio::test]
async fn swing_during_playback_seeks_reverse_and_reopen_matches_the_player() {
	let mut editor = open_project(SWING.to_vec());
	let rows = [
		(11, -1. / 12., "sleeve", 4000.),
		(12, 0., "smear", 5000.),
		(13, 1. / 12., "smear", 0.),
		(14, 1. / 6., "sleeve", 1000.),
		(20, 2. / 3., "sleeve", 1000.),
	];
	editor.dispatch(AnimationMessage::SetAnimationTimeMode {
		animation_time_mode: AnimationTimeMode::FrameBased,
	});
	editor.dispatch(AnimationMessage::EnableLivePreview);
	let mut played = Vec::new();
	for frame in 0..=20 {
		let pose = sample(&editor, 10, None);
		assert_eq!(pose[0].frame, frame);
		if let Some(&(_, angle, art, glow)) = rows.iter().find(|row| row.0 == frame) {
			assert_eq!(pose[0].slots[0].attachment.as_deref(), Some(art));
			assert_eq!(pose[0].joints["arm"].local.rotation, angle);
			assert_eq!(pose[3].tick, glow);
			assert_eq!(pose[3].frame, glow as u64 / 1000);
			assert_eq!(pose[3].path, [InstanceId(20), InstanceId(30), InstanceId(40)]);
			let tip = DVec2::new(2., 3.) + 16. * DVec2::from_angle(angle);
			assert!(pose[2].joints["tip"].world.translation.abs_diff_eq(tip, 1e-12));
			assert_eq!(pose[3].world, pose[2].world);
		}
		played.push(pose);
		editor.dispatch(AnimationMessage::IncrementFrameCounter);
	}
	editor.dispatch(AnimationMessage::DisableLivePreview);
	for frame in [20, 12, 14, 11, 13].into_iter().chain((0..=20).rev()) {
		editor.dispatch(AnimationMessage::SetTick { tick: frame * 1000 });
		assert_eq!(sample(&editor, 10, None), played[frame as usize]);
	}
	let archive = save_project(&mut editor);
	for data in [legacy_copy(&archive).await, archive] {
		let reopened = open_project(data);
		assert_eq!(reopened.active_document().animation, editor.active_document().animation);
		for (index, expected) in played.iter().enumerate() {
			assert_eq!(&sample(&reopened, 10, Some(index as u64 * 1000)), expected);
		}
	}
}

#[tokio::test]
async fn animation_wire_edits_share_the_lock_replay_cache_and_one_undo_step() {
	use crate::messages::animation::request::AnimationRequest;
	let mut editor = open_project(SWING.to_vec());
	editor.dispatch(AnimationMessage::SubscribeView);
	let before = editor.active_document().animation.clone();
	let snapshot = editor.editor.read_timeline().unwrap();
	let args = json!({
		"documentId":snapshot.document_id,"revision":snapshot.revision,"requestId":"redraw-12",
		"operations":[
			{"op":"setOverrides","instanceId":10,"parameters":{"wind":0.25}},
			{"op":"redrawFrame","clipId":101,"tick":12000,"slot":"armArt","attachment":"redrawn"}
		]
	});
	let AnimationRequest::EditTimeline(mut request) = AnimationRequest::parse("edit_timeline", args).unwrap() else { unreachable!() };
	editor.dispatch(DocumentMessage::StartTransaction);
	assert_eq!(editor.editor.edit_timeline(&request).unwrap_err().code(), "Busy");
	editor.dispatch(DocumentMessage::AbortTransaction);
	// Active timeline playhead scrubbing must also reject concurrent MCP writes with Busy without adding undo steps.
	editor.dispatch(AnimationMessage::SetScrubbing { scrubbing: true });
	editor.dispatch(AnimationMessage::SetTick { tick: 13_000 });
	assert_eq!(editor.editor.edit_timeline(&request).unwrap_err().code(), "Busy");
	editor.dispatch(AnimationMessage::SetScrubbing { scrubbing: false });
	let (messages, first) = editor.editor.edit_timeline(&request).unwrap();
	assert!(!first.replayed);
	assert!(messages.iter().any(|message| matches!(message, FrontendMessage::UpdateAnimationView { .. })));
	let (messages, replay) = editor.editor.edit_timeline(&request).unwrap();
	assert!(replay.replayed && messages.is_empty());
	assert_eq!(replay.revision, first.revision);
	request.request_id = Some("fresh".into());
	assert_eq!(editor.editor.edit_timeline(&request).unwrap_err().code(), "StaleDocument");
	editor.handle_message(DocumentMessage::Undo).await;
	assert_eq!(editor.active_document().animation, before);
}

#[tokio::test]
async fn independent_inputs_offset_and_single_frame_undo_survive_both_formats() {
	let mut editor = open_project(SWING.to_vec());
	let left = sample(&editor, 10, Some(12000));
	let right = sample(&editor, 11, Some(12000));
	assert_eq!(left[2].joints["flame"].local.rotation, 0.25);
	assert_eq!(right[2].joints["flame"].local.rotation, 0.5);
	for (time, expected) in [(0., 0.), (6000., 0.125), (12000., 0.25)] {
		let request = serde_json::from_value(json!({"instanceId":10,"tick":12000,"clocks":{"flame":time,"glow":-1}})).unwrap();
		let pose = editor.editor.sample_timeline(&request).unwrap();
		assert_eq!(pose[2].joints["flame"].local.rotation, expected);
		assert_eq!(pose[2].joints["tip"], left[2].joints["tip"]);
		assert_eq!(pose[3].tick, 5999.);
		assert_eq!(sample(&editor, 11, Some(12000)), right);
	}
	let request = serde_json::from_value(json!({"instanceId":10,"tick":7999,"clocks":{"glow":4000}})).unwrap();
	assert_eq!(editor.editor.sample_timeline(&request).unwrap().len(), 3);
	edit(&mut editor, json!([{"op":"setOverrides","instanceId":10,"offsets":[{"path":[20,30,40],"offset":0}]}]));
	let shifted = sample(&editor, 10, Some(12000));
	assert_eq!(shifted[3].tick, 4000.);
	assert_eq!(shifted[..3], left[..3]);
	assert_eq!(sample(&editor, 11, Some(12000)), right);
	let before = editor.active_document().animation.clone();
	edit(&mut editor, json!([{"op":"redrawFrame","clipId":101,"tick":12500,"slot":"armArt","attachment":"redrawn"}]));
	for (tick, name) in [(11999, "sleeve"), (12000, "redrawn"), (12999, "redrawn"), (13000, "smear"), (14000, "sleeve")] {
		assert_eq!(sample(&editor, 10, Some(tick))[0].slots[0].attachment.as_deref(), Some(name));
	}
	editor.handle_message(DocumentMessage::Undo).await;
	assert_eq!(editor.active_document().animation, before);
	let archive = save_project(&mut editor);
	for data in [legacy_copy(&archive).await, archive] {
		let reopened = open_project(data);
		assert_eq!(reopened.active_document().animation, before);
		assert_eq!(sample(&reopened, 10, Some(12000)), shifted);
		assert_eq!(sample(&reopened, 11, Some(12000)), right);
	}
}

#[tokio::test]
async fn sub_tick_playback_and_ntsc_redraw_use_the_document_frame_step() {
	let mut editor = open_project(SWING.to_vec());
	editor.dispatch(AnimationMessage::SetFrameIndex { frame: 11.99975 });
	let before = sample(&editor, 10, None);
	assert_eq!(before[0].slots[0].attachment.as_deref(), Some("sleeve"));
	assert!((before[0].tick - 11999.75).abs() < 1e-10);
	assert!((before[0].joints["arm"].local.rotation + 0.25 / 12000.).abs() < 1e-12);
	editor.dispatch(AnimationMessage::SetFrameRate {
		fps: document_format::animation::FrameRate { p: 24000, q: 1001 },
	});
	edit(&mut editor, json!([{"op":"redrawFrame","clipId":101,"tick":12500,"slot":"armArt","attachment":"redrawn"}]));
	for (tick, name) in [(12000, "smear"), (12011, "smear"), (12012, "redrawn"), (13012, "redrawn"), (13013, "smear"), (13999, "smear")] {
		assert_eq!(sample(&editor, 10, Some(tick))[0].slots[0].attachment.as_deref(), Some(name));
	}
	editor.handle_message(DocumentMessage::Undo).await;
	assert_eq!(editor.active_document().animation.timebase.ticks_per_frame(), 1001);
	assert_eq!(sample(&editor, 10, Some(12012))[0].slots[0].attachment.as_deref(), Some("smear"));
}

#[tokio::test]
async fn mapping_endpoints_hold_cubic_and_hidden_frames() {
	let mut editor = open_project(SWING.to_vec());
	let mut sword = serde_json::to_value(&editor.active_document().animation.clips[&ClipId(103)]).unwrap();
	sword["children"][0] = json!({"instance":40,"clip":104,"start":8000,"end":20000,"rate":0.5,"offset":1000,"mode":"once"});
	sword["samplers"] = json!([{"keys":[0,12000],"values":[1,2],"interpolation":"hold"}]);
	sword["channels"]
		.as_array_mut()
		.unwrap()
		.push(json!({"source":{"sampler":0},"target":{"kind":"instance","instance":40,"property":"x"}}));
	let glow = json!({"definitionId":4,"name":"light","duration":6000,
		"samplers":[{"keys":[0,6000],"values":[0,1],"interpolation":"cubic_bezier","handles":[[[0,0],[0,1]]]}],
		"channels":[{"source":{"sampler":0},"target":{"kind":"joint","joint":"spark","property":"rotation"}}],
		"children":[],"exposures":[{"slot":"light","start":0,"end":1000,"attachment":null},{"slot":"light","start":1000,"end":6000,"attachment":"lit"}]});
	let mut rig = serde_json::to_value(&editor.active_document().animation.definitions[&document_format::animation::DefinitionId(4)].rig).unwrap();
	rig["joints"] = json!([{"id":"spark"}]);
	rig["slots"][0]["defaultAttachment"] = json!("lit");
	edit(
		&mut editor,
		json!([{"op":"putClip","clipId":103,"clip":sword},{"op":"putClip","clipId":104,"clip":glow},{"op":"setRig","definitionId":4,"rig":rig}]),
	);
	assert_eq!(sample(&editor, 10, Some(11999))[3].local.translation[0], 1.);
	let at = sample(&editor, 10, Some(12000));
	assert_eq!(at[3].local.translation[0], 2.);
	assert_eq!(at[3].tick, 3000.);
	let end = sample(&editor, 10, Some(19999));
	assert_eq!(end[3].tick, 6000.);
	assert_eq!(end[3].frame, 5);
	assert_eq!(end[3].joints["spark"].local.rotation, 1.);
	assert_eq!(end[3].slots[0].attachment.as_deref(), Some("lit"));
	assert_eq!(sample(&editor, 10, Some(20000)).len(), 3);
	sword["children"][0]["mode"] = json!("fixed");
	sword["children"][0]["offset"] = json!(750);
	edit(&mut editor, json!([{"op":"putClip","clipId":103,"clip":sword}]));
	for tick in [8000, 12000, 19999] {
		let fixed = sample(&editor, 10, Some(tick));
		assert_eq!(fixed[3].tick, 750.);
		assert_eq!(fixed[3].slots[0].attachment, None);
		// Normalized X = t³, so X = 1/8 maps to t = 1/2 and Y = 1/2.
		assert!((fixed[3].joints["spark"].local.rotation - 0.5).abs() < 1e-10);
	}
}

#[tokio::test]
async fn explicit_marker_intervals_are_independent_of_preview_and_lap_count() {
	let mut editor = open_project(SWING.to_vec());
	let pass = MarkerHit { name: "sword_pass", tick: 12000 };
	assert_eq!(editor.editor.timeline_markers(ClipId(101), 11000, 14000, false).unwrap().collect::<Vec<_>>(), [pass]);
	for _ in 0..10 {
		sample(&editor, 10, Some(12000));
		assert_eq!(editor.editor.timeline_markers(ClipId(101), 12000, 12000, true).unwrap().count(), 0);
	}
	edit(
		&mut editor,
		json!([{"op":"putClip","clipId":104,"clip":{"definitionId":4,"name":"seam","duration":10,"markers":[{"time":10,"name":"end"},{"time":0,"name":"start"}]}}]),
	);
	let hits = |from, to| editor.editor.timeline_markers(ClipId(104), from, to, true).unwrap().map(|m| (m.tick, m.name)).collect::<Vec<_>>();
	assert_eq!(hits(9, 20), [(10, "end"), (10, "start"), (20, "end"), (20, "start")]);
	assert_eq!(hits(u64::MAX - 6, u64::MAX), [(u64::MAX - 5, "end"), (u64::MAX - 5, "start")]);
	assert!(hits(20, 10).is_empty());
}

#[tokio::test]
async fn timeline_panel_scrub_redraw_undo_and_shared_symbol_sync() {
	use crate::messages::animation::panel::AnimationPanelState;
	use crate::messages::animation::view::SymbolEditPath;
	use crate::selection::{EditSymbol, WriteOutcome};
	use document_format::animation::DefinitionId;

	let mut editor = open_project(SWING.to_vec());
	let panel_from = |messages: Vec<FrontendMessage>| {
		messages
			.into_iter()
			.rev()
			.find_map(|message| match message {
				FrontendMessage::UpdateAnimationPanel { state } => Some(*state),
				_ => None,
			})
	};

	let panel: AnimationPanelState = panel_from(editor.dispatch(AnimationMessage::SubscribeView)).expect("subscribed panel state");
	let doc_id = panel.document_id;
	let clip = panel.active_clip.as_ref().expect("swing active clip");
	assert_eq!(clip.clip_id, ClipId(101));
	assert_eq!(clip.markers.len(), 1);
	assert_eq!(clip.markers[0].name, "sword_pass");
	assert_eq!(clip.markers[0].time, 12_000);

	// 1. Scrub frames 11 / 12 / 13 / 14 / 20: only UpdateAnimationPlayhead is emitted (no full graph/panel resend),
	//    and both panel nested local-frame math and editor sample_timeline match the acceptance table.
	let rows = [
		(11u64, "sleeve", 4_000.0, 4u64),
		(12, "smear", 5_000.0, 5),
		(13, "smear", 0.0, 0),
		(14, "sleeve", 1_000.0, 1),
		(20, "sleeve", 1_000.0, 1),
	];
	let hand = &clip.children[0];
	let sword = &hand.children[0];
	let glow = &sword.children[0];
	for (frame, expected_art, expected_glow_tick, expected_glow_frame) in rows {
		let tick = frame * 1_000;
		let msgs = editor.dispatch(AnimationMessage::SetTick { tick });
		assert!(
			!msgs
				.iter()
				.any(|m| matches!(m, FrontendMessage::UpdateAnimationView { .. } | FrontendMessage::UpdateAnimationPanel { .. })),
			"scrubbing must stay incremental"
		);
		assert!(msgs.contains(&FrontendMessage::UpdateAnimationPlayhead { document_id: doc_id, tick }));

		// Panel local evaluation
		assert_eq!(clip.slots[0].active_attachment(tick as f64), Some(expected_art));
		let hand_lt = hand.evaluate_local_time(tick as f64, panel.timebase).unwrap();
		let sword_lt = sword.evaluate_local_time(hand_lt.tick, panel.timebase).unwrap();
		let glow_lt = glow.evaluate_local_time(sword_lt.tick, panel.timebase).unwrap();
		assert_eq!(glow_lt.tick, expected_glow_tick);
		assert_eq!(glow_lt.frame, expected_glow_frame);

		// Editor kernel sample agrees
		let pose = sample(&editor, 10, None);
		assert_eq!(pose[0].frame, frame);
		assert_eq!(pose[0].slots[0].attachment.as_deref(), Some(expected_art));
		assert_eq!(pose[3].tick, expected_glow_tick);
		assert_eq!(pose[3].frame, expected_glow_frame);
	}

	// 2. Redraw frame 12 via AnimationMessage::RedrawFrame, verify frame 13 remains "smear", then single Undo restores original.
	let before_animation = editor.active_document().animation.clone();
	let redraw_msgs = editor.dispatch(AnimationMessage::RedrawFrame {
		clip_id: ClipId(101),
		slot: "armArt".into(),
		tick: 12_000,
		attachment: "redrawn".into(),
	});
	let updated_panel = panel_from(redraw_msgs).expect("panel refreshes after redraw");
	let updated_slot = &updated_panel.active_clip.as_ref().unwrap().slots[0];
	assert_eq!(updated_slot.active_attachment(11_000.), Some("sleeve"));
	assert_eq!(updated_slot.active_attachment(12_000.), Some("redrawn"));
	assert_eq!(updated_slot.active_attachment(13_000.), Some("smear"));
	assert_eq!(updated_slot.active_attachment(14_000.), Some("sleeve"));
	assert_eq!(sample(&editor, 10, Some(12_000))[0].slots[0].attachment.as_deref(), Some("redrawn"));
	assert_eq!(sample(&editor, 10, Some(13_000))[0].slots[0].attachment.as_deref(), Some("smear"));

	editor.handle_message(DocumentMessage::Undo).await;
	assert_eq!(editor.active_document().animation, before_animation);
	assert_eq!(sample(&editor, 10, Some(12_000))[0].slots[0].attachment.as_deref(), Some("smear"));

	// 3. Enter/Exit symbol definition editing updates panel state without mutating document history.
	let enter_msgs = editor.dispatch(AnimationMessage::EnterSymbolEdit {
		document_id: doc_id,
		path: SymbolEditPath {
			definition_id: DefinitionId(3),
			instance_path: vec![InstanceId(10), InstanceId(20), InstanceId(30)],
		},
	});
	let sym_panel = panel_from(enter_msgs).expect("panel updates on EnterSymbolEdit");
	assert_eq!(sym_panel.editing.as_ref().unwrap().definition_id, DefinitionId(3));
	assert_eq!(sym_panel.active_clip.as_ref().unwrap().clip_id, ClipId(103));
	// Instance 11 carries parameter override wind=2, surfaced in panel instances list.
	let inst11 = sym_panel.instances.iter().find(|i| i.instance_id == InstanceId(11)).unwrap();
	assert!(inst11.has_overrides());
	assert!(inst11.parameter_overrides.contains_key("wind"));

	let exit_msgs = editor.dispatch(AnimationMessage::ExitSymbolEdit { document_id: doc_id });
	let root_panel = panel_from(exit_msgs).expect("panel updates on ExitSymbolEdit");
	assert!(root_panel.editing.is_none());
	assert_eq!(editor.active_document().animation, before_animation);

	// 4. Shared symbol definition edit syncs both placed instances in viewport & panel state.
	async fn edit_sym(editor: &mut EditorTestUtils, operation: Value) -> WriteOutcome {
		let snapshot = editor.editor.read_symbols().unwrap();
		let request = EditSymbol {
			document_id: snapshot.document_id,
			revision: snapshot.revision,
			request_id: None,
			operation: serde_json::from_value(operation).unwrap(),
		};
		let (_, outcome) = editor.editor.edit_symbol(&request).unwrap();
		editor.eval_graph_until_finished().await.unwrap();
		outcome
	}

	let mut sword_editor = open_project(std::fs::read("../tools/graphite-mcp/examples/animation_sword_sample.graphite").unwrap());
	sword_editor.eval_graph_until_finished().await.unwrap();
	sword_editor.dispatch(AnimationMessage::SubscribeView);
	let layers = sword_editor.editor.document_snapshot().unwrap().layers;
	let find = |name| layers.iter().find(|l| l.name == name).unwrap().id.clone();
	let sword_layer = find("sword");
	let blade_layer = find("blade");
	let created = edit_sym(&mut sword_editor, json!({"op":"createDefinition", "layerId":sword_layer, "origin":[0,120]})).await;
	let def_id = created.refs["definitionId"].clone();
	let left = edit_sym(&mut sword_editor, json!({"op":"placeInstance", "definitionId":def_id, "transform":{"translation":[-400,0]}})).await;
	let right = edit_sym(&mut sword_editor, json!({"op":"placeInstance", "definitionId":def_id, "transform":{"translation":[400,0]}})).await;

	let bounds_of = |ed: &EditorTestUtils| {
		let snap = ed.editor.document_snapshot().unwrap();
		[&left, &right].map(|out| snap.layers.iter().find(|l| l.id == out.created_layer_ids[0]).unwrap().document_bounds.unwrap()[0])
	};
	let before_bounds = bounds_of(&sword_editor);
	edit_sym(
		&mut sword_editor,
		json!({"op":"editDefinition", "definitionId":def_id, "edits":[{"layerId":blade_layer, "transform":{"translate":[0,-20]}}]}),
	)
	.await;
	let after_bounds = bounds_of(&sword_editor);
	assert_eq!(after_bounds[0], [before_bounds[0][0], before_bounds[0][1] - 20.]);
	assert_eq!(after_bounds[1], [before_bounds[1][0], before_bounds[1][1] - 20.]);

	// Root overrides on artwork must update both the graph and the serialized instance.
	use crate::messages::animation::view::InstanceEdit;
	let left_id = InstanceId(left.refs["instanceId"].parse().unwrap());
	let layer_opacity = |editor: &EditorTestUtils| {
		let layers = editor.editor.document_snapshot().unwrap().layers;
		[&left, &right].map(|out| layers.iter().find(|layer| layer.id == out.created_layer_ids[0]).unwrap().opacity.unwrap_or(1.))
	};
	for (edit, expected) in [(InstanceEdit::Opacity(0.35), Some(0.35)), (InstanceEdit::Restore, None)] {
		let document_id = sword_editor.editor.dispatcher.message_handlers.portfolio_message_handler.active_document_id().unwrap();
		sword_editor
			.handle_message(AnimationMessage::EditInstance {
				document_id,
				revision: sword_editor.active_document().current_hash().to_string(),
				path: SymbolEditPath {
					definition_id: DefinitionId(def_id.parse().unwrap()),
					instance_path: vec![left_id],
				},
				edit,
			})
			.await;
		assert_eq!(layer_opacity(&sword_editor), [expected.unwrap_or(1.), 1.]);
		assert_eq!(sword_editor.active_document().animation.instances[&left_id].opacity, expected);
	}
	sword_editor.handle_message(DocumentMessage::Undo).await;
	assert_eq!(layer_opacity(&sword_editor), [0.35, 1.]);
	assert_eq!(sword_editor.active_document().animation.instances[&left_id].opacity, Some(0.35));
}

#[tokio::test]
async fn curve_editor_bezier_preview_commit_subtick_undo_redo_and_gdd_round_trip() {
	use crate::messages::animation::contract::{CubicBezierHandles, CurveEditCommit, CurveEditOperation, CurveEditPreview, CurveEditorMessage, EditTransactionHeader};
	use crate::messages::animation::panel::AnimationPanelState;
	use document_format::animation::{Interpolation, Property, Target};

	let mut editor = open_project(SWING.to_vec());
	let panel_from = |messages: Vec<FrontendMessage>| {
		messages
			.into_iter()
			.rev()
			.find_map(|message| match message {
				FrontendMessage::UpdateAnimationPanel { state } => Some(*state),
				_ => None,
			})
	};

	let initial_panel: AnimationPanelState = panel_from(editor.dispatch(AnimationMessage::SubscribeView)).expect("subscribed panel state");
	let doc_id = initial_panel.document_id;
	let clip = initial_panel.active_clip.as_ref().expect("swing active clip");
	let arm_target = Target::Joint {
		joint: "arm".into(),
		property: Property::Rotation,
	};
	let arm_curve = clip.find_curve(ClipId(101), &arm_target).expect("arm.rotation curve").1;
	assert_eq!(arm_curve.interpolation, Interpolation::Linear);
	assert_eq!(arm_curve.keys, vec![0, 24_000]);
	assert_eq!(arm_curve.values, vec![-1., 1.]);

	let sample_arm = |ed: &EditorTestUtils, tick: u64| sample(ed, 10, Some(tick))[0].joints["arm"].local.rotation;
	// Linear at tick 6,000 (25% of [0, 24,000]) is -0.5.
	assert!((sample_arm(&editor, 6_000) - (-0.5)).abs() < 1e-12);

	let before_animation = editor.active_document().animation.clone();
	let handles = CubicBezierHandles {
		out_tangent: [0.15, 0.85],
		in_tangent: [0.85, 0.15],
	};

	// 1. Live Preview updates viewport/sampling immediately without polluting undo history; CancelPreview restores baseline.
	editor.dispatch(AnimationMessage::CurveEdit {
		message: CurveEditorMessage::Preview(CurveEditPreview {
			document_id: doc_id,
			clip_id: ClipId(101),
			target: arm_target.clone(),
			operation: CurveEditOperation::SetSegmentHandles { segment_index: 0, handles },
		}),
	});
	let preview_rot = sample_arm(&editor, 6_000);
	assert!(preview_rot > -0.2, "Bezier preview at tick 6000 should rise well above linear -0.5, got {preview_rot}");

	editor.dispatch(AnimationMessage::CurveEdit {
		message: CurveEditorMessage::CancelPreview { document_id: doc_id },
	});
	assert_eq!(editor.active_document().animation, before_animation);
	assert!((sample_arm(&editor, 6_000) - (-0.5)).abs() < 1e-12);

	// 2. Preview followed by Commit applies as a single undoable GDD transaction.
	editor.dispatch(AnimationMessage::CurveEdit {
		message: CurveEditorMessage::Preview(CurveEditPreview {
			document_id: doc_id,
			clip_id: ClipId(101),
			target: arm_target.clone(),
			operation: CurveEditOperation::SetSegmentHandles { segment_index: 0, handles },
		}),
	});
	let commit_msgs = editor.dispatch(AnimationMessage::CurveEdit {
		message: CurveEditorMessage::Commit(CurveEditCommit {
			transaction: EditTransactionHeader {
				document_id: doc_id.0.to_string(),
				revision: initial_panel.document_revision.clone(),
				request_id: None,
			},
			clip_id: ClipId(101),
			target: arm_target.clone(),
			operations: vec![CurveEditOperation::SetSegmentHandles { segment_index: 0, handles }],
		}),
	});
	let committed_panel = panel_from(commit_msgs).expect("panel refreshes after curve commit");
	let committed_curve = committed_panel.active_clip.as_ref().unwrap().find_curve(ClipId(101), &arm_target).unwrap().1;
	assert_eq!(committed_curve.interpolation, Interpolation::CubicBezier);
	assert_eq!(committed_curve.handles, vec![handles.to_sampler_pair()]);

	// Sub-tick sampling at live playhead (e.g. tick 6000.5 via SetFrameIndex) matches CurveTrackDetail::evaluate.
	editor.dispatch(AnimationMessage::SetFrameIndex { frame: 6.5 });
	let sub_tick_rot = sample(&editor, 10, None)[0].joints["arm"].local.rotation;
	assert!((sub_tick_rot - committed_curve.evaluate(6_500.)).abs() < 1e-12);
	let committed_animation = editor.active_document().animation.clone();

	// 3. Single Undo restores linear baseline; single Redo restores Bezier curve.
	editor.handle_message(DocumentMessage::Undo).await;
	assert_eq!(editor.active_document().animation, before_animation);
	assert!((sample_arm(&editor, 6_000) - (-0.5)).abs() < 1e-12);

	editor.handle_message(DocumentMessage::Redo).await;
	assert_eq!(editor.active_document().animation, committed_animation);
	assert!((sample_arm(&editor, 6_000) - preview_rot).abs() < 1e-12);

	// 4. Save GDD archive and reopen: curve handles & sub-tick sampling match identically.
	let saved = save_project(&mut editor);
	let mut reopened = open_project(saved);
	assert_eq!(reopened.active_document().animation, committed_animation);
	reopened.dispatch(AnimationMessage::SetFrameIndex { frame: 6.5 });
	let reopened_sub_tick = sample(&reopened, 10, None)[0].joints["arm"].local.rotation;
	assert!((reopened_sub_tick - sub_tick_rot).abs() < 1e-12);
}

#[tokio::test]
async fn artist_workflow_isolates_instance_offsets_and_undo_restores_exact_spans() {
	use crate::messages::animation::view::{InstanceEdit, SymbolEditPath};
	use document_format::animation::DefinitionId;
	let mut editor = open_project(SWING.to_vec());
	let document_id = editor.editor.dispatcher.message_handlers.portfolio_message_handler.active_document_id().unwrap();
	editor.dispatch(AnimationMessage::SetTick { tick: 12_000 });
	let initial = editor.active_document().animation.clone();
	let path = SymbolEditPath {
		definition_id: DefinitionId(4),
		instance_path: vec![InstanceId(10), InstanceId(20), InstanceId(30), InstanceId(40)],
	};
	let apply = |editor: &EditorTestUtils, edit| AnimationMessage::EditInstance {
		document_id,
		revision: editor.active_document().current_hash().to_string(),
		path: path.clone(),
		edit,
	};
	let stale = apply(&editor, InstanceEdit::Offset(777));
	editor.handle_message(apply(&editor, InstanceEdit::Offset(0))).await;
	assert_eq!(sample(&editor, 10, None)[3].tick, 4000.);
	assert_eq!(sample(&editor, 11, None)[3].tick, 5000.);
	let overridden = editor.active_document().animation.clone();
	editor.handle_message(stale).await;
	assert_eq!(editor.active_document().animation, overridden);
	editor.handle_message(apply(&editor, InstanceEdit::Restore)).await;
	assert_eq!(editor.active_document().animation, initial);
	editor.handle_message(DocumentMessage::Undo).await;
	assert_eq!(editor.active_document().animation, overridden);
	editor.handle_message(DocumentMessage::Undo).await;
	assert_eq!(editor.active_document().animation, initial);
	for (start, end) in [(13000, 14000), (12000, 15000)] {
		editor
			.handle_message(AnimationMessage::SetExposure {
				clip_id: ClipId(101),
				slot: "armArt".into(),
				start,
				end,
				attachment: Some("smear".into()),
			})
			.await;
		let spans = &editor.active_document().animation.clips[&ClipId(101)].timeline.exposures;
		assert_eq!(spans.len(), if start == 13000 { 2 } else { 1 });
		assert_eq!(spans.last().unwrap().end, end);
		editor.handle_message(DocumentMessage::Undo).await;
		assert_eq!(editor.active_document().animation, initial);
	}
}

#[tokio::test]
async fn artist_workflow_parent_restores_view_selection_and_original_clip() {
	use crate::messages::animation::view::{AnimationViewOptions, SymbolEditPath};
	use document_format::animation::DefinitionId;
	let mut editor = open_project(SWING.to_vec());
	editor.draw_rect(1., 2., 40., 50.).await;
	let document_id = editor.editor.dispatcher.message_handlers.portfolio_message_handler.active_document_id().unwrap();
	let selection = |editor: &EditorTestUtils| editor.active_document().network_interface.selected_nodes().selected_nodes().copied().collect::<Vec<_>>();
	let original_selection = selection(&editor);
	assert!(!original_selection.is_empty());
	let scene = editor.active_document().document_ptz;
	let clip_id = Some(ClipId(103));
	editor.dispatch(AnimationMessage::SetView {
		document_id,
		options: AnimationViewOptions { clip_id, ..Default::default() },
	});
	let parent = SymbolEditPath {
		definition_id: DefinitionId(1),
		instance_path: vec![InstanceId(10)],
	};
	editor.dispatch(AnimationMessage::EnterSymbolEdit { document_id, path: parent.clone() });
	editor.active_document_mut().document_ptz.pan.x += 53.;
	let parent_ptz = editor.active_document().document_ptz;
	editor.dispatch(AnimationMessage::EnterSymbolEdit {
		document_id,
		path: SymbolEditPath {
			definition_id: DefinitionId(2),
			instance_path: vec![InstanceId(10), InstanceId(20)],
		},
	});
	editor.dispatch(NodeGraphMessage::SelectedNodesSet { nodes: vec![] });
	editor.active_document_mut().document_ptz.pan.y -= 150.;
	assert!(selection(&editor).is_empty());
	editor.dispatch(AnimationMessage::ReturnToParent { document_id });
	assert_eq!(editor.active_document().document_ptz, parent_ptz);
	assert_eq!(selection(&editor), original_selection);
	let options = |editor: &EditorTestUtils| editor.editor.dispatcher.message_handlers.animation_message_handler.view_options(document_id);
	assert_eq!(options(&editor).editing, Some(parent));
	editor.dispatch(AnimationMessage::ReturnToParent { document_id });
	assert_eq!(editor.active_document().document_ptz, scene);
	assert_eq!(options(&editor).clip_id, clip_id);
	assert_eq!(options(&editor).editing, None);
}
