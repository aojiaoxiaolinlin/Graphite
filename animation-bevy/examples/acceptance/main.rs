//! Run via animation-bevy/acceptance.py. Test-only modules share the reference
//! schema and distance metric with the exporter, without linking the editor.
#[path = "../../../tools/graphite-animation-export/tests/project/metric.rs"]
mod metric;
mod outline;
mod perf;
#[path = "../../../tools/graphite-animation-export/tests/project/reference.rs"]
mod reference;
#[path = "../../../animation-runtime/animation-bench/examples/support/mod.rs"]
mod support;

use animation_bevy::*;
use animation_player::Frame;
use bevy::asset::{AssetPlugin, Assets};
use bevy::ecs::message::Messages;
use bevy::mesh::{Mesh, Mesh2d};
use bevy::prelude::{App, Entity, MinimalPlugins, Transform, World};
use metric::SCALE;
use reference::{RunSwing, Sample};
use std::fs;
use std::path::PathBuf;
use support::{TICKS, live_bytes, measure};

struct Actor {
	entity: Entity,
	tip: Entity,
	wind: String,
	clip: String,
}

impl Actor {
	fn spawn(world: &mut World, asset: bevy::asset::Handle<CompiledAnimation>, sample: &Sample, wind_value: f64) -> Self {
		let wind = format!("{}.wind", sample.actor);
		let clip = format!("{}/101", sample.actor);
		let player = AnimationPlayer2d::new(asset, &clip)
			.with_tick(11000.)
			.with_paused(true)
			.with_display_scale(SCALE)
			.with_parameter(&wind, Value::Scalar(wind_value));
		let entity = world.spawn((player, AnimationPoseState::default(), AnimationMeshSlots::default())).id();
		let tracker = AnimationSocketTracker::transform(entity, sample.poses[2].path.clone(), "tip");
		let tip = world.spawn((tracker, Transform::default())).id();
		Self { entity, tip, wind, clip }
	}

	fn state<'a>(&self, world: &'a World) -> &'a AnimationPoseState {
		let state = world.get::<AnimationPoseState>(self.entity).unwrap();
		assert!(state.last_error.is_none(), "{:?}", state.last_error);
		state
	}

	fn point(&self, world: &World) -> DVec2 {
		let v = world.get::<Transform>(self.tip).unwrap().translation;
		DVec2::new(v.x.into(), v.y.into())
	}
}

#[derive(Default)]
struct Results {
	outline: outline::Errors,
	tips: [f64; 3],
	reused: usize,
	fallbacks: usize,
}

