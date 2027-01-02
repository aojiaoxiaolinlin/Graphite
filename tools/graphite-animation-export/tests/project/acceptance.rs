//! Reopen a single authored project. Only G2DA bytes and independent f64 observations
//! cross the workspace boundary, never editor or Bevy dependencies.
use super::reference::{Pose, Sample, Slot};
use super::{Studio, Swing, export_binary, fixture, geometry, pose, public_ids, run_editor_test, sleeve};
use animation_asset::{AssetCodec, Binary};
use animation_player::{DVec2, Player};
use document_format::animation::{ClipId, DefinitionId, Skin};
use graphite_editor::messages::tool::common_functionality::variable_width_contour::{PressureSample, build_variable_width_contour};
use graphite_editor::selection::timeline;
use kurbo::{Affine, CubicBez, Line, ParamCurve, PathSeg, Point};
use serde_json::{Value, json};
use std::fs;
use std::path::PathBuf;

fn pressure_stroke() -> Vec<PathSeg> {
	let samples = [(-8., 0., 0.1), (-4., -1., 0.7), (0., 0., 1.), (4., 2., 0.6), (8., 2., 0.1)].map(|(x, y, pressure)| PressureSample { position: DVec2::new(x, y), pressure });
	build_variable_width_contour(&samples, 3., true).unwrap()
}

pub(super) fn path(edges: &[PathSeg]) -> Value {
	let xy = |p: Point| [p.x, p.y];
	let segments: Vec<_> = edges
		.iter()
		.map(|edge| match edge {
			PathSeg::Line(l) => json!({"type":"line","to":xy(l.p1)}),
			PathSeg::Quad(q) => json!({"type":"quadratic","control":xy(q.p1),"to":xy(q.p2)}),
			PathSeg::Cubic(c) => json!({"type":"cubic","control1":xy(c.p1),"control2":xy(c.p2),"to":xy(c.p3)}),
		})
		.collect();
	json!({"type":"path","start":xy(edges[0].start()),"closed":true,"segments":segments})
}

async fn author(studio: &mut Studio, smear: &[PathSeg]) -> Swing {
	// The sleeve benchmark in tenths of a design unit. Both rotated joints
	// participate in the cache bounds, so only the inner fold invalidates it.
	let hero = studio
		.create_group(json!([
			{"op":"createShapes","shapes":[
				{"name":"sleeve","clientId":"sleeve","fill":"#0a78b4","geometry":{"type":"path","start":[-9.6,-1.2],"closed":true,"segments":[
					{"type":"cubic","control1":[-3.2,-1.2],"control2":[3.2,-1.2],"to":[9.6,-1.2]},
					{"type":"line","to":[9.6,1.2]},
					{"type":"cubic","control1":[3.2,0.6],"control2":[-3.2,2.8],"to":[-9.6,1.2]}]}},
				{"name":"smear","clientId":"smear","fill":"#e09015","geometry":path(smear)}]},
			{"op":"groupLayers","clientId":"group","name":"character","layerIds":["$sleeve","$smear"]}
		]))
		.await;
	let hand = studio.group("hand", &["glove"]).await;
	// Subtract follows the layer stack. Create the cutter above the guard bar.
	let sword = studio
		.create_group(json!([
			{"op":"createShapes","shapes":[
				{"name":"steel","clientId":"steel","fill":"#81e6ee","geometry":{"type":"path","start":[5,0],"closed":true,"segments":[{"type":"line","to":[0,1]},{"type":"line","to":[0,-1]}]}},
				{"name":"fire","clientId":"fire","fill":"#ff6622","geometry":path(&geometry::reference("fire", animation_player::DAffine2::IDENTITY))},
				{"name":"wrap","clientId":"wrap","fill":"#b79144","geometry":{"type":"rectangle","center":[-4,0],"size":[0.4,1]}},
				{"name":"cut","clientId":"cut","fill":"#ff0000","geometry":{"type":"rectangle","center":[1,-3],"size":[2,2]}},
				{"name":"outer","clientId":"outer","fill":"#e0a93a","geometry":{"type":"rectangle","center":[0,0],"size":[2,6]}}]},
			{"op":"addProceduralModifier","layerId":"$wrap","modifier":{"type":"repeatArray","spacing":[0.6,0],"angle":0,"count":5}},
			{"op":"booleanLayers","clientId":"guard","name":"guard","layerIds":["$outer","$cut"],"operation":"subtract"},
			{"op":"groupLayers","clientId":"group","name":"sword","layerIds":["$steel","$fire","$wrap","$guard"]}
		]))
		.await;
	let wrap = sword.drawing("wrap");
	let guard = sword.drawing("guard");
	let swing = fixture::bind(studio, hero, hand, sword, 8).await;
	let [hero, _, sword, _] = swing.definitions;
	let project = studio.editor.read_timeline().unwrap().animation;
	let mut rig = json!(project.definitions[&DefinitionId(hero)].rig);
	rig["joints"].as_array_mut().unwrap().push(json!({"id":"elbow","parent":"arm"}));
	let mut mesh = sleeve::mesh(10.);
	mesh["poseRanges"] = json!([{"joint":0,"rotation":[-1,1]},{"joint":1,"rotation":[0,2.1]}]);
	rig["slots"][0]["deformations"] = json!({"sleeve":{"pointCount":8,"skin":{
		"inverseBind":[[1,0,0,1,0,0],[1,0,0,1,0,0]],
		"bend":{"joints":[0,1],"from":[-3.2,0],"to":[3.2,0],"smooth":true},"mesh":mesh}}});
	let mut clip = json!(project.clips[&ClipId(101)]);
	clip["samplers"]
		.as_array_mut()
		.unwrap()
		.push(json!({"keys":[0,11000,14000,20000],"values":[0,90_f64.to_radians(),120_f64.to_radians(),90_f64.to_radians()],"interpolation":"linear"}));
	clip["channels"]
		.as_array_mut()
		.unwrap()
		.push(json!({"source":{"sampler":2},"target":{"kind":"joint","joint":"elbow","property":"rotation"}}));
	let mut weapon = json!(project.definitions[&DefinitionId(sword)].rig);
	for (slot, name, layer) in [("wrapArt", "wrap", wrap), ("guardArt", "guard", guard)] {
		weapon["slots"]
			.as_array_mut()
			.unwrap()
			.push(json!({"id":slot,"joint":"blade","defaultAttachment":name,"attachments":{(name):layer}}));
	}
	studio
		.timeline(json!([
			{"op":"setRig","definitionId":hero,"rig":rig}, {"op":"putClip","clipId":101,"clip":clip},
			{"op":"setRig","definitionId":sword,"rig":weapon}
		]))
		.await;
	studio
		.symbol(json!({"op":"editDefinition","definitionId":sword.to_string(),"edits":[{"layerId":swing.steel.to_string(),"transform":{"translate":[1,0]},"fill":"#ff9933"}]}))
		.await;
	studio
		.timeline(json!([{"op":"setOverrides","instanceId":swing.actors[0],"offsets":[{"path":swing.path,"offset":0}]}]))
		.await;
	swing
}

