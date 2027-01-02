//! Rebuild the embedded example with GRAPHITE_WRITE_KNIGHT set. The normal test
//! opens the shipped project, just like the desktop, without rewriting it.
use super::{Studio, acceptance, export, metric, pose, run_editor_test};
use document_format::animation::{ClipId, InstanceId};
use graph_craft::document::NodeId;
use graphite_editor::messages::animation::contract::authoring::{AuthoringCommit, EditTransactionHeader};
use graphite_editor::messages::prelude::*;
use kurbo::BezPath;
use serde_json::json;

const PROJECT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/examples/knight-swing.graphite");

async fn reversible(studio: &mut Studio, message: AnimationMessage) {
	let before = header(studio).revision;
	let output = studio.editor.handle_message(message);
	assert!(!output.iter().any(|m| matches!(m, FrontendMessage::DisplayDialog { .. })), "{output:?}");
	studio.settle().await;
	let after = header(studio).revision;
	assert_ne!(after, before);
	studio.editor.handle_message(DocumentMessage::Undo);
	studio.settle().await;
	assert_eq!(header(studio).revision, before);
	studio.editor.handle_message(DocumentMessage::Redo);
	studio.settle().await;
	assert_eq!(header(studio).revision, after);
}

#[test]
fn quick_bind_group_then_key_unclipped_arm() {
	use document_format::animation::{DefinitionId, Property, Target};
	use graphite_editor::messages::animation::contract::{RigGizmoCommit, RigGizmoDelta};
	use graphite_editor::messages::animation::view::SymbolEditPath;
	run_editor_test(|| async {
		let mut studio = Studio::new().await;
		let request = studio.request(json!({"operations":[{"op":"createShapes","shapes":[
			{"clientId":"a","name":"护臂","fill":"#2345ab","geometry":{"type":"path","closed":true,"start":[0,0],"segments":[{"type":"line","to":[10,0]},{"type":"line","to":[0,4]}]}},
			{"clientId":"b","name":"袖口","fill":"#ffdd11","geometry":{"type":"path","closed":true,"start":[10,0],"segments":[{"type":"line","to":[20,0]},{"type":"line","to":[20,4]}]}}]},
			{"op":"groupLayers","name":"手臂","clientId":"group","layerIds":["$a","$b"]}]}));
		let (_, outcome) = studio.editor.apply_document_batch(&request).unwrap();
		studio.settle().await;
		let layer = outcome.refs["group"].parse().unwrap();
		let document_id = studio.editor.active_document().unwrap().0;
		studio.editor.handle_message(AnimationMessage::SubscribeView);
		for (joint, parent, x) in [("肩", None, 0), ("肘", Some("肩"), 10), ("腕", Some("肘"), 10)] {
			let edit = serde_json::from_value(json!({"domain":"rig","definitionId":1,"operation":{"op":"create_joint","joint":{"id":joint,"parent":parent,"rest":{"translation":[x,0]}}}})).unwrap();
			studio.editor.commit_rig(&AuthoringCommit { transaction: header(&studio), edit }).unwrap();
		}
		let edit = serde_json::from_value(
			json!({"domain":"rig","definitionId":1,"operation":{"op":"create_ik","chain":{"root":"肩","mid":"肘","tip":"腕","target":{"x":"X","y":"Y"},"clockwise":true},"targetLocal":[20,0]}}),
		)
		.unwrap();
		studio.editor.commit_rig(&AuthoringCommit { transaction: header(&studio), edit }).unwrap();
		studio.editor.handle_message(NodeGraphMessage::SelectedNodesSet { nodes: vec![NodeId(layer)] });
		let definition_id = DefinitionId(1);
		let bind = AnimationMessage::QuickBind {
			transaction: header(&studio),
			definition_id,
			layer_ids: vec![layer],
			name: "手臂".into(),
		};
		reversible(&mut studio, bind).await;
		let animation = studio.editor.read_timeline().unwrap().animation.clone();
		assert_eq!(animation.definitions.len(), 1);
		let def = &animation.definitions[&definition_id];
		assert!(def.layer_id.is_some() && animation.instances[&InstanceId(1)].layer_id.is_some());
		assert_eq!(def.rig.slots.len(), 2);
		assert!(def.rig.slots.iter().all(|s| s.deformations[&s.id].skin.is_some()));
		let saved = studio.save().await;
		studio.reopen(saved).await;
		let json = studio.editor.active_document().unwrap().1.serialize_document();
		studio.editor.handle_message(PortfolioMessage::OpenLegacyDocumentFile {
			document_name: None,
			document_path: None,
			document_serialized_content: json,
		});
		studio.settle().await;
		assert_eq!(studio.editor.read_timeline().unwrap().animation, &animation);
		let active = studio.editor.active_document().unwrap().0;
		assert_ne!(document_id, active);
		let edit = serde_json::from_value(json!({"domain":"timeline","operation":{"op":"delete_clip","clipId":1}})).unwrap();
		studio.editor.commit_timeline(&AuthoringCommit { transaction: header(&studio), edit }).unwrap();
		studio.editor.handle_message(AnimationMessage::EnterSymbolEdit {
			document_id: active,
			path: SymbolEditPath {
				definition_id,
				instance_path: vec![InstanceId(1)],
			},
		});
		for (create_clip, delta, tick) in [
			(
				true,
				RigGizmoDelta::JointRotation {
					joint_id: "腕".into(),
					rotation_radians: 0.35,
				},
				4000,
			),
			(
				false,
				RigGizmoDelta::TwoBoneIkTarget {
					tip_joint_id: "腕".into(),
					target_local: [12., 8.],
					weight: None,
				},
				9000,
			),
		] {
			let commit = RigGizmoCommit {
				transaction: header(&studio),
				instance_path: vec![InstanceId(1)],
				clip_id: ClipId(7),
				tick,
				delta,
				record_keyframe: true,
			};
			let message = AnimationMessage::AutoKey {
				commit: Box::new(commit),
				create_clip,
				clip_name: "动作".into(),
			};
			reversible(&mut studio, message).await;
		}
		let clip = &studio.editor.read_timeline().unwrap().animation.clips[&ClipId(7)];
		assert_eq!(clip.duration.get(), 24000);
		assert_eq!(clip.timeline.channels.len(), 5);
		for (joint, property, value) in [("腕", Property::Rotation, 0.35), ("IK · 腕", Property::X, 12.), ("IK · 腕", Property::Y, 8.)] {
			let channel = clip.timeline.channels.iter().find(|ch| ch.target == Target::Joint { joint: joint.into(), property }).unwrap();
			let document_format::animation::Source::Sampler(index) = channel.source else { panic!() };
			assert_eq!(clip.timeline.samplers[index].values.last(), Some(&value));
		}
		let request = serde_json::from_value(json!({"instanceId":1,"tick":9000})).unwrap();
		let poses = studio.editor.sample_timeline(&request).unwrap();
		assert!(poses[0].joints["腕"].world.translation.distance([12., 8.].into()) < 1e-6);
		let saved = studio.save().await;
		studio.reopen(saved).await;
	});
}

