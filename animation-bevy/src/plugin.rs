use crate::asset::{CompiledAnimation, CompiledAnimationLoader};
use crate::components::{
	AnimationMarkerEvent, AnimationMeshSlots, AnimationPlayer2d, AnimationPoseState, AnimationSlotSurface, AnimationSocketFollower, AnimationSocketTracker,
	SampledPose, SampledSlot, SampledTransform, SlotMeshMode, SlotRenderBinding, SocketTarget,
};
use crate::tessellation::{MeshBuildScratch, build_slot_mesh, clear_mesh_in_place, empty_mesh, update_slot_mesh_in_place};
use animation_asset::Definition;
use animation_player::{DAffine2, Frame, Layer, Player, Pose, SampleScratch};
use bevy::app::{App, Plugin, Update};
use bevy::asset::{AssetApp, Assets};
use bevy::ecs::entity::Entity;
use bevy::ecs::message::MessageWriter;
use bevy::ecs::resource::Resource;
use bevy::ecs::schedule::{IntoScheduleConfigs, SystemSet};
use bevy::ecs::system::{Commands, Local, Query, Res, ResMut};
use bevy::math::{Quat, Vec3};
use bevy::mesh::{Mesh, Mesh2d};
use bevy::time::Time;
use bevy::transform::components::Transform;
use std::collections::{BTreeMap, BTreeSet};

/// Global configuration for [`AnimationBevyPlugin`].
#[derive(Resource, Debug, Clone)]
pub struct AnimationBevyConfig {
	/// When `true`, negates Y coordinates when converting from Y-down design units to Bevy Y-up world space.
	/// Defaults to `false` so coordinates match `animation-player` 1:1 in headless verification.
	pub flip_y: bool,
	/// Z spacing applied per slot in authored drawing order.
	pub slot_z_step: f32,
	/// When `true`, spawns and updates child entities with [`Mesh2d`] + [`AnimationSlotSurface`].
	pub spawn_slot_entities: bool,
	/// When `true` (default), reuses per-entity [`AnimationPoseState`] containers, tessellation scratch,
	/// and Bevy [`Mesh`] vertex/index buffers in place to minimize per-frame heap allocations.
	pub reuse_buffers: bool,
}

impl Default for AnimationBevyConfig {
	fn default() -> Self {
		Self {
			flip_y: false,
			slot_z_step: 0.01,
			spawn_slot_entities: true,
			reuse_buffers: true,
		}
	}
}

/// Ordered execution sets registered in [`Update`] by [`AnimationBevyPlugin`].
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AnimationSystemSet {
	Advance,
	Evaluate,
	SyncSockets,
}

/// Bevy plugin integrating Graphite's engine-agnostic `animation-player` runtime.
pub struct AnimationBevyPlugin;

impl Plugin for AnimationBevyPlugin {
	fn build(&self, app: &mut App) {
		app.init_resource::<AnimationBevyConfig>()
			.init_asset::<CompiledAnimation>()
			.init_asset_loader::<CompiledAnimationLoader>()
			.init_asset::<Mesh>()
			.add_message::<AnimationMarkerEvent>()
			.configure_sets(Update, (AnimationSystemSet::Advance, AnimationSystemSet::Evaluate, AnimationSystemSet::SyncSockets).chain())
			.add_systems(Update, advance_animations.in_set(AnimationSystemSet::Advance))
			.add_systems(Update, evaluate_animations.in_set(AnimationSystemSet::Evaluate))
			.add_systems(Update, sync_socket_trackers.in_set(AnimationSystemSet::SyncSockets));
	}
}

#[derive(Default)]
struct EvalScratch {
	mesh_scratch: MeshBuildScratch,
	path: Vec<String>,
	path_recycle: Vec<String>,
	slot_key: (Vec<String>, String),
}

