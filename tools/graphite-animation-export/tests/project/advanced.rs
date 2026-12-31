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