// Back to front. All parts share design coordinates. The sleeve blends two
// joints, whereas the sword and gauntlet must remain rigid under the wrist.
const PARTS: &[(&str, &str, &str, &str)] = &[
	("披风", "b53250", "躯干", "M-98 -12 C-141 8 -137 69 -202 89 L-159 86 L-168 101 Q-101 92 -70 47 Z"),
	("披风亮面", "ff625f", "躯干", "M-100 -5 Q-133 67 -178 80 Q-115 70 -89 18 Z"),
	("后靴", "202341", "躯干", "M-117 54 L-79 60 L-97 108 L-149 108 Q-151 92 -127 88 Z"),
	("前靴", "202341", "躯干", "M-76 61 L-42 51 L-25 88 Q-1 90 -2 109 L-59 109 Z"),
	("护腿", "7694b9", "躯干", "M-67 62 L-42 57 L-30 87 L-55 91 Z"),
	("胸甲", "202341", "躯干", "M-121 -16 L-51 -28 Q-32 -8 -34 28 L-24 61 Q-74 85 -135 63 Z"),
	("胸甲亮面", "80adcf", "躯干", "M-109 -10 L-55 -20 Q-35 0 -42 27 L-93 36 Z"),
	("战袍", "2973af", "躯干", "M-107 39 L-42 31 L-33 58 L-73 70 L-117 61 Z"),
	("腰带", "f5ac4e", "躯干", "M-108 26 L-38 19 L-36 30 L-108 40 Z"),
	("围巾", "fa5756", "躯干", "M-128 -32 L-40 -42 L-42 -11 Q-73 6 -120 -7 Z"),
	("羽饰", "ed4059", "躯干", "M-79 -95 C-83 -164 -172 -153 -181 -87 L-150 -109 L-157 -88 Q-115 -125 -94 -91 Z"),
	("羽饰高光", "ff9880", "躯干", "M-164 -113 Q-123 -164 -90 -116 Q-122 -138 -164 -113 Z"),
	("头盔外沿", "19233c", "躯干", "M-137 -51 C-154 -142 -13 -145 -20 -46 L-29 -20 Q-80 4 -130 -21 Z"),
	("银盔", "82a8cf", "躯干", "M-131 -49 C-147 -131 -22 -139 -26 -49 L-35 -23 Q-85 -5 -124 -27 Z"),
	("头盔高光", "dfedf9", "躯干", "M-123 -65 C-118 -114 -50 -131 -32 -74 L-82 -79 Z"),
	("面罩", "1a2941", "躯干", "M-103 -63 L-17 -73 L-27 -42 L-91 -32 Z"),
	("左眼", "7ffff0", "躯干", "M-80 -55 L-67 -54 L-66 -43 L-78 -42 Z"),
	("右眼", "7ffff0", "躯干", "M-43 -57 L-31 -61 L-34 -49 L-44 -48 Z"),
	("盔脊", "ffcc66", "躯干", "M-91 -108 L-75 -113 L-56 -74 L-63 -60 L-72 -73 Z"),
	("护耳", "ffbf59", "躯干", "M-128 -53 Q-115 -76 -102 -54 Q-111 -30 -128 -53 Z"),
	("盾牌", "17223d", "躯干", "M-165 8 L-121 -12 L-80 9 Q-79 60 -120 84 Q-163 65 -165 8 Z"),
	("盾牌金边", "ffc458", "躯干", "M-159 12 L-121 -5 L-86 12 Q-85 57 -120 77 Q-158 57 -159 12 Z"),
	("盾面", "22609a", "躯干", "M-151 16 L-121 3 L-94 16 Q-93 51 -120 68 Q-149 49 -151 16 Z"),
	("四芒星", "fff3bb", "躯干", "M-121 11 L-115 28 L-101 32 L-115 37 L-121 57 L-127 37 L-142 32 L-127 28 Z"),
	("挥剑弧光", "41bde2", "躯干", "M44 -169 Q229 -146 198 82 Q191 -106 44 -169 Z"),
	("刀芒", "cdffff", "躯干", "M89 -146 Q196 -106 190 22 Q173 -100 89 -146 Z"),
	("软甲袖", "202948", "上臂 前臂", "M-54 -9 L1 -6 L48 -5 L48 17 L-2 20 L-57 21 Z"),
	("肩甲", "a4ccec", "上臂", "M-68 11 Q-68 -24 -30 -10 L-22 5 L-47 22 Z"),
	("前臂甲", "7298c3", "前臂", "M-1 -3 L38 -8 L37 17 L-2 15 Z"),
	("腕甲", "ffbc50", "前臂", "M28 -9 L38 -10 L40 19 L32 20 Z"),
	("剑柄", "392e57", "手腕", "M25 1 L79 1 L79 11 L25 11 Z"),
	("长剑", "3e729d", "手腕", "M69 -6 L170 -10 L208 6 L170 22 L69 18 Z"),
	("剑刃", "cdffff", "手腕", "M71 -3 L170 -6 L200 6 L170 18 L71 15 Z"),
	("剑脊", "4cbedd", "手腕", "M78 6 L195 6 L169 17 L78 13 Z"),
	("金护手", "f6a644", "手腕", "M61 -4 L72 -27 L80 -23 L73 6 L80 35 L72 39 L61 16 Z"),
	("护手宝石", "fff1a3", "手腕", "M60 6 L68 -4 L77 6 L68 16 Z"),
	("铁手套", "223754", "手腕", "M34 -7 L54 -11 L61 0 L57 18 L38 20 Z"),
	("手套高光", "c7e8f4", "手腕", "M38 -4 L52 -7 L56 1 L53 12 L40 14 Z"),
];