impl Results {
	fn check(&mut self, world: &World, actor: &Actor, sample: &Sample, frame: &Frame) {
		let state = actor.state(world);
		let slots = world.get::<AnimationMeshSlots>(actor.entity).unwrap();
		assert_eq!(state.poses.len(), sample.poses.len() + 1);
		assert_eq!(frame.poses().count(), state.poses.len());
		let mut order = 0;
		for expected in &sample.poses {
			let path: Vec<_> = expected.path.iter().map(String::as_str).collect();
			let pose = frame.pose(&path).unwrap();
			let bevy = &state.poses[&expected.path];
			assert_eq!(pose.definition, expected.definition);
			assert_eq!(bevy.definition, expected.definition);
			assert_eq!(pose.tick, expected.tick);
			assert_eq!(bevy.tick, expected.tick);
			assert_eq!(pose.slots().len(), expected.slots.len());
			for (slot, art) in expected.slots.iter().zip(pose.slots()) {
				let output = &state.slots[order];
				let binding = slots.get(&path, &slot.id).unwrap();
				assert_eq!(output.pose_path, expected.path);
				assert_eq!(output.slot_id, slot.id);
				assert_eq!(art.id, slot.id);
				assert_eq!(art.attachment, slot.attachment.as_deref());
				assert_eq!(output.attachment, slot.attachment);
				assert_eq!(binding.attachment, slot.attachment);
				assert_eq!(binding.visible, slot.attachment.is_some());
				assert_eq!((binding.draw_order, output.draw_order), (order, order));
				let surface = binding.entity.unwrap();
				let rendered = world.get::<AnimationSlotSurface>(surface).unwrap();
				assert_eq!(rendered.source, actor.entity);
				assert_eq!(rendered.pose_path, expected.path);
				assert_eq!(rendered.slot_id, slot.id);
				assert_eq!(rendered.attachment, slot.attachment);
				assert_eq!(rendered.draw_order, order);
				assert_eq!(rendered.visible, binding.visible);
				assert_eq!(world.get::<Mesh2d>(surface).unwrap().0, binding.mesh);
				assert_eq!(
					world.get::<Transform>(surface).unwrap().translation.z,
					order as f32 * world.resource::<AnimationBevyConfig>().slot_z_step
				);
				order += 1;
				if slot.attachment.as_deref() == Some("sleeve") {
					if sample.flipped == 0 {
						assert!(matches!(art.mesh, MeshPose::Reuse { .. }));
						assert_eq!(binding.mesh_mode, SlotMeshMode::ReusedCache);
						assert_eq!(binding.triangle_count, 72);
						self.reused += 1;
					} else {
						assert_eq!(art.mesh, MeshPose::Retessellate(MeshFallback::FlippedOrDegenerate));
						assert_eq!(binding.mesh_mode, SlotMeshMode::Retessellated(Some(RetessellationReason::FlippedOrDegenerate)));
						self.fallbacks += 1;
					}
				}
				if binding.visible {
					let mesh = world.resource::<Assets<Mesh>>().get(&binding.mesh).unwrap();
					self.outline.compare(slot, art, mesh);
				} else {
					assert!(art.paths.is_empty());
					assert_eq!(binding.triangle_count, 0);
				}
			}
		}
		assert_eq!(order, state.slots.len());
		let path = &sample.poses[2].path;
		let sword = frame.pose(&path.iter().map(String::as_str).collect::<Vec<_>>()).unwrap();
		let flame = sword.transform("flame").unwrap().local.rotation;
		assert!((flame - sample.flame).abs() < 1e-6);
		assert_eq!(state.poses[path].transforms["flame"].local.rotation, flame);
		self.check_tip(sample.tip.into(), sword.transform("tip").unwrap().world.translation, actor.point(world));
	}

	fn check_tip(&mut self, editor: DVec2, player: DVec2, bevy: DVec2) {
		for (max, error) in self.tips.iter_mut().zip([editor.distance(player), editor.distance(bevy), player.distance(bevy)]) {
			let px = error * SCALE;
			assert!(px < 0.5);
			*max = max.max(px);
		}
	}
}

fn controls(app: &mut App, actors: &[Actor], samples: &[Sample], player: &Player) {
	for (i, actor) in actors.iter().enumerate() {
		let mut host = app.world_mut().get_mut::<AnimationPlayer2d>(actor.entity).unwrap();
		host.set_parameter(&actor.wind, Value::Scalar((i + 1) as f64));
		host.seek_tick(11000.);
		host.advance_ticks(3000.);
	}
	app.update();
	let hits: Vec<_> = app.world_mut().resource_mut::<Messages<AnimationMarkerEvent>>().drain().collect();
	assert_eq!(hits.len(), 2);
	for actor in actors {
		assert!(
			hits.iter()
				.any(|hit| hit.entity == actor.entity && hit.clip == actor.clip && hit.tick == 12000 && hit.name == "sword_pass")
		);
		app.world_mut().get_mut::<AnimationPlayer2d>(actor.entity).unwrap().seek_tick(12000.);
	}
	app.update();
	let flame = |world: &World, i: usize| actors[i].state(world).poses[&samples[i].poses[2].path].transforms["flame"].local.rotation;
	assert_eq!((flame(app.world(), 0), flame(app.world(), 1)), (0.25, 0.5));
	let tips: Vec<_> = actors.iter().map(|actor| actor.point(app.world())).collect();
	let other = actors[1].state(app.world()).poses.clone();
	app.world_mut().get_mut::<AnimationPlayer2d>(actors[0].entity).unwrap().set_clock("flame", Some(18000.));
	let mut host = player.instance();
	let other_host = player.instance();
	let before = host.sample(&actors[0].clip, 12000.).unwrap();
	let before_other = other_host.sample(&actors[1].clip, 12000.).unwrap();
	host.set_time("flame", Some(18000.)).unwrap();
	let frame = host.sample(&actors[0].clip, 12000.).unwrap();
	let path: Vec<_> = samples[0].poses[2].path.iter().map(String::as_str).collect();
	assert_eq!(frame.pose(&path).unwrap().transform("flame").unwrap().local.rotation, 0.125);
	assert_eq!(frame.pose(&path).unwrap().transform("tip"), before.pose(&path).unwrap().transform("tip"));
	assert_eq!(other_host.sample(&actors[1].clip, 12000.).unwrap(), before_other);
	assert_eq!(player.markers("scene", 12000, 12000, false).unwrap().count(), 0);
	for _ in 0..5 {
		app.update();
		assert_eq!(flame(app.world(), 0), 0.125);
		assert_eq!(actors[1].state(app.world()).poses, other);
		assert!(actors.iter().map(|actor| actor.point(app.world())).eq(tips.iter().copied()));
		assert!(app.world().resource::<Messages<AnimationMarkerEvent>>().is_empty());
	}
}