fn advance_animations(
	time: Option<Res<Time>>,
	assets: Res<Assets<CompiledAnimation>>,
	mut players: Query<(Entity, &mut AnimationPlayer2d)>,
	mut markers: MessageWriter<AnimationMarkerEvent>,
) {
	let dt = time.map_or(0.0, |t| t.delta_secs_f64());
	for (entity, mut player_2d) in &mut players {
		let Some(compiled) = assets.get(&player_2d.asset) else {
			continue;
		};
		let tps = f64::from(compiled.ticks_per_second());
		if !player_2d.paused && dt > 0.0 {
			let speed = player_2d.speed;
			player_2d.tick += dt * tps * speed;
		}
		if let Some((from, to)) = player_2d.take_marker_range()
			&& let Ok(hits) = compiled.player().markers(&player_2d.clip, from, to, player_2d.looping)
		{
			for hit in hits {
				markers.write(AnimationMarkerEvent {
					entity,
					clip: player_2d.clip.clone(),
					name: hit.name.to_owned(),
					tick: hit.tick,
				});
			}
		}

		let root_paused = player_2d.paused;
		for track in &mut player_2d.tracks {
			if dt > 0.0 {
				track.advance_transition(dt);
			}
			if !root_paused && !track.paused && dt > 0.0 {
				track.tick += dt * tps * track.speed;
			}
			if let Some((from, to)) = track.take_marker_range()
				&& track.emit_markers
				&& track.weight > 0.0
				&& let Ok(hits) = compiled.player().markers(&track.clip, from, to, track.looping)
			{
				for hit in hits {
					markers.write(AnimationMarkerEvent {
						entity,
						clip: track.clip.clone(),
						name: hit.name.to_owned(),
						tick: hit.tick,
					});
				}
			}
		}
	}
}

#[allow(clippy::type_complexity, clippy::too_many_arguments)]
fn evaluate_animations(
	mut commands: Commands,
	config: Res<AnimationBevyConfig>,
	assets: Res<Assets<CompiledAnimation>>,
	mut meshes: ResMut<Assets<Mesh>>,
	mut query: Query<(Entity, &AnimationPlayer2d, Option<&mut AnimationPoseState>, Option<&mut AnimationMeshSlots>)>,
	mut surface_query: Query<(&mut AnimationSlotSurface, &mut Transform)>,
	mut eval_scratch: Local<EvalScratch>,
) {
	let mut scratch = SampleScratch::new();
	let mut defs_cache: BTreeMap<usize, BTreeMap<&str, &Definition>> = BTreeMap::new();
	for (entity, player_2d, pose_state, mesh_slots) in &mut query {
		let Some(compiled) = assets.get(&player_2d.asset) else {
			continue;
		};
		let player = compiled.player();
		let sample_result = sample_player_into(player, player_2d, &mut scratch);
		match sample_result {
			Ok(frame) => {
				let defs_by_id = defs_cache
					.entry(player as *const Player as usize)
					.or_insert_with(|| player.asset().definitions.iter().map(|d| (d.id.as_str(), d)).collect());

				if config.reuse_buffers {
					evaluate_entity_reused(
						entity,
						frame,
						defs_by_id,
						pose_state,
						mesh_slots,
						&config,
						&mut meshes,
						&mut commands,
						&mut surface_query,
						&mut eval_scratch,
					);
				} else {
					evaluate_entity_unreused(
						entity,
						frame,
						defs_by_id,
						pose_state,
						mesh_slots,
						&config,
						&mut meshes,
						&mut commands,
						&mut surface_query,
					);
				}
			}
			Err(err) => {
				let message = err.to_string();
				if let Some(mut state) = pose_state {
					state.last_error = Some(message);
				} else {
					commands.entity(entity).insert(AnimationPoseState {
						last_error: Some(message),
						..AnimationPoseState::default()
					});
				}
			}
		}
	}
}

#[allow(clippy::too_many_arguments)]
fn evaluate_entity_reused(
	entity: Entity,
	frame: &Frame<'_>,
	defs_by_id: &BTreeMap<&str, &Definition>,
	pose_state: Option<bevy::ecs::world::Mut<'_, AnimationPoseState>>,
	mut mesh_slots: Option<bevy::ecs::world::Mut<'_, AnimationMeshSlots>>,
	config: &AnimationBevyConfig,
	meshes: &mut Assets<Mesh>,
	commands: &mut Commands,
	surface_query: &mut Query<(&mut AnimationSlotSurface, &mut Transform)>,
	eval_scratch: &mut EvalScratch,
) {
	let generation = if let Some(slots_comp) = mesh_slots.as_deref_mut() {
		slots_comp.generation = slots_comp.generation.wrapping_add(1);
		slots_comp.generation
	} else {
		0
	};

	let mut owned_state = None;
	let mut pose_state = pose_state;
	let state: &mut AnimationPoseState = match pose_state.as_deref_mut() {
		Some(existing) => existing,
		None => owned_state.get_or_insert_with(AnimationPoseState::default),
	};
	state.last_error = None;

	eval_scratch.path.clear();
	let mut draw_order = 0usize;
	let mut visited_poses = 0usize;

	collect_pose_tree_reused(
		entity,
		frame,
		defs_by_id,
		&mut draw_order,
		&mut visited_poses,
		state,
		mesh_slots.as_deref_mut(),
		generation,
		config,
		meshes,
		commands,
		surface_query,
		eval_scratch,
	);

	// Truncate any extra slots from previous frames while preserving Vec capacity.
	state.slots.truncate(draw_order);
	// Drop any stale child poses only when a previously visible instance disappeared.
	if state.poses.len() > visited_poses {
		state.poses.retain(|path, _| frame_pose(frame, path).is_some());
	}

	if let Some(slots_comp) = mesh_slots.as_deref_mut() {
		for binding in slots_comp.slots.values_mut() {
			if binding.seen_generation != generation {
				binding.visible = false;
				binding.attachment = None;
				binding.mesh_mode = SlotMeshMode::Empty;
				binding.vertex_count = 0;
				binding.triangle_count = 0;
				if let Some(mut mesh) = meshes.get_mut(&binding.mesh) {
					clear_mesh_in_place(&mut mesh);
				}
				if let Some(slot_entity) = binding.entity
					&& let Ok((mut surface, _)) = surface_query.get_mut(slot_entity)
				{
					surface.visible = false;
					surface.attachment = None;
					surface.mesh_mode = SlotMeshMode::Empty;
				}
			}
		}
	}

	if let Some(new_state) = owned_state {
		commands.entity(entity).insert(new_state);
	}
}