fn header(studio: &Studio) -> EditTransactionHeader {
	let snapshot = studio.editor.read_timeline().unwrap();
	EditTransactionHeader {
		document_id: snapshot.document_id,
		revision: snapshot.revision,
		request_id: None,
	}
}

async fn generate(studio: &mut Studio) {
	let shapes: Vec<_> = PARTS
		.iter()
		.enumerate()
		.map(|(i, &(name, color, _, d))| {
			let path = BezPath::from_svg(d).unwrap();
			let mut edges = path.segments().collect::<Vec<_>>();
			if matches!(edges.last(), Some(kurbo::PathSeg::Line(_))) {
				edges.pop(); // The path command closes the last edge itself.
			}
			json!({"clientId": format!("p{i}"), "name":name, "fill":format!("#{color}"), "geometry":acceptance::path(&edges)})
		})
		.collect();
	let request = studio.request(json!({"operations":[{"op":"createShapes","shapes":shapes}]}));
	let (_, outcome) = studio.editor.apply_document_batch(&request).unwrap();
	studio.settle().await;
	let ids: Vec<u64> = (0..PARTS.len()).map(|i| outcome.refs[&format!("p{i}")].parse().unwrap()).collect();
	studio.editor.handle_message(NodeGraphMessage::SelectedNodesSet {
		nodes: ids.iter().copied().map(NodeId).collect(),
	});
	studio
		.editor
		.commit_symbol(&AuthoringCommit {
			transaction: header(studio),
			edit: serde_json::from_value(json!({"domain":"symbol","operation":{"op":"convert_to_symbol","name":"小骑士","layerIds":ids,"origin":[0,0]}})).unwrap(),
		})
		.unwrap();
	studio.settle().await;
	let animation = studio.editor.read_timeline().unwrap().animation;
	let (&id, _) = animation.definitions.first_key_value().unwrap();
	let (&actor, _) = animation.instances.first_key_value().unwrap();
	let mut slots = vec![];
	let mut exposures = vec![];
	for (&(name, _, _, _), layer) in PARTS.iter().zip(ids) {
		let mut slot = json!({"id":name,"attachments":{(name):layer}});
		if matches!(name, "挥剑弧光" | "刀芒") {
			exposures.push(json!({"slot":name,"start":8000,"end":14000,"attachment":name}));
		} else {
			slot["defaultAttachment"] = json!(name);
		}
		slots.push(slot);
	}
	let mut samplers = vec![];
	let mut channels = vec![];
	for (joint, values) in [
		("上臂", [0.28, 0.05, -0.54, 0.24, 0.66, 0.48, 0.28]),
		("前臂", [-0.76, -1.13, -0.38, -0.29, -0.19, -0.32, -0.76]),
		("手腕", [-0.46, -0.71, -0.31, 0.13, 0.27, 0.02, -0.46]),
	] {
		channels.push(json!({"source":{"sampler":samplers.len()},"target":{"kind":"joint","joint":joint,"property":"rotation"}}));
		samplers.push(json!({"keys":[0,5000,8000,11000,14000,18000,24000],"values":values,"interpolation":"linear"}));
	}
	studio.timeline(json!([
		{"op":"setRig","definitionId":id,"rig":{"slots":slots,"joints":[{"id":"躯干","rest":{"translation":[-75,41]}},{"id":"上臂","parent":"躯干","rest":{"translation":[27,-35]}},{"id":"前臂","parent":"上臂","rest":{"translation":[48,0]}},{"id":"手腕","parent":"前臂","rest":{"translation":[46,0]}}],
		"parameters":{"腕X":{"type":"scalar","default":46},"腕Y":{"type":"scalar","default":6}},"twoBoneIk":[{"root":"上臂","mid":"前臂","tip":"手腕","clockwise":false,"weight":0,"target":{"x":"腕X","y":"腕Y"}}]}},
		{"op":"putClip","clipId":101,"clip":{"definitionId":id,"name":"挥剑","duration":24000,"samplers":samplers,"channels":channels,"exposures":exposures,"markers":[{"time":11000,"name":"sword_pass"}]}},
		{"op":"bindInstance","instanceId":actor,"clipId":101}
	])).await;
	for &(name, _, bones, _) in PARTS {
		let joints: Vec<_> = bones.split_whitespace().collect();
		let edit = serde_json::from_value(json!({"domain":"skin","definitionId":id,"binding":{"slot":name,"attachment":name},"operation":{"op":"auto_skin","joints":joints}})).unwrap();
		studio
			.editor
			.commit_skin(&AuthoringCommit { transaction: header(studio), edit })
			.unwrap_or_else(|error| panic!("{name}: {error}"));
	}
	studio
		.symbol(json!({"op":"editInstance", "instanceId":actor.0.to_string(),"transform":{"translation":[240,256]}}))
		.await;
	studio.editor.handle_message(NodeGraphMessage::SelectedNodesSet { nodes: vec![] });
	let mut doc = studio.editor.active_document().unwrap().1.clone();
	doc.document_ptz.pan = [-240., -225.].into();
	std::fs::write(PROJECT, doc.serialize_document()).unwrap();
}