// Reconstruct the cached faces from the reopened editor rig and its f64 joint
// matrices. The editor exposes deformed curves, not a renderer's cache decision.
fn flipped_faces(pose: &timeline::Pose, skin: &Skin) -> usize {
	let mesh = skin.mesh.as_ref().unwrap();
	let palette = ["arm", "elbow"].map(|name| pose.joints[name].world);
	let vertices: Vec<_> = mesh
		.vertices
		.iter()
		.map(|&p| {
			skin.bend
				.unwrap()
				.influences(p)
				.map(|i| {
					let joint = i.joint as usize;
					let transform = palette[joint] * animation_player::DAffine2::from_cols_array(&skin.inverse_bind[joint]);
					transform.transform_point2(p.into()) * i.weight
				})
				.sum::<DVec2>()
		})
		.collect();
	mesh.triangles[0]
		.iter()
		.filter(|tri| {
			let [a, b, c] = tri.map(|i| vertices[i as usize]);
			(b - a).perp_dot(c - a) <= 0.
		})
		.count()
}

pub(super) fn deformed_contours(slot: &timeline::SlotPose) -> Vec<Vec<PathSeg>> {
	let [contour] = &slot.contours[..] else { panic!("expected a single sleeve outline") };
	assert!(contour.closed);
	let point = |i: u32| {
		let p = slot.points[i as usize];
		Point::new(p.x, p.y)
	};
	let mut start = point(contour.start);
	let mut edges = Vec::new();
	for indices in &contour.segments {
		let edge = match indices[..] {
			[end] => PathSeg::Line(Line::new(start, point(end))),
			[control, end] => PathSeg::Quad(kurbo::QuadBez::new(start, point(control), point(end))),
			[a, b, end] => PathSeg::Cubic(CubicBez::new(start, point(a), point(b), point(end))),
			_ => panic!("unexpected sleeve segment"),
		};
		start = edge.end();
		edges.push(edge);
	}
	if start != point(contour.start) {
		edges.push(PathSeg::Line(Line::new(start, point(contour.start))));
	}
	vec![edges]
}

