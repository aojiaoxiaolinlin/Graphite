#[path = "project/acceptance.rs"]
mod acceptance;
#[path = "project/advanced.rs"]
mod advanced;
#[path = "project/blank.rs"]
mod blank;
#[path = "project/fixture.rs"]
mod fixture;
#[path = "project/geometry.rs"]
mod geometry;
#[path = "project/knight.rs"]
mod knight;
#[path = "project/metric.rs"]
mod metric;
#[path = "project/reference.rs"]
mod reference;
#[path = "project/sleeve.rs"]
mod sleeve;

use animation_asset::{AssetCodec, Binary, Value};
use animation_player::{Frame, Player};
use fixture::{Studio, Swing};
use serde_json::json;
use std::fs;
use std::process::Command;

fn export(bytes: &[u8]) -> Player {
	Player::compile(Binary::decode(&export_binary(bytes)).unwrap()).unwrap()
}

fn export_binary(bytes: &[u8]) -> Vec<u8> {
	let dir = tempfile::tempdir().unwrap();
	let file = dir.path().join("swing.graphite");
	let output = file.with_extension("g2da");
	fs::write(&file, bytes).unwrap();
	let run = Command::new(env!("CARGO_BIN_EXE_graphite-animation-export")).arg(&file).arg(&output).output().unwrap();
	assert!(run.status.success(), "{}", String::from_utf8_lossy(&run.stderr));
	fs::read(output).unwrap()
}

const LEGACY: &str = include_str!("../../../editor/src/messages/portfolio/document/storage_tests/fixtures/swing.graphite");

#[test]
fn missing_targets_and_cycles_identify_the_bad_reference() {
	let dir = tempfile::tempdir().unwrap();
	let file = dir.path().join("broken.graphite");
	let output = file.with_extension("g2da");
	fs::write(&output, b"previous").unwrap();
	for (pointer, value, expected) in [
		("/instances/20/definitionId", json!(999), "InstanceId(20) references missing definition DefinitionId(999)"),
		("/instances/40/definitionId", json!(2), "hand [2] -> sword [3] -> hand [2]"),
		("/clips/103/children/0/clip", json!(999), "child clip: 999"),
		("/definitions/3/layerId", json!(999), "DefinitionId(3): missing source group layer 999"),
		("/definitions/3/rig/slots/0/attachments/steel", json!(999), "slot 'bladeArt' attachment 'steel': attachment layer 999"),
		("/definitions/3/rig/skins", json!({"night":{"bladeArt":"missing"}}), "attachment: missing"),
	] {
		let mut project: serde_json::Value = serde_json::from_str(LEGACY).unwrap();
		let (parent, key) = pointer.rsplit_once('/').unwrap();
		project["animation"].pointer_mut(parent).unwrap()[key] = value;
		fs::write(&file, project.to_string()).unwrap();
		let run = Command::new(env!("CARGO_BIN_EXE_graphite-animation-export")).arg(&file).arg(&output).output().unwrap();
		let stderr = String::from_utf8_lossy(&run.stderr);
		assert!(!run.status.success() && stderr.contains(expected), "{stderr}");
		assert_eq!(fs::read(&output).unwrap(), b"previous");
	}
}

#[test]
fn legacy_embedded_tracks_animate_an_instance_about_its_pivot() {
	let mut project: serde_json::Value = serde_json::from_str(LEGACY).unwrap();
	project["animation"]["definitions"]["4"]["origin"] = json!([2, 1]);
	let clip = &mut project["animation"]["clips"]["103"];
	clip["samplers"] = json!([
		{"keys":[0,12000],"values":[1,2],"interpolation":"hold"},
		{"keys":[0,24000],"values":[1,3],"interpolation":"cubic_bezier","handles":[[[0.25,0.25],[0.75,0.75]]]}
	]);
	for (i, property) in ["x", "scaleY"].into_iter().enumerate() {
		clip["channels"]
			.as_array_mut()
			.unwrap()
			.push(json!({"source":{"sampler":i},"target":{"kind":"instance","instance":40,"property":property}}));
	}
	clip["children"][0] = json!({"instance":40,"clip":104,"start":8000,"end":14000,"mode":"fixed","offset":4500});
	let player = export(project.to_string().as_bytes());
	let actor = player.instance();
	let path = ["10", "20", "30", "40"];
	assert!(actor.sample("scene", 7999.).unwrap().pose(&path).is_none());
	let frame = actor.sample("scene", 12000.).unwrap();
	let glow = frame.pose(&path).unwrap();
	assert_eq!(glow.tick, 4500.);
	assert_eq!(glow.slot("light").unwrap().attachment, Some("lit"));
	assert!(glow.world.translation.abs_diff_eq(animation_player::DVec2::new(14., 2.), 1e-10));
	assert!(actor.sample("scene", 14000.).unwrap().pose(&path).is_none());
}

