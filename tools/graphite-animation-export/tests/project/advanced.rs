use super::reference::RunSwing;
use super::{Studio, Swing, acceptance, export_binary, fixture, metric::SCALE, pose, public_ids, run_editor_test};
use animation_asset::{AssetCodec, Binary, Value};
use animation_player::{DVec2, Player};
use document_format::animation::ClipId;
use serde_json::json;
use std::{fs, path::PathBuf};

async fn author(studio: &mut Studio) -> Swing {
	let hero = studio
		.create_group(json!([
			{"op":"createShapes","shapes":[
				{"name":"sleeve","clientId":"sleeve","fill":"#0077ff","geometry":{"type":"path","start":[6,0],"closed":true,"segments":[{"type":"line","to":[0,1]},{"type":"line","to":[0,-1]}]}},
				{"name":"smear","clientId":"smear","fill":"#cc2200","geometry":{"type":"path","start":[7,0],"closed":true,"segments":[{"type":"line","to":[0,2]},{"type":"line","to":[0,-2]}]}},
				{"name":"boot","clientId":"boot","fill":"#242424","geometry":{"type":"path","start":[5,0],"closed":true,"segments":[{"type":"line","to":[0,1]},{"type":"line","to":[0,-1]}]}}
			]},
			{"op":"groupLayers","clientId":"group","name":"character","layerIds":["$sleeve","$smear","$boot"]}
		]))
		.await;
	let day = hero.drawing("sleeve");
	let night = hero.drawing("smear");
	let boot = hero.drawing("boot");
	let hand = studio.group("hand", &["glove"]).await;
	let sword = studio.group("sword", &["steel", "fire"]).await;
	let swing = fixture::bind(studio, hero, hand, sword, 2).await;
	let id = swing.definitions[0];
	studio
		.symbol(json!({"op":"editInstance", "instanceId":swing.path[0].to_string(),"transform":{"translation":[0,0]}}))
		.await;
	studio
		.symbol(json!({"op":"editDefinition","definitionId":swing.definitions[2].to_string(),"edits":[{"layerId":swing.steel.to_string(),"transform":{"translate":[1,0]}}]}))
		.await;
	let mut base = json!(studio.editor.read_timeline().unwrap().animation.clips[&ClipId(101)]);
	base["children"][0]["joint"] = json!("wrist");
	base["exposures"] = json!([]);
	let cloth = json!({"pointCount":3,"skin":{
		"inverseBind":[[1,0,0,1,0,0],[1,0,0,1,-6,0],[1,0,0,1,-11,0],[1,0,0,1,0,-6]],
		"weights":[[{"joint":0,"weight":0.25},{"joint":1,"weight":0.75}],[{"joint":0,"weight":1}],[{"joint":0,"weight":1}]]
	}});
	let rig = json!({
		"parameters":{"wind":{"type":"scalar","default":1,"range":[0,2]},"aimX":{"type":"scalar","default":6},"aimY":{"type":"scalar","default":5}},
		"joints":[{"id":"arm"},{"id":"elbow","parent":"arm","rest":{"translation":[6,0]}},
			{"id":"wrist","parent":"elbow","rest":{"translation":[5,0]}},{"id":"leg","rest":{"translation":[0,6]}}],
		"slots":[{"id":"bootArt","joint":"leg","defaultAttachment":"boot","attachments":{"boot":boot}},
			{"id":"armArt","joint":"arm","defaultAttachment":"day","attachments":{"day":day,"night":night},"deformations":{"day":cloth,"night":cloth}}],
		"twoBoneIk":[{"root":"arm","mid":"elbow","tip":"wrist","target":{"x":"aimX","y":"aimY"},"clockwise":true}],
		"skins":{"day":{"armArt":"day"},"night":{"armArt":"night"}},
		"layers":[{"id":"lower","clipId":105,"mask":["leg"],"weight":1},{"id":"upper","clipId":106,"mask":["arm","elbow","wrist"],"weight":0.75}]
	});
	let run = json!({"definitionId":id,"name":"run","duration":8000,
		"samplers":[{"keys":[0,4000,8000],"values":[-0.6,0.6,-0.6],"interpolation":"linear"}],
		"channels":[{"source":{"sampler":0},"target":{"kind":"joint","joint":"leg","property":"rotation"},"scaleBy":"wind"}]});
	let upper = json!({"definitionId":id,"name":"swing","duration":12000,
		"samplers":[{"keys":[0,12000],"values":[-1,1],"interpolation":"linear"}],
		"channels":[{"source":{"sampler":0},"target":{"kind":"joint","joint":"wrist","property":"rotation"},"scaleBy":"wind"},
			{"source":{"parameter":"wind"},"target":{"kind":"joint","joint":"leg","property":"rotation"}}]});
	studio
		.timeline(json!([
			{"op":"setRig","definitionId":id,"rig":rig}, {"op":"putClip","clipId":101,"clip":base},
			{"op":"putClip","clipId":105,"clip":run}, {"op":"putClip","clipId":106,"clip":upper}
		]))
		.await;
	swing
}