#[allow(clippy::too_many_arguments)]
fn collect_pose_tree_reused(
	owner_entity: Entity,
	frame: &Frame<'_>,
	defs_by_id: &BTreeMap<&str, &Definition>,
	draw_order: &mut usize,
	visited_poses: &mut usize,
	state: &mut AnimationPoseState,
	mut mesh_slots: Option<&mut AnimationMeshSlots>,
	generation: u64,
	config: &AnimationBevyConfig,
	meshes: &mut Assets<Mesh>,
	commands: &mut Commands,
	surface_query: &mut Query<(&mut AnimationSlotSurface, &mut Transform)>,
	eval_scratch: &mut EvalScratch,
) {
	let Some(pose) = frame_pose(frame, &eval_scratch.path) else {
		return;
	};
	let Some(&definition) = defs_by_id.get(pose.definition) else {
		return;
	};
	*visited_poses += 1;

	update_sampled_pose_in_place(state, &eval_scratch.path, pose, definition);

	for slot in pose.slots() {
		let order = *draw_order;
		*draw_order += 1;
		let z_offset = order as f32 * config.slot_z_step;

		let built = if let Some(slots_comp) = mesh_slots.as_deref_mut() {
			copy_path_into(&eval_scratch.path, &mut eval_scratch.slot_key.0);
			eval_scratch.slot_key.1.clear();
			eval_scratch.slot_key.1.push_str(slot.id);

			let binding = if let Some(existing) = slots_comp.slots.get_mut(&eval_scratch.slot_key) {
				existing
			} else {
				let key = eval_scratch.slot_key.clone();
				slots_comp.slots.entry(key).or_insert(SlotRenderBinding {
					mesh: meshes.add(empty_mesh()),
					entity: None,
					draw_order: order,
					attachment: None,
					mesh_mode: SlotMeshMode::Empty,
					fill_color: None,
					stroke_color: None,
					visible: false,
					vertex_count: 0,
					triangle_count: 0,
					seen_generation: generation,
				})
			};

			let mesh_meta = {
				let mut mesh_asset = meshes.get_mut(&binding.mesh);
				update_slot_mesh_in_place(slot, z_offset, config.flip_y, mesh_asset.as_deref_mut(), &mut eval_scratch.mesh_scratch)
			};
			let built = match mesh_meta {
				Ok(built) => built,
				Err(err) => {
					state.last_error = Some(err.to_string());
					continue;
				}
			};

			let visible = slot.attachment.is_some() && built.triangle_count > 0;
			binding.seen_generation = generation;
			binding.draw_order = order;
			set_opt_str(&mut binding.attachment, slot.attachment);
			binding.mesh_mode = built.mode;
			binding.fill_color = built.fill_color;
			binding.stroke_color = built.stroke_color;
			binding.visible = visible;
			binding.vertex_count = built.vertex_count;
			binding.triangle_count = built.triangle_count;

			if binding.entity.is_none() && config.spawn_slot_entities {
				// Commands are deferred, so the query below cannot populate a new surface this frame.
				let surface = AnimationSlotSurface {
					source: owner_entity,
					pose_path: eval_scratch.path.clone(),
					slot_id: slot.id.to_owned(),
					draw_order: order,
					attachment: binding.attachment.clone(),
					mesh_mode: built.mode,
					fill_color: built.fill_color,
					stroke_color: built.stroke_color,
					visible,
				};
				binding.entity = Some(commands.spawn((Mesh2d(binding.mesh.clone()), Transform::from_xyz(0.0, 0.0, z_offset), surface)).id());
			} else if let Some(slot_entity) = binding.entity
				&& let Ok((mut surface, mut transform)) = surface_query.get_mut(slot_entity)
			{
				surface.draw_order = order;
				set_opt_str(&mut surface.attachment, slot.attachment);
				surface.mesh_mode = built.mode;
				surface.fill_color = built.fill_color;
				surface.stroke_color = built.stroke_color;
				surface.visible = visible;
				transform.translation.z = z_offset;
			}
			built
		} else {
			match update_slot_mesh_in_place(slot, z_offset, config.flip_y, None, &mut eval_scratch.mesh_scratch) {
				Ok(built) => built,
				Err(err) => {
					state.last_error = Some(err.to_string());
					continue;
				}
			}
		};

		if order < state.slots.len() {
			let existing = &mut state.slots[order];
			if existing.pose_path != eval_scratch.path {
				copy_path_into(&eval_scratch.path, &mut existing.pose_path);
			}
			if existing.slot_id != slot.id {
				existing.slot_id.clear();
				existing.slot_id.push_str(slot.id);
			}
			existing.draw_order = order;
			set_opt_str(&mut existing.attachment, slot.attachment);
			existing.world = slot.world;
			update_surface_sockets_in_place(&mut existing.surface_sockets, &slot.surface_sockets);
			existing.mesh_mode = built.mode;
			existing.fill_color = built.fill_color;
			existing.stroke_color = built.stroke_color;
			existing.vertex_count = built.vertex_count;
			existing.triangle_count = built.triangle_count;
		} else {
			let surface_sockets = slot.surface_sockets.iter().map(|s| (s.id.to_owned(), s.position)).collect();
			state.slots.push(SampledSlot {
				pose_path: eval_scratch.path.clone(),
				slot_id: slot.id.to_owned(),
				draw_order: order,
				attachment: slot.attachment.map(str::to_owned),
				world: slot.world,
				surface_sockets,
				mesh_mode: built.mode,
				fill_color: built.fill_color,
				stroke_color: built.stroke_color,
				vertex_count: built.vertex_count,
				triangle_count: built.triangle_count,
			});
		}
	}

	for child in &definition.instances {
		let mut seg = eval_scratch.path_recycle.pop().unwrap_or_default();
		seg.clear();
		seg.push_str(&child.id);
		eval_scratch.path.push(seg);
		collect_pose_tree_reused(
			owner_entity,
			frame,
			defs_by_id,
			draw_order,
			visited_poses,
			state,
			mesh_slots.as_deref_mut(),
			generation,
			config,
			meshes,
			commands,
			surface_query,
			eval_scratch,
		);
		if let Some(seg) = eval_scratch.path.pop() {
			eval_scratch.path_recycle.push(seg);
		}
	}
}

