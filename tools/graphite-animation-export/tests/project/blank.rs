//! A continuous authoring session. Only the empty editor harness and comparison tools are shared with the swing tests.
use super::reference::{AuthoredPose, Slot};
use super::{Studio, acceptance, export_binary, pose, run_editor_test};
use animation_asset::{AssetCodec, Binary};
use animation_player::Player;
use document_format::animation::{ClipId, DefinitionId, InstanceId, Interpolation, Property, Target};
use graph_craft::document::NodeId;
use graphene_std::Color;
use graphene_std::color::SRGBA8;
use graphene_std::vector::{
	DEFAULT_TOPOLOGY_TOLERANCE, Vector, VectorModification, VectorModificationType, find_intersection_points, max_shared_boundary_gap, shared_boundary_segments, split_at_intersections,
};
use graphite_animation_export::sequence::{SequenceExportOptions, SequenceFormat, export_asset_sequence};
use graphite_editor::messages::animation::contract::authoring::{AttachmentRef, AuthoringCommit, AuthoringEdit};
use graphite_editor::messages::animation::contract::{
	CubicBezierHandles, CurveEditCommit, CurveEditOperation, CurveEditorMessage, EditTransactionHeader, RigGizmoCommit, RigGizmoDelta, RigGizmoMessage,
};
use graphite_editor::messages::animation::panel::SkinRequest;
use graphite_editor::messages::animation::view::SymbolEditPath;
use graphite_editor::messages::prelude::*;
use kurbo::{Affine, BezPath, Line, PathSeg};
use resvg::tiny_skia::Pixmap;
use serde_json::{Value, json};
use std::{fs, path::PathBuf, process::Command};

const CLIP: ClipId = ClipId(101);
const FRAMES: u32 = 12;
const TICKS: u32 = 1000;

fn split_sleeve() -> Vec<Value> {
	let mut drawing = BezPath::new();
	drawing.move_to((2., -1.));
	drawing.line_to((11., -1.));
	drawing.line_to((11., 1.));
	drawing.line_to((2., 1.));
	drawing.close_path();
	drawing.move_to((7., -2.));
	drawing.line_to((7., 2.));
	let (mut vector, mut paths) = Vector::from_bezpath(&drawing);
	assert_eq!(find_intersection_points(&vector, &paths, DEFAULT_TOPOLOGY_TOLERANCE).len(), 2);
	let split = split_at_intersections(&mut vector, &mut paths, DEFAULT_TOPOLOGY_TOLERANCE);
	assert_eq!(split.regions.len(), 2);
	assert_eq!(shared_boundary_segments(&split.regions[0], &split.regions[1]).len(), 1);
	assert!(max_shared_boundary_gap(&vector, &paths) < 1e-12);
	let mut paint = VectorModification::create_from_vector(&vector, &paths);
	for (region, color) in split.regions.iter().zip([Color::RED, Color::BLUE]) {
		paint.modify(&VectorModificationType::SetRegionFill {
			region: region.id,
			color: Some(color),
		});
	}
	assert_eq!(paint.region_fills().len(), 2);
	// Keep each painted face as its own selectable path and skin it independently.
	split
		.regions
		.iter()
		.zip(["red", "blue"])
		.map(|(region, name)| {
			let fill = SRGBA8::from(paint.region_fills()[&region.id]).to_css_hex();
			let edges: Vec<_> = region.path.segments().collect();
			json!({"clientId":name,"name":name,"fill":fill,"geometry":acceptance::path(&edges)})
		})
		.collect()
}

fn header(studio: &Studio) -> EditTransactionHeader {
	let snapshot = studio.editor.read_timeline().unwrap();
	EditTransactionHeader {
		document_id: snapshot.document_id,
		revision: snapshot.revision,
		request_id: None,
	}
}