#[test]
fn run_and_swing_on_shared_rig() {
	run_editor_test(|| async {
		let mut studio = Studio::new().await;
		let swing = author(&mut studio).await;
		let project = studio.save().await;
		studio.reopen(project).await;
		let project = studio.save().await;
		let bytes = export_binary(&project);
		let player = Player::compile(Binary::decode(&bytes).unwrap()).unwrap();
		public_ids(&studio, &player, &swing);
		// Invalid host inputs must be rejected before touching the playhead or the authored rig.
		let id = swing.actors[0];
		for bad in [json!({"skin":"unknown"}), json!({"ikWeights":{"wrist":1.1}}), json!({"layers":{"upper":{"parameters":{"wind":3}}}})] {
			let request = serde_json::from_value(json!({"instanceId":id,"tick":12000,"rigs":{(id.to_string()):bad}})).unwrap();
			assert!(studio.editor.sample_timeline(&request).is_err());
		}
		let mut samples = Vec::new();
		let mut host = player.instance();
		for (phase, tick) in [11000, 12000, 17000].into_iter().enumerate() {
			let mut tips = [DVec2::ZERO; 2];
			for (swap, skins) in [["day", "night"], ["night", "day"]].into_iter().enumerate() {
				for (i, id) in swing.actors.into_iter().enumerate() {
					let actor = id.to_string();
					let aim = [6. + phase as f64, if i == 0 { 4. } else { -5. }];
					let wind = i as u32 + 1;
					let skin = skins[i];
					let run = phase * 4000 + i * 3000;
					let swing_tick = phase * 3000 + i * 5000;
					let controls = json!({"skin":skin,"layers":{
						"lower":{"tick":run,"looping":true,"parameters":{"wind":0.5}},
						"upper":{"tick":swing_tick,"parameters":{"wind":1.5}}
					}});
					let request = serde_json::from_value(json!({"instanceId":id,"tick":tick,"parameters":{"wind":wind,"aimX":aim[0],"aimY":aim[1]},"rigs":{(actor.clone()):controls}})).unwrap();
					let poses = studio.editor.sample_timeline(&request).unwrap();
					let hero = &poses[0];
					let wrist = &hero.joints["wrist"];
					let leg = hero.joints["leg"].local.rotation;
					assert!(wrist.world.translation.distance(hero.world.transform_point2(aim.into())) < 1e-10);
					assert!((leg - (0.3 - 0.00015 * (run as f64 % 8000. - 4000.).abs())).abs() < 1e-10);
					assert!((wrist.local.rotation - 0.75 * 1.5 * (swing_tick as f64 / 6000. - 1.)).abs() < 1e-10);
					assert_eq!(hero.slots[1].attachment.as_deref(), Some(skin));
					for (name, value) in [("wind", f64::from(wind)), ("aimX", aim[0]), ("aimY", aim[1])] {
						host.set_parameter(&format!("{actor}.{name}"), Value::Scalar(value)).unwrap();
					}
					host.set_rig(&[&actor], &serde_json::from_value(controls.clone()).unwrap()).unwrap();
					let frame = host.sample(&format!("{actor}/101"), tick.into()).unwrap();
					let tip = pose(&frame, id, &swing.path[..2]).transform("tip").unwrap().world.translation;
					if swap == 1 {
						assert_eq!(tip, tips[i]);
					}
					tips[i] = tip;
					assert!(tip.distance(poses[2].joints["tip"].world.translation) * SCALE < 0.5);
					let cloth = pose(&frame, id, &[]).slot("armArt").unwrap();
					assert_eq!(cloth.attachment, Some(skin));
					assert_eq!(cloth.points.len(), 3);
					for point in &hero.slots[1].points {
						assert!(cloth.points.iter().any(|p| p.distance(*point) * SCALE < 0.5));
					}
					samples.push(RunSwing {
						sample: acceptance::observation(&poses, tick, wind, 0, &[]),
						aim,
						controls,
						leg,
						wrist: wrist.local.rotation,
					});
				}
			}
		}
		if let Some(dir) = std::env::var_os("GRAPHITE_SWING_DIR").map(PathBuf::from) {
			fs::write(dir.join("run-swing.graphite"), project).unwrap();
			fs::write(dir.join("run-swing.g2da"), bytes).unwrap();
			fs::write(dir.join("run-swing.json"), serde_json::to_vec(&samples).unwrap()).unwrap();
		}
	});
}