fn update_sampled_pose_in_place(state: &mut AnimationPoseState, path: &[String], pose: &Pose<'_>, definition: &Definition) {
	if let Some(existing) = state.poses.get_mut(path) {
		if existing.definition != pose.definition {
			existing.definition.clear();
			existing.definition.push_str(pose.definition);
		}
		existing.tick = pose.tick;
		existing.world = pose.world;

		let mut visited_params = 0usize;
		for param in &definition.parameters {
			if let Some(value) = pose.parameter(&param.name) {
				visited_params += 1;
				if let Some(entry) = existing.parameters.get_mut(param.name.as_str()) {
					*entry = value;
				} else {
					existing.parameters.insert(param.name.clone(), value);
				}
			}
		}
		if existing.parameters.len() > visited_params {
			existing.parameters.retain(|name, _| pose.parameter(name).is_some());
		}

		let mut visited_transforms = 0usize;
		for joint in &definition.joints {
			if let Some(tf) = pose.transform(&joint.id) {
				visited_transforms += 1;
				let sampled = SampledTransform {
					local: tf.local,
					world: tf.world,
				};
				if let Some(entry) = existing.transforms.get_mut(joint.id.as_str()) {
					*entry = sampled;
				} else {
					existing.transforms.insert(joint.id.clone(), sampled);
				}
			}
		}
		for socket in &definition.sockets {
			if let Some(tf) = pose.transform(&socket.id) {
				visited_transforms += 1;
				let sampled = SampledTransform {
					local: tf.local,
					world: tf.world,
				};
				if let Some(entry) = existing.transforms.get_mut(socket.id.as_str()) {
					*entry = sampled;
				} else {
					existing.transforms.insert(socket.id.clone(), sampled);
				}
			}
		}
		if existing.transforms.len() > visited_transforms {
			existing.transforms.retain(|id, _| pose.transform(id).is_some());
		}
		return;
	}

	let mut parameters = BTreeMap::new();
	for param in &definition.parameters {
		if let Some(value) = pose.parameter(&param.name) {
			parameters.insert(param.name.clone(), value);
		}
	}

	let mut transforms = BTreeMap::new();
	for joint in &definition.joints {
		if let Some(tf) = pose.transform(&joint.id) {
			transforms.insert(
				joint.id.clone(),
				SampledTransform {
					local: tf.local,
					world: tf.world,
				},
			);
		}
	}
	for socket in &definition.sockets {
		if let Some(tf) = pose.transform(&socket.id) {
			transforms.insert(
				socket.id.clone(),
				SampledTransform {
					local: tf.local,
					world: tf.world,
				},
			);
		}
	}

	state.poses.insert(
		path.to_vec(),
		SampledPose {
			definition: pose.definition.to_owned(),
			tick: pose.tick,
			world: pose.world,
			parameters,
			transforms,
		},
	);
}