#[test]
fn knight_swing() {
	run_editor_test(|| async {
		let mut studio = Studio::new().await;
		if std::env::var_os("GRAPHITE_WRITE_KNIGHT").is_some() {
			generate(&mut studio).await;
		}
		let project = std::fs::read_to_string(PROJECT).unwrap();
		studio.editor.handle_message(PortfolioMessage::OpenLegacyDocumentFile {
			document_name: Some("小骑士挥剑".into()),
			document_path: None,
			document_serialized_content: project,
		});
		studio.settle().await;
		let animation = studio.editor.read_timeline().unwrap().animation;
		let clip = &animation.clips[&ClipId(101)];
		assert_eq!(clip.duration.get(), animation.timebase.ticks_per_frame() * 24);
		let actor: InstanceId = *animation.instances.keys().next().unwrap();
		let player = export(&studio.save().await);
		assert!(player.markers("scene", 0, 24000, false).unwrap().any(|m| m.name == "sword_pass"));
		let mut worst = 0_f64;
		let mut count = 0;
		for frame in 0..24 {
			let tick = frame * 1000;
			let request = serde_json::from_value(json!({"instanceId":actor,"tick":tick})).unwrap();
			let poses = studio.editor.sample_timeline(&request).unwrap();
			let output = player.instance().sample("scene", f64::from(tick)).unwrap();
			let actual = pose(&output, actor.0, &[]);
			assert_eq!(poses[0].slots.len(), PARTS.len());
			for slot in &poses[0].slots {
				let art = actual.slot(&slot.id).unwrap();
				assert_eq!(slot.attachment.as_deref(), art.attachment);
				if art.attachment.is_none() {
					continue;
				}
				let reference = metric::polyline(acceptance::deformed_contours(slot).remove(0));
				let delivered = metric::delivered(&art.paths[0].contours[0], &art.points);
				assert_eq!(reference.len(), delivered.len());
				for (a, b) in reference.iter().zip(delivered) {
					worst = worst.max(a.distance(b));
				}
				count += 1;
			}
		}
		eprintln!("Knight: 24 frames, {count} contours, maximum {worst:.8} px");
		assert!(worst < 0.5);

		// Use a frame with existing rotation keys and a translated placement.
		use graphite_editor::messages::animation::contract::{RigGizmoCommit, RigGizmoDelta};
		studio.editor.handle_message(AnimationMessage::SubscribeView);
		let commit = RigGizmoCommit {
			transaction: header(&studio),
			instance_path: vec![actor],
			clip_id: ClipId(101),
			tick: 11000,
			delta: RigGizmoDelta::TwoBoneIkTarget {
				tip_joint_id: "手腕".into(),
				target_local: [20., -18.],
				weight: None,
			},
			record_keyframe: true,
		};
		let message = AnimationMessage::AutoKey {
			commit: Box::new(commit),
			create_clip: false,
			clip_name: "挥剑".into(),
		};
		reversible(&mut studio, message).await;
		let player = export(&studio.save().await);
		let frame = player.instance().sample("scene", 11000.).unwrap();
		let wrist = pose(&frame, actor.0, &[]).transform("手腕").unwrap();
		assert!(wrist.world.translation.distance([260., 238.].into()) < 0.5, "{wrist:?}");
	});
}