async fn dispatch(studio: &mut Studio, message: AnimationMessage) {
	let before = header(studio).revision;
	let responses = studio.editor.handle_message(message.clone());
	if responses.iter().any(|m| matches!(m, FrontendMessage::DisplayDialog { .. })) {
		panic!("{message:?}: {responses:?}");
	}
	studio.settle().await;
	let after = header(studio).revision;
	assert_ne!(before, after);
	studio.editor.handle_message(DocumentMessage::Undo);
	studio.settle().await;
	assert_eq!(header(studio).revision, before);
	studio.editor.handle_message(DocumentMessage::Redo);
	studio.settle().await;
	assert_eq!(header(studio).revision, after);
}

async fn commit(studio: &mut Studio, edit: Value) {
	let commit = Box::new(AuthoringCommit {
		transaction: header(studio),
		edit: serde_json::from_value(edit).unwrap(),
	});
	let message = match commit.edit {
		AuthoringEdit::Rig { .. } | AuthoringEdit::Skin { .. } => AnimationMessage::CommitRig { commit },
		_ => AnimationMessage::CommitAuthoring { commit },
	};
	dispatch(studio, message).await;
}

async fn draw(studio: &mut Studio) -> (DefinitionId, InstanceId) {
	assert!(studio.editor.document_snapshot().unwrap().layers.is_empty());
	let batch = studio.request(json!({"operations":[{"op":"createShapes","shapes":split_sleeve()}]}));
	let (_, result) = studio.editor.apply_document_batch(&batch).unwrap();
	studio.settle().await;
	let ids = ["red", "blue"].map(|name| result.refs[name].parse::<u64>().unwrap());
	studio.editor.handle_message(NodeGraphMessage::SelectedNodesSet { nodes: ids.map(NodeId).into() });
	studio.editor.handle_message(AnimationMessage::SubscribeView);
	commit(studio, json!({"domain":"symbol","operation":{"op":"convert_to_symbol","layerIds":ids,"name":"剑士","origin":[0,0]}})).await;
	let animation = studio.editor.read_timeline().unwrap().animation;
	let (&first, instance) = animation.instances.first_key_value().unwrap();
	let id = instance.definition_id;
	commit(
		studio,
		json!({"domain":"symbol","operation":{"op":"duplicate_instance","instanceId":first,"transform":{"translation":[48,0]}}}),
	)
	.await;
	let animation = studio.editor.read_timeline().unwrap().animation;
	assert_eq!(animation.instances.len(), 2);
	assert!(animation.instances.values().all(|i| i.definition_id == id));
	(id, first)
}

fn rig_operations() -> Vec<Value> {
	if let Some(file) = std::env::var_os("GRAPHITE_RIG_GESTURES") {
		return serde_json::from_slice(&fs::read(file).unwrap()).unwrap();
	}
	// Standalone exporter tests can exercise the same authoring messages without compiling egui.
	let mut edits = Vec::new();
	for (name, parent, x) in [("根骨", None, 0), ("上臂", Some("根骨"), 2), ("前臂", Some("上臂"), 5), ("手腕", Some("前臂"), 4)] {
		edits.push(json!({"op":"create_joint","joint":{"id":name,"parent":parent,"rest":{"translation":[x,0]}}}));
	}
	edits.push(json!({"op":"create_socket","name":"剑尖","binding":{"kind":"transform","joint":"手腕","local":{"translation":[16,0]}}}));
	edits
}