fn update_surface_sockets_in_place(dst: &mut BTreeMap<String, animation_player::DVec2>, src: &[animation_player::SurfacePose<'_>]) {
	if src.is_empty() {
		if !dst.is_empty() {
			dst.clear();
		}
		return;
	}
	let mut visited = 0usize;
	for socket in src {
		visited += 1;
		if let Some(pos) = dst.get_mut(socket.id) {
			*pos = socket.position;
		} else {
			dst.insert(socket.id.to_owned(), socket.position);
		}
	}
	if dst.len() > visited {
		dst.retain(|id, _| src.iter().any(|s| s.id == id));
	}
}

fn set_opt_str(dst: &mut Option<String>, src: Option<&str>) {
	match (dst.as_mut(), src) {
		(Some(existing), Some(val)) => {
			if existing != val {
				existing.clear();
				existing.push_str(val);
			}
		}
		(None, Some(val)) => *dst = Some(val.to_owned()),
		(Some(_), None) => *dst = None,
		(None, None) => {}
	}
}

fn copy_path_into(src: &[String], dst: &mut Vec<String>) {
	dst.truncate(src.len());
	for (i, s) in src.iter().enumerate() {
		if i < dst.len() {
			if dst[i] != *s {
				dst[i].clear();
				dst[i].push_str(s);
			}
		} else {
			dst.push(s.clone());
		}
	}
}

fn frame_pose<'a>(frame: &'a Frame<'a>, path: &[String]) -> Option<&'a Pose<'a>> {
	if path.is_empty() {
		return Some(frame.root());
	}
	if path.len() <= 8 {
		let mut refs = [""; 8];
		for (dst, src) in refs.iter_mut().zip(path.iter()) {
			*dst = src.as_str();
		}
		frame.pose(&refs[..path.len()])
	} else {
		let refs: Vec<&str> = path.iter().map(String::as_str).collect();
		frame.pose(&refs)
	}
}

#[allow(clippy::too_many_arguments)]
fn evaluate_entity_unreused(
	entity: Entity,
	frame: &Frame<'_>,
	defs_by_id: &BTreeMap<&str, &Definition>,
	pose_state: Option<bevy::ecs::world::Mut<'_, AnimationPoseState>>,
	mut mesh_slots: Option<bevy::ecs::world::Mut<'_, AnimationMeshSlots>>,
	config: &AnimationBevyConfig,
	meshes: &mut Assets<Mesh>,
	commands: &mut Commands,
	surface_query: &mut Query<(&mut AnimationSlotSurface, &mut Transform)>,
) {
	let mut next_state = AnimationPoseState::default();
	let mut seen_slots: BTreeSet<(Vec<String>, String)> = BTreeSet::new();
	let mut draw_order = 0usize;
	let mut path = Vec::new();
	collect_pose_tree_unreused(
		entity,
		frame,
		defs_by_id,
		&mut path,
		&mut draw_order,
		&mut next_state,
		&mut seen_slots,
		mesh_slots.as_deref_mut(),
		config,
		meshes,
		commands,
		surface_query,
	);

	if let Some(slots_comp) = mesh_slots.as_deref_mut() {
		for (key, binding) in &mut slots_comp.slots {
			if !seen_slots.contains(key) {
				binding.visible = false;
				binding.attachment = None;
				binding.mesh_mode = SlotMeshMode::Empty;
				binding.vertex_count = 0;
				binding.triangle_count = 0;
				if let Some(mut mesh) = meshes.get_mut(&binding.mesh) {
					*mesh = empty_mesh();
				}
				if let Some(slot_entity) = binding.entity
					&& let Ok((mut surface, _)) = surface_query.get_mut(slot_entity)
				{
					surface.visible = false;
					surface.attachment = None;
					surface.mesh_mode = SlotMeshMode::Empty;
				}
			}
		}
	}

	if let Some(mut state) = pose_state {
		*state = next_state;
	} else {
		commands.entity(entity).insert(next_state);
	}
}