#[test]
fn rig_gizmo_ik_drag_on_run_swing_writes_keyframe_undo_redo_and_matches_player() {
	use document_format::animation::{InstanceId, ParameterValue, Property, Source, Target};
	use graphite_editor::messages::input_mapper::utility_types::pointer::{EditorPointerState, MouseKeys};
	use graphite_editor::messages::prelude::{AnimationMessage, DocumentMessage, InputPreprocessorMessage, ToolMessage, ViewportMessage};
	use graphite_editor::messages::tool::utility_types::ToolType;
	use graphite_editor::selection::timeline::{EditTimeline, SampleTimeline};
	use std::collections::BTreeMap;

	run_editor_test(|| async {
		let mut studio = Studio::new().await;
		let swing = author(&mut studio).await;
		let actor = swing.actors[0];
		let actor_id = InstanceId(actor);

		// Configure an 800x600 viewport (center at (400, 300) with default PTZ),
		// position playhead at tick 12_000, and activate the Select tool.
		studio.editor.handle_message(ViewportMessage::Update {
			x: 0.,
			y: 0.,
			width: 800.,
			height: 600.,
			scale: 1.,
			inset: Default::default(),
		});
		studio.editor.handle_message(AnimationMessage::SetTick { tick: 12_000 });
		studio.editor.handle_message(ToolMessage::ActivateTool { tool_type: ToolType::Select });

		let sample_actor = |studio: &Studio| {
			studio
				.editor
				.sample_timeline(&SampleTimeline {
					instance_id: actor_id,
					tick: Some(12_000),
					looping: false,
					parameters: BTreeMap::new(),
					clocks: BTreeMap::new(),
					rigs: BTreeMap::new(),
				})
				.unwrap()
		};
		let before_poses = sample_actor(&studio);
		let before_wrist = before_poses[0].joints["wrist"].world.translation;
		let before_tip = before_poses[2].joints["tip"].world.translation;

		// With default PTZ (pan=0, zoom=1, tilt=0, flip=false), document_to_viewport translates by viewport center (400, 300).
		let viewport_center = DVec2::new(400.0, 300.0);
		let aim_doc = before_poses[0].world.transform_point2(DVec2::new(6.0, 5.0));
		let aim_vp = aim_doc + viewport_center;

		// Drag the 2-bone IK target to a new swing pose (aim = [8.5, -3.5] in definition-local space).
		let new_aim_local = DVec2::new(8.5, -3.5);
		let new_aim_doc = before_poses[0].world.transform_point2(new_aim_local);
		let new_aim_vp = new_aim_doc + viewport_center;

		let press = EditorPointerState::from_keys_and_editor_position(MouseKeys::LEFT.bits(), aim_vp);
		studio.editor.handle_message(InputPreprocessorMessage::PointerDown {
			editor_mouse_state: press,
			modifier_keys: Default::default(),
		});

		// Concurrent MCP timeline edits must be rejected with Busy while dragging the IK gizmo.
		let snap = studio.editor.read_timeline().unwrap();
		let busy_req: EditTimeline = serde_json::from_value(json!({
			"documentId": snap.document_id,
			"revision": snap.revision,
			"operations": [{"op": "bindInstance", "instanceId": actor, "clipId": 101}]
		}))
		.unwrap();
		assert_eq!(studio.editor.edit_timeline(&busy_req).unwrap_err().code(), "Busy");

		let drag_state = EditorPointerState::from_keys_and_editor_position(MouseKeys::LEFT.bits(), new_aim_vp);
		studio.editor.handle_message(InputPreprocessorMessage::PointerMove {
			editor_mouse_state: drag_state,
			modifier_keys: Default::default(),
			earlier: Vec::new(),
		});
		let preview_poses = sample_actor(&studio);
		assert!(preview_poses[0].joints["wrist"].world.translation.distance(new_aim_doc) < 1e-6);

		// Release commits keyframes at tick 12_000 as a single undo step.
		let release = EditorPointerState::from_keys_and_editor_position(0, new_aim_vp);
		studio.editor.handle_message(InputPreprocessorMessage::PointerUp {
			editor_mouse_state: release,
			modifier_keys: Default::default(),
		});

		let after_poses = sample_actor(&studio);
		let after_wrist = after_poses[0].joints["wrist"].world.translation;
		let after_tip = after_poses[2].joints["tip"].world.translation;
		assert!(after_wrist.distance(new_aim_doc) < 1e-6);
		assert!(after_tip.distance(before_tip) > 1.0, "sword tip should move to the new swing pose");

		// Verify aimX/aimY overrides and arm/elbow rotation keyframes at tick 12_000 were written.
		let anim = &studio.editor.read_timeline().unwrap().animation;
		let overrides = &anim.instances[&actor_id].overrides.parameters;
		assert_eq!(overrides.get("aimX"), Some(&ParameterValue::Scalar(new_aim_local.x)));
		assert_eq!(overrides.get("aimY"), Some(&ParameterValue::Scalar(new_aim_local.y)));
		let clip = &anim.clips[&ClipId(101)];
		for joint in ["arm", "elbow"] {
			let ch = clip
				.timeline
				.channels
				.iter()
				.find(|ch| ch.target == Target::Joint { joint: joint.into(), property: Property::Rotation })
				.unwrap_or_else(|| panic!("expected keyframed rotation channel for {joint}"));
			let Source::Sampler(idx) = ch.source else { panic!("expected sampler for {joint}") };
			assert!(clip.timeline.samplers[idx].keys.contains(&12_000));
		}

		// Single Undo restores original pose; single Redo restores the new pose.
		studio.editor.handle_message(DocumentMessage::Undo);
		let undone_poses = sample_actor(&studio);
		assert!(undone_poses[0].joints["wrist"].world.translation.distance(before_wrist) < 1e-9);
		assert!(undone_poses[2].joints["tip"].world.translation.distance(before_tip) < 1e-9);

		studio.editor.handle_message(DocumentMessage::Redo);
		let redone_poses = sample_actor(&studio);
		assert!(redone_poses[0].joints["wrist"].world.translation.distance(after_wrist) < 1e-9);
		assert!(redone_poses[2].joints["tip"].world.translation.distance(after_tip) < 1e-9);

		// Export G2DA binary and verify animation-player matches the posed editor viewport within < 0.5 px.
		let project = studio.save().await;
		let bytes = export_binary(&project);
		let player = Player::compile(Binary::decode(&bytes).unwrap()).unwrap();
		let host = player.instance();
		let frame = host.sample(&format!("{actor}/101"), 12_000.into()).unwrap();

		let player_wrist = pose(&frame, actor, &[]).transform("wrist").unwrap().world.translation;
		let wrist_err_px = player_wrist.distance(redone_poses[0].joints["wrist"].world.translation) * SCALE;
		assert!(wrist_err_px < 0.5, "wrist error {wrist_err_px:.6} px >= 0.5 px");

		let player_tip = pose(&frame, actor, &swing.path[..2]).transform("tip").unwrap().world.translation;
		let tip_err_px = player_tip.distance(redone_poses[2].joints["tip"].world.translation) * SCALE;
		assert!(tip_err_px < 0.5, "sword tip error {tip_err_px:.6} px >= 0.5 px");

		let player_cloth = pose(&frame, actor, &[]).slot("armArt").unwrap();
		let mut max_contour_err_px = 0.0_f64;
		for point in &redone_poses[0].slots[1].points {
			let err = player_cloth
				.points
				.iter()
				.map(|p| p.distance(*point) * SCALE)
				.fold(f64::INFINITY, f64::min);
			max_contour_err_px = max_contour_err_px.max(err);
		}
		assert!(max_contour_err_px < 0.5, "armArt contour error {max_contour_err_px:.6} px >= 0.5 px");
		println!(
			"rig_gizmo_ik_drag_on_run_swing: wrist_err={wrist_err_px:.6}px, tip_err={tip_err_px:.6}px, max_contour_err={max_contour_err_px:.6}px"
		);
	});
}