fn ambiguous_manifest_layer(bytes: &[u8]) {
	let dir = tempfile::tempdir().unwrap();
	let file = dir.path().join("shared.graphite");
	let manifest = file.with_extension("json");
	fs::write(&file, bytes).unwrap();
	let mut source: serde_json::Value = serde_json::from_str(include_str!("../examples/swing.json")).unwrap();
	source["definitions"][0]["slots"][0]["attachments"][0]["layer"] = json!("ink");
	fs::write(&manifest, source.to_string()).unwrap();
	let run = Command::new(env!("CARGO_BIN_EXE_graphite-animation-export"))
		.args([&file, &manifest, &file.with_extension("g2da")])
		.output()
		.unwrap();
	let error = String::from_utf8_lossy(&run.stderr);
	assert!(!run.status.success() && error.contains("ambiguous layer 'ink'") && error.contains("NodeId"), "{error}");
}

fn pose<'a>(frame: &'a Frame<'_>, id: u64, path: &[u64]) -> &'a animation_player::Pose<'a> {
	let ids: Vec<_> = std::iter::once(&id).chain(path).map(u64::to_string).collect();
	frame.pose(&ids.iter().map(String::as_str).collect::<Vec<_>>()).unwrap()
}

fn playback(player: &Player, swing: &Swing) {
	let [left, right] = swing.actors;
	let mut first = player.instance();
	let second = player.instance();
	for (tick, sleeve, light) in [
		(11000., "sleeve", 4000.),
		(12000., "smear", 5000.),
		(13000., "smear", 0.),
		(14000., "sleeve", 1000.),
		(20000., "sleeve", 1000.),
		(12000., "smear", 5000.),
	] {
		let frame = first.sample("scene", tick).unwrap();
		for id in swing.actors {
			assert_eq!(pose(&frame, id, &[]).slot("armArt").unwrap().attachment, Some(sleeve));
			assert_eq!(pose(&frame, id, &swing.path).tick, light);
		}
	}
	let actor = |id| format!("{id}/101");
	let a = first.sample(&actor(left), 12000.).unwrap();
	let b = second.sample(&actor(right), 12000.).unwrap();
	let sword = &swing.path[..2];
	assert_eq!(pose(&a, left, sword).transform("flame").unwrap().local.rotation, 0.25);
	assert_eq!(pose(&b, right, sword).transform("flame").unwrap().local.rotation, 0.5);
	first.set_time("flame", Some(18000.)).unwrap();
	let advance = first.sample(&actor(left), 12000.).unwrap();
	assert_eq!(pose(&advance, left, sword).transform("flame").unwrap().local.rotation, 0.125);
	assert_eq!(pose(&advance, left, sword).transform("tip"), pose(&a, left, sword).transform("tip"));
	assert_eq!(b, second.sample(&actor(right), 12000.).unwrap());
	let hits: Vec<_> = player.markers("scene", 11000, 14000, false).unwrap().map(|m| (m.tick, m.name)).collect();
	assert_eq!(hits, [(12000, "sword_pass")]);
	for _ in 0..5 {
		assert_eq!(first.sample(&actor(left), 12000.).unwrap(), advance);
		assert_eq!(player.markers(&actor(left), 12000, 12000, false).unwrap().count(), 0);
	}
}