async fn rig(studio: &mut Studio, id: DefinitionId) {
	let document_id = studio.editor.active_document().unwrap().0;
	studio.editor.handle_message(AnimationMessage::EnterSymbolEdit {
		document_id,
		path: SymbolEditPath {
			definition_id: id,
			instance_path: vec![],
		},
	});
	let mut edits = rig_operations();
	edits.push(json!({"op":"create_ik","chain":{"root":"上臂","mid":"前臂","tip":"手腕","target":{"x":"aimX","y":"aimY"},"clockwise":true,"weight":1.},"targetLocal":[10,2]}));
	for operation in edits {
		commit(studio, json!({"domain":"rig","definitionId":id,"operation":operation})).await;
	}
	for slot in ["red", "blue"] {
		let binding = AttachmentRef {
			slot: slot.into(),
			attachment: slot.into(),
		};
		let skin = |operation| json!({"domain":"skin","definitionId":id,"binding":binding,"operation":operation});
		commit(studio, skin(json!({"op":"auto_skin","joints":["上臂","前臂"]}))).await;
		let replies = studio.editor.handle_message(AnimationMessage::RequestRigCanvas {
			document_id,
			key: 1,
			center: [256., 256.],
			path: vec![],
			skin: Some(SkinRequest::Weights(binding.clone())),
		});
		let canvas = replies
			.into_iter()
			.find_map(|message| match message {
				FrontendMessage::UpdateAnimationPanel { state } => state.skin_canvas,
				_ => None,
			})
			.expect("weight brush canvas");
		// Keep the two sides of the elbow coincident in both the path and cached mesh.
		for (pool, positions) in [("control_point", &canvas.points), ("mesh_vertex", &canvas.vertices)] {
			let rows: Vec<_> = positions
				.iter()
				.enumerate()
				.filter(|(_, p)| (p[0] - 7.).abs() < 1e-10)
				.map(|(index, _)| json!({"index":index,"influences":[{"joint":1,"weight":0.4},{"joint":2,"weight":0.6}]}))
				.collect();
			assert!(rows.len() >= 2);
			commit(studio, skin(json!({"op":"set_weights","pool":pool,"rows":rows}))).await;
		}
	}
	studio.editor.handle_message(AnimationMessage::ExitSymbolEdit { document_id });
}

fn right_edges(studio: &Studio) -> Vec<f64> {
	let layers = studio.editor.document_snapshot().unwrap().layers;
	let mut edges: Vec<_> = studio
		.editor
		.read_timeline()
		.unwrap()
		.animation
		.instances
		.values()
		.map(|i| {
			let layer = layers.iter().find(|l| l.id == i.layer_id.unwrap().to_string()).unwrap();
			layer.document_bounds.unwrap()[1][0]
		})
		.collect();
	edges.sort_by(f64::total_cmp);
	edges
}

async fn animate(studio: &mut Studio, id: DefinitionId, first: InstanceId) {
	let timeline = |operation| json!({"domain":"timeline","operation":operation});
	commit(studio, timeline(json!({"op":"create_clip","definitionId":id,"clipId":CLIP,"duration":FRAMES*TICKS,"name":"挥剑"}))).await;
	commit(studio, timeline(json!({"op":"create_slot","definitionId":id,"slot":"weapon","joint":"手腕"}))).await;
	let batch = studio.request(json!({"operations":[{"op":"createShapes","shapes":[{"clientId":"blade","name":"剑身","fill":"#ffb833",
		"geometry":{"type":"path","closed":true,"start":[0,-1],"segments":[{"type":"line","to":[14,0]},{"type":"line","to":[0,1]}]}}]}]}));
	let (_, result) = studio.editor.apply_document_batch(&batch).unwrap();
	studio.settle().await;
	let blade = &result.refs["blade"];
	let layer_id = blade.parse::<u64>().unwrap();
	studio.editor.handle_message(NodeGraphMessage::SelectedNodesSet { nodes: vec![NodeId(layer_id)] });
	commit(
		studio,
		json!({"domain":"skin","definitionId":id,"binding":{"slot":"weapon","attachment":"blade"},
		"operation":{"op":"bind_layer","layerId":layer_id,"makeDefault":false}}),
	)
	.await;
	commit(
		studio,
		timeline(json!({"op":"set_exposure","clipId":CLIP,"exposure":{"slot":"weapon","start":2000,"end":10000,"attachment":"blade"}})),
	)
	.await;
	commit(studio, timeline(json!({"op":"create_marker","clipId":CLIP,"marker":{"time":6000,"name":"sword_pass"}}))).await;
	let key = RigGizmoCommit {
		transaction: header(studio),
		instance_path: vec![first],
		clip_id: CLIP,
		tick: 11000,
		delta: RigGizmoDelta::JointRotation {
			joint_id: "根骨".into(),
			rotation_radians: 0.8,
		},
		record_keyframe: true,
	};
	dispatch(
		studio,
		AnimationMessage::RigGizmo {
			message: RigGizmoMessage::Commit(key),
		},
	)
	.await;
	let curve = CurveEditCommit {
		transaction: header(studio),
		clip_id: CLIP,
		target: Target::Joint {
			joint: "根骨".into(),
			property: Property::Rotation,
		},
		operations: vec![
			CurveEditOperation::SetInterpolation {
				interpolation: Interpolation::CubicBezier,
			},
			CurveEditOperation::SetSegmentHandles {
				segment_index: 0,
				handles: CubicBezierHandles {
					out_tangent: [0.2, 0.8],
					in_tangent: [0.8, 0.4],
				},
			},
		],
	};
	dispatch(
		studio,
		AnimationMessage::CurveEdit {
			message: CurveEditorMessage::Commit(curve),
		},
	)
	.await;
	assert_eq!(right_edges(studio), [14., 62.]);
	studio
		.symbol(json!({"op":"editDefinition","definitionId":id.0.to_string(),"edits":[{"layerId":blade,"transform":{"translate":[2,0]}}]}))
		.await;
	assert_eq!(right_edges(studio), [16., 64.]);
	studio.editor.handle_message(DocumentMessage::Undo);
	studio.settle().await;
	assert_eq!(right_edges(studio), [14., 62.]);
	studio.editor.handle_message(DocumentMessage::Redo);
	studio.settle().await;
	assert_eq!(right_edges(studio), [16., 64.]);
}