#[test]
fn run_swing_inspector_matches_both_exported_actors_on_every_frame() {
	use animation_player::{PoseOverrides, RigInputs};
	use graphite_animation_export::{
		preview::Scene,
		project,
		sequence::{SequenceExportOptions, SequenceFormat, render_frame_svg},
	};
	run_editor_test(|| async {
		let mut studio = Studio::new().await;
		let swing = author(&mut studio).await;
		let bytes = studio.save().await;
		let exported = Player::compile(Binary::decode(&export_binary(&bytes)).unwrap()).unwrap();
		let dir = tempfile::tempdir().unwrap();
		let path = dir.path().join("run-swing.graphite");
		fs::write(&path, bytes).unwrap();
		let mut doc = graphene_cli::open_document(&path, true).await.unwrap();
		let animation = std::mem::take(&mut doc.animation);
		let preview = Player::compile(project::compiled_asset(&animation, doc).await.unwrap()).unwrap();
		let options = SequenceExportOptions::new("scene", SequenceFormat::Svg, 0, 23);
		let mut max_error = 0_f64;
		for index in 0..24 {
			let tick = index * 1000;
			let selected = swing.actors[index as usize % 2].to_string();
			let rig: RigInputs = serde_json::from_value(json!({
				"skin": if index < 12 {"night"} else {"day"},
				"layers": {"lower":{"looping":true, "weight":0.8}, "upper":{"weight":0.6}}
			}))
			.unwrap();
			let mut inputs = PoseOverrides::default();
			let mut actor = exported.instance();
			for (name, value) in [("wind", 1.5), ("aimX", 7.), ("aimY", -4.)] {
				inputs.parameters.insert(name.into(), Value::Scalar(value));
				actor.set_parameter(&format!("{selected}.{name}"), Value::Scalar(value)).unwrap();
			}
			actor.set_rig(&[&selected], &rig).unwrap();
			let expected = actor.sample("scene", tick as f64).unwrap();
			let actual = Scene::sample(&preview, "scene", tick, &[&selected], &rig, inputs).unwrap();
			let tips = actual.sockets.iter().filter(|s| s.id == "tip").collect::<Vec<_>>();
			assert_eq!(tips.len(), 2);
			for tip in tips {
				let reference = expected.pose(&actual.paths[tip.pose_index]).unwrap().transform("tip").unwrap().world.translation;
				max_error = max_error.max(reference.distance(tip.position) * SCALE);
			}
			let order = |frame: &animation_player::Frame| {
				frame
					.poses()
					.flat_map(|p| p.slots())
					.filter_map(|s| s.attachment.map(|a| (s.id.to_owned(), a.to_owned())))
					.collect::<Vec<_>>()
			};
			assert_eq!(order(&actual.frame), order(&expected), "slot order at F{index}");
			assert_eq!(
				render_frame_svg(&actual.frame, &options, 512, 512).unwrap(),
				render_frame_svg(&expected, &options, 512, 512).unwrap(),
				"paint order at F{index}"
			);
			assert!(actual.render(320, 160).unwrap().1.pixels().iter().any(|p| p.alpha() != 0));
		}
		eprintln!("run-swing: 24 frames, 48 tips, max error {max_error:.6} px");
		assert!(max_error < 0.5);
	});
}