fn public_ids(studio: &Studio, player: &Player, swing: &Swing) {
	let project = studio.editor.read_timeline().unwrap().animation;
	let asset = player.asset();
	assert_eq!(asset.ticks_per_second, project.timebase.ticks_per_second());
	assert_eq!(asset.definitions.len(), project.definitions.len() + 1);
	let definition = |id: &str| asset.definitions.iter().find(|d| d.id == id).unwrap();
	let scene = definition(&asset.root);
	assert_eq!(scene.instances.iter().map(|i| i.id.clone()).collect::<Vec<_>>(), swing.actors.map(|id| id.to_string()));
	for (id, instance) in &project.instances {
		let parent = instance.parent_definition_id.map(|key| definition(&key.0.to_string())).unwrap_or(scene);
		let output = parent.instances.iter().find(|i| i.id == id.0.to_string()).unwrap();
		assert_eq!(output.definition, instance.definition_id.0.to_string());
	}
	for (id, source) in &project.clips {
		let owner = definition(&source.definition_id.0.to_string());
		let clip = owner.clips.iter().find(|clip| clip.name == id.0.to_string()).unwrap();
		assert_eq!(clip.duration, source.duration.get());
		assert!(clip.markers.iter().map(|m| (m.time, &m.name)).eq(source.timeline.markers.iter().map(|m| (m.time, &m.name))));
	}
	let sword = definition(&swing.definitions[2].to_string());
	assert_eq!(sword.sockets[0].id, "tip");
	assert_eq!(sword.sockets[0].joint, "blade");
	assert_eq!(sword.slots[1].attachments.len(), 1);
}

#[test]
fn edited_swing_matches_the_reopened_editor() {
	run_editor_test(edited_swing);
}

fn run_editor_test<F: Future<Output = ()>>(test: impl FnOnce() -> F + Send + 'static) {
	// The unoptimized editor and its graph evaluator exceed libtest's 2 MiB stack.
	std::thread::Builder::new()
		.stack_size(8 * 1024 * 1024)
		.spawn(move || {
			let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
			runtime.block_on(async { tokio::time::timeout(std::time::Duration::from_secs(90), test()).await.unwrap() });
		})
		.unwrap()
		.join()
		.unwrap();
}

async fn edited_swing() {
	let mut studio = Studio::new().await;
	let swing = fixture::swing(&mut studio).await;
	let original = export(&studio.save().await);
	public_ids(&studio, &original, &swing);
	playback(&original, &swing);
	studio
		.symbol(json!({"op":"editDefinition","definitionId":swing.definitions[2].to_string(),
			"edits":[{"layerId":swing.steel.to_string(),"transform":{"translate":[1,0]},"fill":"#ff9933"}]}))
		.await;
	// Mirror after the edit, which translates the blade in document coordinates.
	studio
		.symbol(json!({"op":"editInstance", "instanceId":swing.actors[1].to_string(), "transform":{"translation":[100,0],"scale":[-1,1]}}))
		.await;
	studio
		.timeline(json!([{"op":"setOverrides","instanceId":swing.actors[0],"offsets":[{"path":swing.path,"offset":0}]}]))
		.await;
	let data = studio.save().await;
	studio.reopen(data.clone()).await;
	ambiguous_manifest_layer(&data);
	let edited = export(&data);
	public_ids(&studio, &edited, &swing);
	geometry::compare(&studio, &swing, &edited);
	let mut instance = edited.instance();
	instance.set_parameter(&format!("{}.wind", swing.actors[0]), Value::Scalar(1.)).unwrap();
	let frame = instance.sample("scene", 12000.).unwrap();
	for (id, tick) in swing.actors.into_iter().zip([4000., 5000.]) {
		assert_eq!(pose(&frame, id, &swing.path).tick, tick);
		let sword = pose(&frame, id, &swing.path[..2]);
		assert_eq!(sword.slot("bladeArt").unwrap().paths[0].fill, Some([255, 153, 51, 255]));
	}
}
