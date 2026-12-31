use crate::asset::CompiledAnimation;
use animation_asset::{Transform as AnimTransform, Value};
use animation_player::{DAffine2, DVec2, MeshFallback, RigInputs};
use bevy::asset::Handle;
use bevy::color::Color;
use bevy::ecs::component::Component;
use bevy::ecs::entity::Entity;
use bevy::ecs::message::Message;
use bevy::mesh::Mesh;
use std::collections::BTreeMap;

/// Per-entity playback state and independent runtime inputs for a shared [`CompiledAnimation`].
#[derive(Component, Debug, Clone)]
pub struct AnimationPlayer2d {
	pub asset: Handle<CompiledAnimation>,
	pub clip: String,
	/// Current elapsed playback position in ticks on the host timeline.
	pub tick: f64,
	/// Playback rate multiplier when not paused (`1.0` = authored speed).
	pub speed: f64,
	/// When `true`, real-time `Time` advancement does not advance `tick`.
	pub paused: bool,
	/// Whether the active root clip loops continuously.
	pub looping: bool,
	/// Display pixels per design unit used for mesh-cache validity checks.
	pub display_scale: f64,
	/// Per-entity scalar/bool parameters (e.g. `"wind"`).
	pub parameters: BTreeMap<String, Value>,
	/// Per-entity independent time channels (e.g. `"flame"`, `"glow"`).
	pub clocks: BTreeMap<String, f64>,
	/// Per-placement skin, IK weights and independent layer clocks, keyed by instance path.
	pub rigs: BTreeMap<Vec<String>, RigInputs>,
	/// Marker cursor tracking the last queried integer tick for `(from, to]` emission.
	last_marker_tick: Option<u64>,
}

impl AnimationPlayer2d {
	pub fn new(asset: Handle<CompiledAnimation>, clip: impl Into<String>) -> Self {
		Self {
			asset,
			clip: clip.into(),
			tick: 0.0,
			speed: 1.0,
			paused: false,
			looping: false,
			display_scale: 1.0,
			parameters: BTreeMap::new(),
			clocks: BTreeMap::new(),
			rigs: BTreeMap::new(),
			last_marker_tick: Some(0),
		}
	}

	/// Jump directly to `tick` and align the marker cursor so skipped intervals do not emit markers.
	pub fn with_tick(mut self, tick: f64) -> Self {
		self.seek_tick(tick);
		self
	}

	/// Jump directly to `tick` without emitting markers for the jumped range.
	pub fn seek_tick(&mut self, tick: f64) {
		self.tick = tick;
		self.last_marker_tick = Some(tick_to_u64(tick));
	}

	/// Advance `tick` by `delta_ticks` while keeping the previous marker cursor so the next
	/// update emits all markers crossed in `(prev_tick, new_tick]`.
	pub fn advance_ticks(&mut self, delta_ticks: f64) {
		if self.last_marker_tick.is_none() {
			self.last_marker_tick = Some(tick_to_u64(self.tick));
		}
		self.tick += delta_ticks;
	}

	pub fn with_paused(mut self, paused: bool) -> Self {
		self.paused = paused;
		self
	}

	pub fn set_paused(&mut self, paused: bool) {
		self.paused = paused;
	}

	pub fn with_speed(mut self, speed: f64) -> Self {
		self.speed = speed;
		self
	}

	pub fn with_looping(mut self, looping: bool) -> Self {
		self.looping = looping;
		self
	}

	pub fn with_display_scale(mut self, display_scale: f64) -> Self {
		self.display_scale = display_scale;
		self
	}

	pub fn set_display_scale(&mut self, display_scale: f64) {
		self.display_scale = display_scale;
	}

	pub fn with_parameter(mut self, name: impl Into<String>, value: Value) -> Self {
		self.parameters.insert(name.into(), value);
		self
	}

	pub fn set_parameter(&mut self, name: impl Into<String>, value: Value) {
		self.parameters.insert(name.into(), value);
	}