fn observe(studio: &Studio) -> Vec<AuthoredPose> {
	let mut samples = Vec::new();
	for frame in 0..FRAMES {
		let tick = frame * TICKS;
		for actor in studio.editor.read_timeline().unwrap().animation.instances.keys() {
			let request = serde_json::from_value(json!({"instanceId":actor,"tick":tick})).unwrap();
			let poses = studio.editor.sample_timeline(&request).unwrap();
			let [pose] = &poses[..] else { panic!("one shared definition per actor") };
			let tip = pose.joints["剑尖"].world.translation;
			let wrist = pose.joints["手腕"].world;
			assert!(wrist.translation.distance(pose.world.transform_point2([10., 2.].into())) < 1e-8);
			assert!(tip.distance(wrist.transform_point2([16., 0.].into())) < 1e-8);
			assert_eq!(pose.slots.len(), 3);
			let shared = pose.slots[0].points.iter().filter(|a| pose.slots[1].points.iter().any(|b| a.distance(*b) < 1e-12)).count();
			assert_eq!(shared, 2, "open seam at frame {frame}");
			let mut slots = Vec::new();
			for slot in &pose.slots {
				let contours = if slot.id == "weapon" {
					assert_eq!(slot.attachment.is_some(), (2..10).contains(&frame));
					// Rigid attachments expose a transform. The edited blade has a two-unit offset.
					let world = Affine::new(slot.world.to_cols_array());
					let points = [(2., -1.), (16., 0.), (2., 1.), (2., -1.)];
					slot.attachment
						.iter()
						.map(|_| points.windows(2).map(|p| world * PathSeg::Line(Line::new(p[0], p[1]))).collect())
						.collect()
				} else {
					assert_eq!(slot.contours.len(), 1);
					acceptance::deformed_contours(slot)
				};
				slots.push(Slot {
					id: slot.id.clone(),
					attachment: slot.attachment.clone(),
					contours,
				});
			}
			samples.push(AuthoredPose {
				actor: actor.0.to_string(),
				tick,
				tip: tip.to_array(),
				slots,
			});
		}
	}
	assert_eq!(samples.len(), FRAMES as usize * 2);
	assert_ne!(samples[0].tip, samples[samples.len() - 2].tip);
	samples
}