#[allow(clippy::too_many_arguments)]
fn collect_pose_tree_unreused(
	owner_entity: Entity,
	frame: &Frame<'_>,
	defs_by_id: &BTreeMap<&str, &Definition>,
	path: &mut Vec<String>,
	draw_order: &mut usize,
	state: &mut AnimationPoseState,
	seen_slots: &mut BTreeSet<(Vec<String>, String)>,
	mut mesh_slots: Option<&mut AnimationMeshSlots>,
	config: &AnimationBevyConfig,
	meshes: &mut Assets<Mesh>,
	commands: &mut Commands,
	surface_query: &mut Query<(&mut AnimationSlotSurface, &mut Transform)>,
) {
	let path_refs: Vec<&str> = path.iter().map(String::as_str).collect();
	let Some(pose) = frame.pose(&path_refs) else {
		return;
	};
	let Some(&definition) = defs_by_id.get(pose.definition) else {
		return;
	};

	let mut parameters = BTreeMap::new();
	for param in &definition.parameters {
		if let Some(value) = pose.parameter(&param.name) {
			parameters.insert(param.name.clone(), value);
		}
	}

	let mut transforms = BTreeMap::new();
	for joint in &definition.joints {
		if let Some(tf) = pose.transform(&joint.id) {
			transforms.insert(
				joint.id.clone(),
				SampledTransform {
					local: tf.local,
					world: tf.world,
				},
			);
		}
	}
	for socket in &definition.sockets {
		if let Some(tf) = pose.transform(&socket.id) {
			transforms.insert(
				socket.id.clone(),
				SampledTransform {
					local: tf.local,
					world: tf.world,
				},
			);
		}
	}

	state.poses.insert(
		path.clone(),
		SampledPose {
			definition: pose.definition.to_owned(),
			tick: pose.tick,
			world: pose.world,
			parameters,
			transforms,
		},
	);

	for slot in pose.slots() {
		let order = *draw_order;
		*draw_order += 1;
		let z_offset = order as f32 * config.slot_z_step;
		let built = match build_slot_mesh(slot, z_offset, config.flip_y) {
			Ok(built) => built,
			Err(err) => {
				state.last_error = Some(err.to_string());
				continue;
			}
		};

		let surface_sockets: BTreeMap<String, animation_player::DVec2> = slot.surface_sockets.iter().map(|s| (s.id.to_owned(), s.position)).collect();
		let attachment_name = slot.attachment.map(str::to_owned);
		let slot_key = (path.clone(), slot.id.to_owned());
		seen_slots.insert(slot_key.clone());

		if let Some(slots_comp) = mesh_slots.as_deref_mut() {
			let visible = attachment_name.is_some() && built.triangle_count > 0;
			let binding = slots_comp.slots.entry(slot_key).or_insert_with(|| {
				let handle = meshes.add(empty_mesh());
				let child = if config.spawn_slot_entities {
					Some(
						commands
							.spawn((
								Mesh2d(handle.clone()),
								Transform::from_xyz(0.0, 0.0, z_offset),
								AnimationSlotSurface {
									source: owner_entity,
									pose_path: path.clone(),
									slot_id: slot.id.to_owned(),
									draw_order: order,
									attachment: attachment_name.clone(),
									mesh_mode: built.mode,
									fill_color: built.fill_color,
									stroke_color: built.stroke_color,
									visible,
								},
							))
							.id(),
					)
				} else {
					None
				};
				SlotRenderBinding {
					mesh: handle,
					entity: child,
					draw_order: order,
					attachment: attachment_name.clone(),
					mesh_mode: built.mode,
					fill_color: built.fill_color,
					stroke_color: built.stroke_color,
					visible,
					vertex_count: built.vertex_count,
					triangle_count: built.triangle_count,
					seen_generation: 0,
				}
			});

			binding.draw_order = order;
			binding.attachment = attachment_name.clone();
			binding.mesh_mode = built.mode;
			binding.fill_color = built.fill_color;
			binding.stroke_color = built.stroke_color;
			binding.visible = visible;
			binding.vertex_count = built.vertex_count;
			binding.triangle_count = built.triangle_count;

			if let Some(mut mesh_asset) = meshes.get_mut(&binding.mesh) {
				*mesh_asset = built.mesh;
			}
			if let Some(slot_entity) = binding.entity
				&& let Ok((mut surface, mut transform)) = surface_query.get_mut(slot_entity)
			{
				surface.draw_order = order;
				surface.attachment = attachment_name.clone();
				surface.mesh_mode = built.mode;
				surface.fill_color = built.fill_color;
				surface.stroke_color = built.stroke_color;
				surface.visible = visible;
				transform.translation.z = z_offset;
			}
		}

		state.slots.push(SampledSlot {
			pose_path: path.clone(),
			slot_id: slot.id.to_owned(),
			draw_order: order,
			attachment: attachment_name,
			world: slot.world,
			surface_sockets,
			mesh_mode: built.mode,
			fill_color: built.fill_color,
			stroke_color: built.stroke_color,
			vertex_count: built.vertex_count,
			triangle_count: built.triangle_count,
		});
	}

	for child in &definition.instances {
		path.push(child.id.clone());
		collect_pose_tree_unreused(
			owner_entity,
			frame,
			defs_by_id,
			path,
			draw_order,
			state,
			seen_slots,
			mesh_slots.as_deref_mut(),
			config,
			meshes,
			commands,
			surface_query,
		);
		path.pop();
	}
}