	/// Use [] for a root character, or e.g. ["10"] for a placement in an exported scene.
	pub fn rig_mut(&mut self, path: &[&str]) -> &mut RigInputs {
		self.rigs.entry(path.iter().map(|s| (*s).to_owned()).collect()).or_default()
	}

	pub fn with_clock(mut self, name: impl Into<String>, tick: f64) -> Self {
		self.clocks.insert(name.into(), tick);
		self
	}

	/// Set an independent time channel, or pass `None` to return to the authored time mapping.
	pub fn set_clock(&mut self, name: impl Into<String>, tick: Option<f64>) {
		let key = name.into();
		match tick {
			Some(value) => {
				self.clocks.insert(key, value);
			}
			None => {
				self.clocks.remove(&key);
			}
		}
	}

	/// Advance an independent time channel by `delta_ticks`, initializing from `0.0` if unset.
	pub fn advance_clock(&mut self, name: impl Into<String>, delta_ticks: f64) {
		let entry = self.clocks.entry(name.into()).or_insert(0.0);
		*entry += delta_ticks;
	}

	pub(crate) fn take_marker_range(&mut self) -> Option<(u64, u64)> {
		let current = tick_to_u64(self.tick);
		let previous = self.last_marker_tick.replace(current).unwrap_or(current);
		(current > previous).then_some((previous, current))
	}
}

fn tick_to_u64(tick: f64) -> u64 {
	if !tick.is_finite() || tick <= 0.0 {
		0
	} else {
		tick.floor() as u64
	}
}

/// Bevy message emitted whenever an [`AnimationPlayer2d`] crosses a clip marker in `(from, to]`.
#[derive(Message, Debug, Clone, PartialEq, Eq)]
pub struct AnimationMarkerEvent {
	pub entity: Entity,
	pub clip: String,
	pub name: String,
	pub tick: u64,
}

/// Selects whether an [`AnimationSocketTracker`] follows a joint/socket transform or a
/// curve-pinned surface socket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SocketTarget {
	Transform(String),
	Surface { slot: String, socket: String },
}

/// Syncs this entity's Bevy [`bevy::transform::components::Transform`] to a joint, socket,
/// or surface socket sampled on `source`.
#[derive(Component, Debug, Clone)]
pub struct AnimationSocketTracker {
	pub source: Entity,
	pub instance_path: Vec<String>,
	pub target: SocketTarget,
	pub z_offset: f32,
}

impl AnimationSocketTracker {
	/// Track a joint or socket transform (e.g. `instance_path = ["sword"]`, `id = "tip"`).
	pub fn transform<I, S>(source: Entity, instance_path: I, id: impl Into<String>) -> Self
	where
		I: IntoIterator<Item = S>,
		S: Into<String>,
	{
		Self {
			source,
			instance_path: instance_path.into_iter().map(Into::into).collect(),
			target: SocketTarget::Transform(id.into()),
			z_offset: 0.0,
		}
	}

	/// Track a surface socket pinned to a deformed contour segment on a slot.
	pub fn surface<I, S>(source: Entity, instance_path: I, slot: impl Into<String>, socket: impl Into<String>) -> Self
	where
		I: IntoIterator<Item = S>,
		S: Into<String>,
	{
		Self {
			source,
			instance_path: instance_path.into_iter().map(Into::into).collect(),
			target: SocketTarget::Surface {
				slot: slot.into(),
				socket: socket.into(),
			},
			z_offset: 0.0,
		}
	}

	pub fn with_z_offset(mut self, z_offset: f32) -> Self {
		self.z_offset = z_offset;
		self
	}
}

/// Reason why `animation-player` rejected a cached mesh and requested vector retessellation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetessellationReason {
	Morph,
	Pose,
	Scale,
	FlippedOrDegenerate,
}

impl From<&MeshFallback> for RetessellationReason {
	fn from(value: &MeshFallback) -> Self {
		match value {
			MeshFallback::Morph => Self::Morph,
			MeshFallback::Pose => Self::Pose,
			MeshFallback::Scale => Self::Scale,
			MeshFallback::FlippedOrDegenerate => Self::FlippedOrDegenerate,
		}
	}
}

