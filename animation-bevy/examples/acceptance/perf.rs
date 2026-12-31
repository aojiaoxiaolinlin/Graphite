use super::{Actor, SCALE};
use crate::support::{TICKS, measure};
use animation_bevy::{AnimationMeshSlots, Player, Value, build_slot_mesh};
use bevy::asset::Assets;
use bevy::mesh::Mesh;
use bevy::prelude::App;
use std::fs::File;
use std::hint::black_box;
use std::io::{BufWriter, Write};
use std::path::Path;

// Isolate slot conversion (including Lyon and the cache path) from sampling.
pub fn meshes(player: &Player, actors: &[Actor]) {
	let frames: Vec<_> = TICKS
		.iter()
		.map(|&tick| {
			actors
				.iter()
				.enumerate()
				.map(|(i, actor)| {
					let mut host = player.instance();
					host.set_display_scale(SCALE).unwrap();
					host.set_parameter(&actor.wind, Value::Scalar((i + 1) as f64)).unwrap();
					host.sample(&actor.clip, tick.into()).unwrap()
				})
				.collect::<Vec<_>>()
		})
		.collect();
	measure(&format!("Bevy x{} build_slot_mesh", actors.len()), |tick| {
		for frame in &frames[TICKS.binary_search(&tick).unwrap()] {
			for (order, slot) in frame.poses().flat_map(|pose| pose.slots()).enumerate() {
				black_box(build_slot_mesh(slot, order as f32 * 0.01, false).unwrap());
			}
		}
	});
}

// Capture one cycle of Bevy's interleaved position/normal/RGBA and u32 index
// buffers in draw order. The EGL probe replays these bytes without disk I/O
// in the timed interval. Each frame ends with a zero vertex buffer length.
pub fn capture(app: &mut App, actors: &[Actor], dir: &Path) {
	let mut output = BufWriter::new(File::create(dir.join(format!("mesh-{}.bin", actors.len()))).unwrap());
	for tick in TICKS {
		for actor in actors {
			app.world_mut().get_mut::<animation_bevy::AnimationPlayer2d>(actor.entity).unwrap().seek_tick(tick.into());
		}
		app.update();
		write_frame(app, actors, &mut output);
	}
	output.flush().unwrap();
}

pub fn write_frame(app: &App, actors: &[Actor], output: &mut impl Write) {
	let world = app.world();
	for actor in actors {
		let slots = world.get::<AnimationMeshSlots>(actor.entity).unwrap();
		for slot in &actor.state(world).slots {
			let binding = &slots.slots[&(slot.pose_path.clone(), slot.slot_id.clone())];
			if !binding.visible {
				continue;
			}
			let mesh = world.resource::<Assets<Mesh>>().get(&binding.mesh).unwrap();
			let vertices = mesh.create_packed_vertex_buffer_data();
			let indices = mesh.get_index_buffer_bytes().unwrap();
			assert_eq!(vertices.len(), 40 * binding.vertex_count);
			assert_eq!(indices.len(), 12 * binding.triangle_count);
			for data in [vertices.as_slice(), indices] {
				output.write_all(&u32::try_from(data.len()).unwrap().to_ne_bytes()).unwrap();
				output.write_all(data).unwrap();
			}
		}
	}
	output.write_all(&0_u32.to_ne_bytes()).unwrap();
}
