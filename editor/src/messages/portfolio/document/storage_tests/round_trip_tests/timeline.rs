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