fn verify(app: &mut App, actors: &[Actor], samples: &[Sample], player: &Player) {
	let mut results = Results::default();
	assert_eq!(samples.len(), 30);
	for (i, pair) in samples.as_chunks::<2>().0.iter().enumerate() {
		for (actor, sample) in actors.iter().zip(pair) {
			assert_eq!((sample.tick, sample.wind), (TICKS[i / 3], (i % 3) as u32));
			assert_eq!(actor.clip, format!("{}/101", sample.actor));
			let mut host = app.world_mut().get_mut::<AnimationPlayer2d>(actor.entity).unwrap();
			host.seek_tick(sample.tick.into());
			host.set_parameter(&actor.wind, Value::Scalar(sample.wind.into()));
		}
		app.update();
		for (actor, sample) in actors.iter().zip(pair) {
			let mut host = player.instance();
			host.set_display_scale(SCALE).unwrap();
			host.set_parameter(&actor.wind, Value::Scalar(sample.wind.into())).unwrap();
			let frame = host.sample(&actor.clip, sample.tick.into()).unwrap();
			results.check(app.world(), actor, sample, &frame);
		}
	}
	controls(app, actors, samples, player);
	assert_eq!((results.reused, results.fallbacks), (12, 6));
	let errors = results.outline;
	assert_eq!(errors.contours, 312);
	println!("30 poses, {} contours, {} reuses, {} flip fallbacks", errors.contours, results.reused, results.fallbacks);
	println!("max px: editor/player, editor/Bevy, player/Bevy");
	println!("tip {:?}, outline {:?}", results.tips, [errors.editor_player, errors.editor_bevy, errors.player_bevy]);
}

fn check_swap(before: &AnimationPoseState, after: &AnimationPoseState) {
	// Includes every instance path, definition, parameter, joint and socket, down to the sword tip.
	assert_eq!(before.poses, after.poses);
	assert_eq!(before.slots.len(), after.slots.len());
	let mut changed = 0;
	for (old, new) in before.slots.iter().zip(&after.slots) {
		assert_eq!(old.pose_path, new.pose_path);
		assert_eq!(old.slot_id, new.slot_id);
		assert_eq!(old.draw_order, new.draw_order);
		if old.slot_id == "armArt" {
			assert_ne!(old.attachment, new.attachment);
			assert_ne!(old.fill_color, new.fill_color);
			changed += 1;
		} else {
			assert_eq!(old.attachment, new.attachment);
		}
	}
	assert_eq!(changed, 1);
}