fn contours(slot: &timeline::SlotPose, smear: &[PathSeg]) -> Vec<Vec<PathSeg>> {
	let world = Affine::new(slot.world.to_cols_array());
	let polygon = |points: &[(f64, f64)]| points.windows(2).map(|p| world * PathSeg::Line(Line::new(p[0], p[1]))).collect();
	match slot.attachment.as_deref() {
		None => vec![],
		Some("smear") => vec![smear.iter().map(|&edge| world * edge).collect()],
		Some("wrap") => (0..5)
			.map(|i| {
				let x = -4. + f64::from(i) * 0.6;
				polygon(&[(x - 0.2, -0.5), (x + 0.2, -0.5), (x + 0.2, 0.5), (x - 0.2, 0.5), (x - 0.2, -0.5)])
			})
			.collect(),
		Some("guard") => vec![polygon(&[(-1., -3.), (0., -3.), (0., -2.), (1., -2.), (1., 3.), (-1., 3.), (-1., -3.)])],
		Some("sleeve" | "day" | "night") => deformed_contours(slot),
		Some(name) => vec![geometry::reference(name, slot.world).to_vec()],
	}
}

pub(super) fn observation(poses: &[timeline::Pose], tick: u32, wind: u32, flipped: usize, smear: &[PathSeg]) -> Sample {
	let id = poses[0].instance_id;
	Sample {
		actor: id.0.to_string(),
		tick,
		wind,
		flipped,
		tip: poses[2].joints["tip"].world.translation.to_array(),
		flame: poses[2].joints["flame"].local.rotation,
		poses: poses
			.iter()
			.enumerate()
			.map(|(i, p)| {
				assert_eq!(p.clip_id.0, 101 + i as u64);

				Pose {
					path: std::iter::once(id.0.to_string()).chain(p.path.iter().map(|n| n.0.to_string())).collect(),
					definition: p.definition_id.0.to_string(),
					tick: p.tick,
					slots: p
						.slots
						.iter()
						.map(|s| Slot {
							id: s.id.clone(),
							attachment: s.attachment.clone(),
							contours: contours(s, smear),
						})
						.collect(),
				}
			})
			.collect(),
	}
}

fn reference(studio: &Studio, swing: &Swing, smear: &[PathSeg]) -> Vec<Sample> {
	let project = studio.editor.read_timeline().unwrap().animation;
	let rig = &project.definitions[&DefinitionId(swing.definitions[0])].rig;
	let skin = rig.slots[0].deformations["sleeve"].skin.as_ref().unwrap();
	let mut samples = Vec::new();
	for (tick, drawing, glow) in [
		(11000, "sleeve", 4000.),
		(12000, "smear", 5000.),
		(13000, "smear", 0.),
		(14000, "sleeve", 1000.),
		(20000, "sleeve", 1000.),
	] {
		for wind in 0..=2 {
			for id in swing.actors {
				let request = serde_json::from_value(json!({"instanceId":id,"tick":tick,"parameters":{"wind":wind}})).unwrap();
				let poses = studio.editor.sample_timeline(&request).unwrap();
				assert_eq!(poses.len(), 4);
				assert_eq!(poses[0].slots[0].attachment.as_deref(), Some(drawing));
				assert_eq!(poses[3].tick, if id == swing.actors[0] { (glow + 5000.) % 6000. } else { glow });
				let flipped = if drawing == "sleeve" { flipped_faces(&poses[0], skin) } else { 0 };
				if drawing == "sleeve" {
					let angle = if tick == 14000 { 120_f64 } else { 90_f64 };
					assert!((poses[0].joints["elbow"].local.rotation - angle.to_radians()).abs() < 1e-12);
				}
				assert_eq!(flipped, if tick == 14000 { 2 } else { 0 });
				assert!(poses.iter().map(|p| p.definition_id.0).eq(swing.definitions));
				samples.push(observation(&poses, tick, wind, flipped, smear));
			}
		}
	}
	samples
}