fn sequences(bytes: &[u8]) {
	let tmp = tempfile::tempdir().unwrap();
	let dir = tmp.path();
	for format in [SequenceFormat::Png, SequenceFormat::Svg] {
		let options = SequenceExportOptions::new("scene", format, 0, FRAMES - 1);
		let report = export_asset_sequence(Binary::decode(bytes).unwrap(), &dir.join(format.extension()), &options).unwrap();
		assert_eq!(report.files.len(), FRAMES as usize);
	}
	let Some(renderer) = std::env::var_os("ANIMATION_RENDER_BIN") else { return };
	fs::write(dir.join("scene.g2da"), bytes).unwrap();
	let output = Command::new(renderer)
		.arg(dir.join("scene.g2da"))
		.arg("scene")
		.arg(dir.join("render"))
		.args(["--fps", "24", "--format", "both"])
		.output()
		.unwrap();
	assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
	for frame in 0..FRAMES {
		let read = |folder: &str, ext: &str| fs::read(dir.join(folder).join(format!("frame-{frame:06}.{ext}"))).unwrap();
		assert_eq!(read("svg", "svg"), read("render", "svg"), "SVG frame {frame}");
		let png = Pixmap::decode_png(&read("png", "png")).unwrap();
		let independent = Pixmap::decode_png(&read("render", "png")).unwrap();
		assert!(png.pixels().iter().any(|pixel| pixel.alpha() > 0));
		assert_eq!((png.width(), png.height()), (independent.width(), independent.height()));
		assert!(png.data() == independent.data(), "RGBA frame {frame}");
	}
}

#[test]
fn blank_canvas_to_two_skinned_instances() {
	run_editor_test(|| async {
		let mut studio = Studio::new().await;
		let (id, first) = draw(&mut studio).await;
		rig(&mut studio, id).await;
		animate(&mut studio, id, first).await;
		let samples = observe(&studio);
		let json = studio.editor.active_document().unwrap().1.serialize_document();
		let saved = studio.save().await;
		studio.reopen(saved).await;
		assert_eq!(observe(&studio), samples);
		assert_eq!(right_edges(&studio), [16., 64.]);
		let binary = export_binary(&studio.save().await);
		let before = studio.editor.read_timeline().unwrap();
		let animation = before.animation.clone();
		let original_id = before.document_id;
		studio.editor.handle_message(PortfolioMessage::OpenLegacyDocumentFile {
			document_name: None,
			document_path: None,
			document_serialized_content: json,
		});
		studio.settle().await;
		let reopened = studio.editor.read_timeline().unwrap();
		assert_ne!(reopened.document_id, original_id);
		assert_eq!(reopened.animation, &animation);
		assert_eq!(observe(&studio), samples);
		assert_eq!(right_edges(&studio), [16., 64.]);
		let player = Player::compile(Binary::decode(&binary).unwrap()).unwrap();
		let events: Vec<_> = player.markers("scene", 0, u64::from(FRAMES * TICKS), false).unwrap().map(|m| (m.tick, m.name)).collect();
		assert_eq!(events, [(6000, "sword_pass")]);
		let instance = player.instance();
		for sample in &samples {
			let frame = instance.sample("scene", sample.tick.into()).unwrap();
			let output = pose(&frame, sample.actor.parse().unwrap(), &[]);
			assert_eq!(output.slot("red").unwrap().paths[0].fill, Some([255, 0, 0, 255]));
			assert_eq!(output.slot("blue").unwrap().paths[0].fill, Some([0, 0, 255, 255]));
			assert!(output.transform("剑尖").unwrap().world.translation.distance(sample.tip.into()) * super::metric::SCALE < 0.5);
		}
		sequences(&binary);
		if let Some(dir) = std::env::var_os("GRAPHITE_SWING_DIR").map(PathBuf::from) {
			fs::write(dir.join("blank.g2da"), binary).unwrap();
			fs::write(dir.join("blank.json"), serde_json::to_vec(&samples).unwrap()).unwrap();
		}
	});
}