fn staggered_markers(app: &mut App, actors: &[Actor; 2], samples: &[RunSwing], player: &Player) {
	// Keep the authored 5000-tick swing offset. Center the 12000-tick upper
	// layer on the base clip's sword_pass, including on the second lap.
	for (i, actor) in actors.iter().enumerate() {
		let mut host = app.world_mut().get_mut::<AnimationPlayer2d>(actor.entity).unwrap();
		host.looping = true;
		host.seek_tick(6999. + i as f64 * 5000.);
	}
	let mut hits = 0;
	let steps = [
		(0, None),
		(1, Some((1, 12000))),
		(0, None),
		(4999, None),
		(1, Some((0, 12000))),
		(19000, Some((1, 36000))),
		(5000, Some((0, 36000))),
	];
	let mut elapsed = 0.;
	for (delta, expected) in steps {
		elapsed += f64::from(delta);
		let mut runtime = Vec::new();
		for (i, actor) in actors.iter().enumerate() {
			let mut host = app.world_mut().get_mut::<AnimationPlayer2d>(actor.entity).unwrap();
			let from = host.tick as u64;
			host.advance_ticks(f64::from(delta));
			let tick = host.tick;
			let rig = host.rig_mut(&[&samples[i].sample.actor]);
			rig.layers.get_mut("lower").unwrap().tick = Some(elapsed + i as f64 * 3000.);
			rig.layers.get_mut("upper").unwrap().tick = Some((tick % 24000. - 6000.).clamp(0., 12000.));
			for hit in player.markers(&actor.clip, from, host.tick as u64, true).unwrap() {
				runtime.push(AnimationMarkerEvent {
					entity: actor.entity,
					clip: actor.clip.clone(),
					name: hit.name.to_owned(),
					tick: hit.tick,
				});
			}
		}
		app.update();
		let events: Vec<_> = app.world_mut().resource_mut::<Messages<AnimationMarkerEvent>>().drain().collect();
		assert_eq!(events, runtime);
		if let Some((index, tick)) = expected {
			let actor = &actors[index];
			let hero = actor.state(app.world()).pose(&[&samples[index].sample.actor]).unwrap();
			assert!(hero.transforms["wrist"].local.rotation.abs() < 1e-6);
			assert_eq!(events.len(), 1);
			let event = &events[0];
			assert_eq!((event.entity, &event.clip, event.name.as_str(), event.tick), (actor.entity, &actor.clip, "sword_pass", tick));
			hits += 1;
		} else {
			assert!(events.is_empty());
		}
	}
	println!("sword_pass: {hits}/4 events at 12000 and 36000, staggered by 5000 ticks, 0 duplicates on pause or seek");
}