fn sample_player_into<'a, 's>(
	player: &'a Player,
	player_2d: &AnimationPlayer2d,
	scratch: &'s mut SampleScratch<'a>,
) -> Result<&'s Frame<'a>, animation_player::Error> {
	let mut instance = player.instance();
	instance.set_display_scale(player_2d.display_scale)?;
	for (name, &value) in &player_2d.parameters {
		instance.set_parameter(name, value)?;
	}
	for (name, &tick) in &player_2d.clocks {
		instance.set_time(name, Some(tick))?;
	}
	for (path, inputs) in &player_2d.rigs {
		if path.is_empty() {
			instance.set_rig(&[], inputs)?;
		} else if path.len() <= 8 {
			let mut refs = [""; 8];
			for (dst, src) in refs.iter_mut().zip(path.iter()) {
				*dst = src.as_str();
			}
			instance.set_rig(&refs[..path.len()], inputs)?;
		} else {
			let names: Vec<_> = path.iter().map(String::as_str).collect();
			instance.set_rig(&names, inputs)?;
		}
	}

	if player_2d.tracks.is_empty() {
		let layer = Layer {
			clip: &player_2d.clip,
			tick: player_2d.tick,
			looping: player_2d.looping,
			weight: 1.0,
			mask: None,
		};
		return instance.blend_into(&[layer], 0, scratch);
	}

	let mask_vecs: Vec<Option<Vec<&str>>> = player_2d
		.tracks
		.iter()
		.map(|track| track.mask.as_ref().map(|m| m.iter().map(String::as_str).collect()))
		.collect();

	let mut layers = Vec::with_capacity(1 + player_2d.tracks.len());
	layers.push(Layer {
		clip: &player_2d.clip,
		tick: player_2d.tick,
		looping: player_2d.looping,
		weight: 1.0,
		mask: None,
	});
	let mut discrete = 0usize;
	for (idx, (track, mask_opt)) in player_2d.tracks.iter().zip(mask_vecs.iter()).enumerate() {
		if player_2d.discrete_track.as_deref() == Some(track.name.as_str()) {
			discrete = idx + 1;
		}
		layers.push(Layer {
			clip: &track.clip,
			tick: track.tick,
			looping: track.looping,
			weight: track.weight.clamp(0.0, 1.0),
			mask: mask_opt.as_deref(),
		});
	}
	instance.blend_into(&layers, discrete, scratch)
}