/// How a slot's Bevy [`Mesh`] was produced on the latest evaluation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SlotMeshMode {
	#[default]
	Empty,
	ReusedCache,
	Retessellated(Option<RetessellationReason>),
}

/// Snapshot of a sampled joint or socket transform.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SampledTransform {
	pub local: AnimTransform,
	pub world: DAffine2,
}

/// Snapshot of a sampled pose (root or visible child instance).
#[derive(Debug, Clone, PartialEq)]
pub struct SampledPose {
	pub definition: String,
	pub tick: f64,
	pub world: DAffine2,
	pub parameters: BTreeMap<String, Value>,
	pub transforms: BTreeMap<String, SampledTransform>,
}

/// Snapshot of a sampled slot in authored drawing order.
#[derive(Debug, Clone, PartialEq)]
pub struct SampledSlot {
	pub pose_path: Vec<String>,
	pub slot_id: String,
	pub draw_order: usize,
	pub attachment: Option<String>,
	pub world: DAffine2,
	pub surface_sockets: BTreeMap<String, DVec2>,
	pub mesh_mode: SlotMeshMode,
	pub fill_color: Option<Color>,
	pub stroke_color: Option<Color>,
	pub vertex_count: usize,
	pub triangle_count: usize,
}

/// Latest sampled animation state stored on an entity with [`AnimationPlayer2d`].
#[derive(Component, Debug, Default, Clone)]
pub struct AnimationPoseState {
	pub poses: BTreeMap<Vec<String>, SampledPose>,
	pub slots: Vec<SampledSlot>,
	pub last_error: Option<String>,
}

impl AnimationPoseState {
	pub fn root(&self) -> Option<&SampledPose> {
		self.poses.get(&Vec::new())
	}

	pub fn pose(&self, path: &[&str]) -> Option<&SampledPose> {
		let key: Vec<String> = path.iter().map(|s| (*s).to_owned()).collect();
		self.poses.get(&key)
	}

	pub fn slot(&self, path: &[&str], slot_id: &str) -> Option<&SampledSlot> {
		self.slots
			.iter()
			.find(|slot| slot.slot_id == slot_id && slot.pose_path.len() == path.len() && slot.pose_path.iter().zip(path).all(|(a, b)| a == b))
	}
}

/// Per-slot render binding holding the live Bevy [`Handle<Mesh>`] and draw metadata.
#[derive(Debug, Clone)]
pub struct SlotRenderBinding {
	pub mesh: Handle<Mesh>,
	pub entity: Option<Entity>,
	pub draw_order: usize,
	pub attachment: Option<String>,
	pub mesh_mode: SlotMeshMode,
	pub fill_color: Option<Color>,
	pub stroke_color: Option<Color>,
	pub visible: bool,
	pub vertex_count: usize,
	pub triangle_count: usize,
}

/// Tracks generated Bevy [`Mesh`] handles for every slot owned by an [`AnimationPlayer2d`].
#[derive(Component, Debug, Default, Clone)]
pub struct AnimationMeshSlots {
	pub slots: BTreeMap<(Vec<String>, String), SlotRenderBinding>,
}

impl AnimationMeshSlots {
	pub fn get(&self, path: &[&str], slot_id: &str) -> Option<&SlotRenderBinding> {
		let key = (path.iter().map(|s| (*s).to_owned()).collect(), slot_id.to_owned());
		self.slots.get(&key)
	}
}

/// Metadata component attached to spawned slot child entities alongside [`bevy::mesh::Mesh2d`].
#[derive(Component, Debug, Clone)]
pub struct AnimationSlotSurface {
	pub source: Entity,
	pub pose_path: Vec<String>,
	pub slot_id: String,
	pub draw_order: usize,
	pub attachment: Option<String>,
	pub mesh_mode: SlotMeshMode,
	pub fill_color: Option<Color>,
	pub stroke_color: Option<Color>,
	pub visible: bool,
}
