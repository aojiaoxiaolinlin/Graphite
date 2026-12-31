use crate::asset::{CompiledAnimation, CompiledAnimationLoader};
use crate::components::{
	AnimationMarkerEvent, AnimationMeshSlots, AnimationPlayer2d, AnimationPoseState, AnimationSlotSurface, AnimationSocketTracker, SampledPose, SampledSlot,
	SampledTransform, SlotMeshMode, SlotRenderBinding, SocketTarget,
};
use crate::tessellation::{build_slot_mesh, empty_mesh};
use animation_asset::Definition;
use animation_player::{DAffine2, Frame, Layer, Player, SampleScratch};
use bevy::app::{App, Plugin, Update};
use bevy::asset::{AssetApp, Assets};
use bevy::ecs::entity::Entity;
use bevy::ecs::message::MessageWriter;
use bevy::ecs::query::Without;
use bevy::ecs::resource::Resource;
use bevy::ecs::schedule::{IntoScheduleConfigs, SystemSet};
use bevy::ecs::system::{Commands, Query, Res, ResMut};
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
}

impl Default for AnimationBevyConfig {
	fn default() -> Self {
		Self {
			flip_y: false,
			slot_z_step: 0.01,
			spawn_slot_entities: true,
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
		if !player_2d.paused && dt > 0.0 {
			let tps = f64::from(compiled.ticks_per_second());
			player_2d.tick += dt * tps * player_2d.speed;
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
	}
}

#[allow(clippy::type_complexity)]
fn evaluate_animations(
	mut commands: Commands,
	config: Res<AnimationBevyConfig>,
	assets: Res<Assets<CompiledAnimation>>,
	mut meshes: ResMut<Assets<Mesh>>,
	mut query: Query<(Entity, &AnimationPlayer2d, Option<&mut AnimationPoseState>, Option<&mut AnimationMeshSlots>)>,
	mut surface_query: Query<(&mut AnimationSlotSurface, &mut Transform)>,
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
				let mut next_state = AnimationPoseState::default();
				let mut seen_slots: BTreeSet<(Vec<String>, String)> = BTreeSet::new();
				let mut draw_order = 0usize;

				let mut active_mesh_slots = mesh_slots;
				let mut path = Vec::new();
				collect_pose_tree(
					entity,
					frame,
					defs_by_id,
					&mut path,
					&mut draw_order,
					&mut next_state,
					&mut seen_slots,
					active_mesh_slots.as_deref_mut(),
					&config,
					&mut meshes,
					&mut commands,
					&mut surface_query,
				);

				if let Some(slots_comp) = active_mesh_slots.as_deref_mut() {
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
		let names: Vec<_> = path.iter().map(String::as_str).collect();
		instance.set_rig(&names, inputs)?;
	}
	let layer = Layer {
		clip: &player_2d.clip,
		tick: player_2d.tick,
		looping: player_2d.looping,
		weight: 1.0,
		mask: None,
	};
	instance.blend_into(&[layer], 0, scratch)
}

#[allow(clippy::too_many_arguments)]
fn collect_pose_tree(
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
		collect_pose_tree(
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

fn sync_socket_trackers(
	config: Res<AnimationBevyConfig>,
	sources: Query<(&AnimationPoseState, Option<&Transform>), Without<AnimationSocketTracker>>,
	mut trackers: Query<(&AnimationSocketTracker, &mut Transform)>,
) {
	for (tracker, mut transform) in &mut trackers {
		let Ok((state, source_transform)) = sources.get(tracker.source) else {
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
				let path_refs: Vec<&str> = tracker.instance_path.iter().map(String::as_str).collect();
				let Some(sampled_slot) = state.slot(&path_refs, slot) else {
					continue;
				};
				let Some(&pos) = sampled_slot.surface_sockets.get(socket) else {
					continue;
				};
				let y = if config.flip_y { -pos.y } else { pos.y };
				Transform::from_xyz(pos.x as f32, y as f32, tracker.z_offset)
			}
		};

		*transform = match source_transform {
			Some(parent) => *parent * local_tf,
			None => local_tf,
		};
	}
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