fn sync_socket_trackers(
	config: Res<AnimationBevyConfig>,
	pose_states: Query<&AnimationPoseState>,
	trackers: Query<(Entity, &AnimationSocketTracker)>,
	followers: Query<(Entity, &AnimationSocketFollower)>,
	mut transforms: Query<&mut Transform>,
) {
	for (entity, tracker) in &trackers {
		let Ok(state) = pose_states.get(tracker.source) else {
			continue;
		};
		let local_tf = match &tracker.target {
			SocketTarget::Transform(id) => {
				let Some(pose) = state.poses.get(&tracker.instance_path) else {
					continue;
				};
				let Some(sampled) = pose.transforms.get(id) else {
					continue;
				};
				affine_to_bevy_transform(sampled.world, tracker.z_offset, config.flip_y)
			}
			SocketTarget::Surface { slot, socket } => {
				let Some(sampled_slot) = state
					.slots
					.iter()
					.find(|s| s.slot_id == *slot && s.pose_path == tracker.instance_path)
				else {
					continue;
				};
				let Some(&pos) = sampled_slot.surface_sockets.get(socket) else {
					continue;
				};
				let y = if config.flip_y { -pos.y } else { pos.y };
				Transform::from_xyz(pos.x as f32, y as f32, tracker.z_offset)
			}
		};

		let source_transform = transforms.get(tracker.source).ok().copied();
		if let Ok(mut transform) = transforms.get_mut(entity) {
			*transform = match source_transform {
				Some(parent) => parent * local_tf,
				None => local_tf,
			};
		}
	}

	for (entity, follower) in &followers {
		if !follower.enabled {
			continue;
		}
		let Ok(state) = pose_states.get(follower.target_entity) else {
			continue;
		};
		let Some(socket_tf) = resolve_follower_socket_transform(state, follower, config.flip_y) else {
			continue;
		};
		let local_tf = socket_tf * follower.local_offset;
		let source_transform = transforms.get(follower.target_entity).ok().copied();
		if let Ok(mut transform) = transforms.get_mut(entity) {
			*transform = match source_transform {
				Some(parent) => parent * local_tf,
				None => local_tf,
			};
		}
	}
}

fn resolve_follower_socket_transform(state: &AnimationPoseState, follower: &AnimationSocketFollower, flip_y: bool) -> Option<Transform> {
	let lookup_path = |path: &[String]| -> Option<Transform> {
		if follower.slot_name.is_none()
			&& let Some(pose) = state.poses.get(path)
			&& let Some(sampled) = pose.transforms.get(&follower.socket_name)
		{
			return Some(affine_to_bevy_transform(sampled.world, 0.0, flip_y));
		}
		for slot in &state.slots {
			if slot.pose_path.as_slice() != path {
				continue;
			}
			if let Some(slot_filter) = &follower.slot_name
				&& slot.slot_id != *slot_filter
			{
				continue;
			}
			if let Some(&pos) = slot.surface_sockets.get(&follower.socket_name) {
				let y = if flip_y { -pos.y } else { pos.y };
				return Some(Transform::from_xyz(pos.x as f32, y as f32, 0.0));
			}
		}
		None
	};

	if let Some(path) = &follower.instance_path {
		return lookup_path(path);
	}

	// Default: check root first, then fall back to first matching child pose transform, then first matching surface socket.
	if let Some(tf) = lookup_path(&[]) {
		return Some(tf);
	}
	if follower.slot_name.is_none() {
		for pose in state.poses.values() {
			if let Some(sampled) = pose.transforms.get(&follower.socket_name) {
				return Some(affine_to_bevy_transform(sampled.world, 0.0, flip_y));
			}
		}
	}
	for slot in &state.slots {
		if let Some(slot_filter) = &follower.slot_name
			&& slot.slot_id != *slot_filter
		{
			continue;
		}
		if let Some(&pos) = slot.surface_sockets.get(&follower.socket_name) {
			let y = if flip_y { -pos.y } else { pos.y };
			return Some(Transform::from_xyz(pos.x as f32, y as f32, 0.0));
		}
	}
	None
}

/// Convert a 2D affine matrix from `animation-player` into a Bevy [`Transform`].
pub fn affine_to_bevy_transform(world: DAffine2, z: f32, flip_y: bool) -> Transform {
	let x_axis = world.matrix2.x_axis;
	let y_axis = world.matrix2.y_axis;
	let scale_x = x_axis.length() as f32;
	let det = world.matrix2.determinant();
	let scale_y = (if det < 0.0 { -y_axis.length() } else { y_axis.length() }) as f32;
	let angle = x_axis.to_angle() as f32;
	let (ty, rot_z) = if flip_y { (-world.translation.y as f32, -angle) } else { (world.translation.y as f32, angle) };
	Transform {
		translation: Vec3::new(world.translation.x as f32, ty, z),
		rotation: Quat::from_rotation_z(rot_z),
		scale: Vec3::new(scale_x, scale_y, 1.0),
	}
}