#[test]
fn batch_exports_run_and_swing_layers_in_definition_space_without_rebinding() {
	use graphite_animation_export::sequence::{SequenceControl, SequenceExportOptions, SequenceFormat, SequencePlan, export_project_plan, render_frame_svg};
	run_editor_test(|| async {
		let mut studio = Studio::new().await;
		let swing = author(&mut studio).await;
		let bytes = studio.save().await;
		let mut reference = Binary::decode(&export_binary(&bytes)).unwrap();
		reference.root = swing.definitions[0].to_string();
		let reference = Player::compile(reference).unwrap();
		let dir = tempfile::tempdir().unwrap();
		let path = dir.path().join("run-swing.graphite");
		fs::write(&path, bytes).unwrap();
		let mut doc = graphene_cli::open_document(&path, true).await.unwrap();
		let animation = std::mem::take(&mut doc.animation);
		// The layered rig also has a base clip named swing. Its numeric ID selects
		// the upper-body swing unambiguously, while run has a unique editor name.
		let plan = SequencePlan::Batch(vec![
			SequenceExportOptions::new("run", SequenceFormat::Svg, 1, 4),
			SequenceExportOptions::new("106", SequenceFormat::Svg, 8, 11),
		]);
		let summary = export_project_plan(&animation, doc, dir.path(), &plan, &SequenceControl::default()).await.unwrap();
		assert_eq!(summary.frame_count, 8);
		let actor = reference.instance();
		for (clip, expected) in summary.clips.iter().zip(["105", "106"]) {
			assert_eq!(clip.resolved_clip, expected);
			let options = SequenceExportOptions::new(expected, SequenceFormat::Svg, clip.start_frame, clip.end_frame);
			for index in clip.start_frame..=clip.end_frame {
				let frame = actor.sample(expected, f64::from(index) * 1000.).unwrap();
				let svg = render_frame_svg(&frame, &options, 512, 512).unwrap();
				assert!(svg.contains("<path"));
				assert_eq!(fs::read_to_string(dir.path().join(&clip.directory).join(format!("frame-{index:06}.svg"))).unwrap(), svg);
			}
		}
	});
}