fn verify_run_swing(directory: &std::path::Path) {
	let samples: Vec<RunSwing> = serde_json::from_slice(&fs::read(directory.join("run-swing.json")).unwrap()).unwrap();
	assert_eq!(samples.len(), 12);
	let bytes = fs::read(directory.join("run-swing.g2da")).unwrap();
	let asset = CompiledAnimation::from_binary_bytes(&bytes).unwrap();
	assert_eq!(asset.player().asset().version, 1);
	let mut app = App::new();
	app.add_plugins((MinimalPlugins, AssetPlugin::default(), AnimationBevyPlugin));
	let handle = app.world_mut().resource_mut::<Assets<CompiledAnimation>>().add(asset.clone());
	let actors = [0, 1].map(|i| Actor::spawn(app.world_mut(), handle.clone(), &samples[i].sample, 1.));
	assert_ne!(actors[0].clip, actors[1].clip);
	let mut capture = fs::File::create(directory.join("run-swing.bin")).unwrap();
	let mut results = Results::default();
	let mut swaps = 0;
	let mut hand_error = 0_f64;
	for (round, pair) in samples.as_chunks::<2>().0.iter().enumerate() {
		assert_ne!(pair[0].sample.wind, pair[1].sample.wind);
		assert_ne!(pair[0].aim, pair[1].aim);
		assert_ne!(pair[0].leg, pair[1].leg);
		assert_ne!(pair[0].wrist, pair[1].wrist);
		let before = (round % 2 == 1).then(|| actors.each_ref().map(|actor| (actor.state(app.world()).clone(), actor.point(app.world()))));
		for (actor, case) in actors.iter().zip(pair) {
			let mut host = app.world_mut().get_mut::<AnimationPlayer2d>(actor.entity).unwrap();
			let id = &case.sample.actor;
			assert_eq!(host.asset, handle);
			assert_eq!(actor.clip, format!("{id}/101"));
			host.seek_tick(case.sample.tick.into());
			host.set_parameter(&actor.wind, Value::Scalar(case.sample.wind.into()));
			host.set_parameter(format!("{id}.aimX"), Value::Scalar(case.aim[0]));
			host.set_parameter(format!("{id}.aimY"), Value::Scalar(case.aim[1]));
			*host.rig_mut(&[id]) = serde_json::from_value(case.controls.clone()).unwrap();
		}
		app.update();
		assert!(app.world().resource::<Messages<AnimationMarkerEvent>>().is_empty());
		perf::write_frame(&app, &actors, &mut capture);
		for (i, (actor, case)) in actors.iter().zip(pair).enumerate() {
			let id = &case.sample.actor;
			let state = actor.state(app.world());
			let skin = ["day", "night"][(round + i) % 2];
			assert_eq!(state.slot(&[id], "armArt").unwrap().attachment.as_deref(), Some(skin));
			let hero = state.pose(&[id]).unwrap();
			let wrist = &hero.transforms["wrist"];
			let target = hero.world.transform_point2(case.aim.into());
			let error = wrist.world.translation.distance(target) * SCALE;
			assert!(error < 0.5);
			hand_error = hand_error.max(error);
			assert!((hero.transforms["leg"].local.rotation - case.leg).abs() < 1e-6);
			assert!((wrist.local.rotation - case.wrist).abs() < 1e-6);
			let mut instance = asset.player().instance();
			instance.set_display_scale(SCALE).unwrap();
			instance.set_parameter(&actor.wind, Value::Scalar(case.sample.wind.into())).unwrap();
			instance.set_parameter(&format!("{id}.aimX"), Value::Scalar(case.aim[0])).unwrap();
			instance.set_parameter(&format!("{id}.aimY"), Value::Scalar(case.aim[1])).unwrap();
			instance.set_rig(&[id], &serde_json::from_value(case.controls.clone()).unwrap()).unwrap();
			let frame = instance.sample(&actor.clip, case.sample.tick.into()).unwrap();
			results.check(app.world(), actor, &case.sample, &frame);
			assert_eq!(frame.pose(&[id]).unwrap().transform("wrist").unwrap().world, wrist.world);
			if let Some(before) = &before {
				check_swap(&before[i].0, state);
				assert_eq!(before[i].1, actor.point(app.world()));
				swaps += 1;
			}
		}
	}
	assert_eq!(swaps, 6);
	let errors = results.outline;
	assert_eq!(errors.contours, 72);
	println!(
		"run+swing: 2 actors sharing G2DA v1 ({} bytes), {} poses, {} contours, hand target max {hand_error} px",
		bytes.len(),
		samples.len(),
		errors.contours
	);
	println!("{swaps}/6 skin swaps: public IDs, draw order and world tip stable");
	println!("max px: editor/player, editor/Bevy, player/Bevy");
	println!("tip {:?}, outline {:?}", results.tips, [errors.editor_player, errors.editor_bevy, errors.player_bevy]);
	staggered_markers(&mut app, &actors, &samples, asset.player());
}