#[test]
fn integrated_swing() {
	run_editor_test(|| async {
		let mut studio = Studio::new().await;
		let smear = pressure_stroke();
		let swing = author(&mut studio, &smear).await;
		let data = studio.save().await;
		studio.reopen(data).await;
		let bytes = export_binary(&studio.save().await);
		let player = Player::compile(Binary::decode(&bytes).unwrap()).unwrap();
		public_ids(&studio, &player, &swing);
		let preview = |id, clocks: Value| {
			let request = serde_json::from_value(json!({"instanceId":id,"tick":12000,"clocks":clocks})).unwrap();
			studio.editor.sample_timeline(&request).unwrap()
		};
		let [left, right] = swing.actors;
		let a = preview(left, json!({}));
		let b = preview(right, json!({}));
		assert_eq!((a[2].joints["flame"].local.rotation, b[2].joints["flame"].local.rotation), (0.25, 0.5));
		let advanced = preview(left, json!({"flame":18000}));
		assert_eq!(advanced[2].joints["flame"].local.rotation, 0.125);
		assert_eq!(advanced[2].joints["tip"], a[2].joints["tip"]);
		assert_eq!(preview(right, json!({})), b);
		let markers: Vec<_> = studio.editor.timeline_markers(ClipId(101), 11000, 14000, false).unwrap().map(|m| (m.tick, m.name)).collect();
		assert_eq!(markers, [(12000, "sword_pass")]);
		assert_eq!(studio.editor.timeline_markers(ClipId(101), 12000, 12000, false).unwrap().count(), 0);
		assert!(player.markers("scene", 11000, 14000, false).unwrap().map(|m| (m.tick, m.name)).eq(markers));
		let frame = player.instance().sample("scene", 12000.).unwrap();
		for id in swing.actors {
			let sword = pose(&frame, id, &swing.path[..2]);
			assert_eq!(sword.slot("bladeArt").unwrap().paths[0].fill, Some([255, 153, 51, 255]));
			assert_eq!(sword.slot("wrapArt").unwrap().paths.len(), 5);
			assert_eq!(sword.slot("guardArt").unwrap().paths.len(), 1);
		}
		let samples = reference(&studio, &swing, &smear);
		assert_eq!(samples.len(), 30);
		if let Some(dir) = std::env::var_os("GRAPHITE_SWING_DIR").map(PathBuf::from) {
			fs::write(dir.join("swing.g2da"), bytes).unwrap();
			fs::write(dir.join("editor.json"), serde_json::to_vec(&samples).unwrap()).unwrap();
		}
	});
}

#[test]
fn bezier_curve_edit_syncs_subtick_sampling_between_editor_and_g2da() {
	use document_format::animation::{Interpolation, Property, Target};
	use graphite_editor::messages::animation::AnimationMessage;
	use graphite_editor::messages::animation::contract::{CubicBezierHandles, CurveEditCommit, CurveEditOperation, CurveEditorMessage, EditTransactionHeader};

	run_editor_test(|| async {
		let mut studio = Studio::new().await;
		let smear = pressure_stroke();
		let swing = author(&mut studio, &smear).await;

		let snapshot = studio.editor.read_timeline().unwrap();
		let arm_target = Target::Joint {
			joint: "arm".into(),
			property: Property::Rotation,
		};
		let handles = CubicBezierHandles {
			out_tangent: [0.15, 0.85],
			in_tangent: [0.85, 0.15],
		};

		// Commit a cubic-Bezier handle edit on arm.rotation (same message dispatched by timeline curve editor).
		let responses = studio.editor.handle_message(AnimationMessage::CurveEdit {
			message: CurveEditorMessage::Commit(CurveEditCommit {
				transaction: EditTransactionHeader {
					document_id: snapshot.document_id,
					revision: snapshot.revision,
					request_id: None,
				},
				clip_id: ClipId(101),
				target: arm_target,
				operations: vec![
					CurveEditOperation::SetInterpolation {
						interpolation: Interpolation::CubicBezier,
					},
					CurveEditOperation::SetSegmentHandles { segment_index: 0, handles },
				],
			}),
		});
		assert!(responses.iter().all(|m| !matches!(m, graphite_editor::messages::prelude::FrontendMessage::DisplayDialog { .. })));

		// Export G2DA v1 and verify sub-tick sampling agrees with the editor across fractional ticks.
		let bytes = export_binary(&studio.save().await);
		let player = Player::compile(Binary::decode(&bytes).unwrap()).unwrap();
		let left = swing.actors[0];
		for frame in [3.25_f64, 6.5, 12.75, 18.5] {
			let tick = frame * 1000.;
			studio.editor.handle_message(AnimationMessage::SetFrameIndex { frame });
			let req = serde_json::from_value(json!({"instanceId": left})).unwrap();
			let editor_pose = studio.editor.sample_timeline(&req).unwrap();
			let editor_rot = editor_pose[0].joints["arm"].local.rotation;

			let player_frame = player.instance().sample("scene", tick).unwrap();
			let player_arm = pose(&player_frame, left, &[]).transform("arm").unwrap().local.rotation;
			assert!(
				(editor_rot - player_arm).abs() < 1e-6,
				"sub-tick arm rotation mismatch at tick {tick}: editor={editor_rot} player={player_arm}"
			);
		}
	});
}