fn verify_blank(directory: &std::path::Path) {
	let poses: Vec<reference::AuthoredPose> = serde_json::from_slice(&fs::read(directory.join("blank.json")).unwrap()).unwrap();
	assert_eq!(poses.len(), 24);
	let asset = CompiledAnimation::from_binary_bytes(&fs::read(directory.join("blank.g2da")).unwrap()).unwrap();
	assert_eq!(asset.player().asset().version, 1);
	let mut app = App::new();
	app.add_plugins((MinimalPlugins, AssetPlugin::default(), AnimationBevyPlugin));
	let handle = app.world_mut().resource_mut::<Assets<CompiledAnimation>>().add(asset.clone());
	let host = AnimationPlayer2d::new(handle, "scene").with_paused(true).with_display_scale(SCALE);
	let scene = app.world_mut().spawn((host, AnimationPoseState::default(), AnimationMeshSlots::default())).id();
	let trackers = [0, 1].map(|i| {
		let tracker = AnimationSocketTracker::transform(scene, [poses[i].actor.clone()], "剑尖");
		app.world_mut().spawn((tracker, Transform::default())).id()
	});
	let mut player = asset.player().instance();
	player.set_display_scale(SCALE).unwrap();
	let mut results = Results::default();
	for (index, pair) in poses.as_chunks::<2>().0.iter().enumerate() {
		let tick = index as u32 * 1000;
		app.world_mut().get_mut::<AnimationPlayer2d>(scene).unwrap().seek_tick(tick.into());
		app.update();
		let frame = player.sample("scene", tick.into()).unwrap();
		let world = app.world();
		let state = world.get::<AnimationPoseState>(scene).unwrap();
		assert!(state.last_error.is_none(), "{:?}", state.last_error);
		let bindings = world.get::<AnimationMeshSlots>(scene).unwrap();
		for (expected, tracker) in pair.iter().zip(trackers) {
			assert_eq!(expected.tick, tick);
			let path = [expected.actor.as_str()];
			let pose = frame.pose(&path).unwrap();
			assert_eq!(pose.slots().len(), expected.slots.len());
			for (slot, art) in expected.slots.iter().zip(pose.slots()) {
				let binding = bindings.get(&path, &slot.id).unwrap();
				assert_eq!(art.id, slot.id);
				assert_eq!(art.attachment, slot.attachment.as_deref());
				assert_eq!(binding.attachment, slot.attachment);
				assert_eq!(binding.visible, slot.attachment.is_some());
				if slot.id != "weapon" {
					// Auto-skin caches only the rest pose. IK bends both halves of the sleeve.
					assert_eq!(binding.mesh_mode, SlotMeshMode::Retessellated(Some(RetessellationReason::Pose)));
				}
				if binding.visible {
					let mesh = world.resource::<Assets<Mesh>>().get(&binding.mesh).unwrap();
					results.outline.compare(slot, art, mesh);
				} else {
					assert_eq!(binding.triangle_count, 0);
				}
			}
			let tip = world.get::<Transform>(tracker).unwrap().translation;
			results.check_tip(expected.tip.into(), pose.transform("剑尖").unwrap().world.translation, DVec2::new(tip.x.into(), tip.y.into()));
		}
	}
	let errors = results.outline;
	assert_eq!(errors.contours, 64);
	println!(
		"blank: 12 frames, 24 poses, {} contours at {SCALE} px/unit, max px editor/player, editor/Bevy, player/Bevy",
		errors.contours
	);
	println!("tip {:?}, outline {:?}", results.tips, [errors.editor_player, errors.editor_bevy, errors.player_bevy]);
}

fn main() {
	let dir = PathBuf::from(std::env::args_os().nth(1).expect("directory with editor.json and swing.g2da"));
	if std::env::args_os().nth(2).as_deref() == Some(std::ffi::OsStr::new("--blank")) {
		return verify_blank(&dir);
	}
	let samples: Vec<Sample> = serde_json::from_slice(&fs::read(dir.join("editor.json")).unwrap()).unwrap();
	let bytes = fs::read(dir.join("swing.g2da")).unwrap();
	measure("Bevy binary load", |_| CompiledAnimation::from_binary_bytes(&bytes).unwrap());
	let asset = CompiledAnimation::from_binary_bytes(&bytes).unwrap();
	for count in [1, 2] {
		let mut app = App::new();
		app.add_plugins((MinimalPlugins, AssetPlugin::default(), AnimationBevyPlugin));
		let handle = app.world_mut().resource_mut::<Assets<CompiledAnimation>>().add(asset.clone());
		for _ in 0..5 {
			app.update();
		}
		let before = live_bytes();
		let actors: Vec<_> = samples[..count]
			.iter()
			.enumerate()
			.map(|(i, sample)| Actor::spawn(app.world_mut(), handle.clone(), sample, (i + 1) as f64))
			.collect();
		let initial = live_bytes();
		for _ in 0..5 {
			app.update();
		}
		let resident = live_bytes() - before;
		println!("Bevy x{count} spawn {} B, with pose + mesh {resident} B", initial - before);
		measure(&format!("Bevy x{count} update"), |tick| {
			for actor in &actors {
				app.world_mut().get_mut::<AnimationPlayer2d>(actor.entity).unwrap().seek_tick(tick.into());
			}
			app.update();
		});
		perf::meshes(asset.player(), &actors);
		perf::capture(&mut app, &actors, &dir);
		if count == 2 {
			verify(&mut app, &actors, &samples, asset.player());
		}
	}
	verify_run_swing(&dir);
}
