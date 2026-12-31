//! Bevy adapter for Graphite's engine-agnostic 2D animation runtime (`animation-asset` + `animation-player`).
//!
//! This crate lives in its own isolated Cargo workspace (`animation-bevy/`) so that the core
//! `animation-runtime/` workspace stays completely free of Bevy and platform graphics dependencies.

pub mod asset;
pub mod components;
pub mod error;
pub mod plugin;
pub mod tessellation;

pub use animation_asset::{AssetCodec, Binary, FillRule, Json, Precision, Value};
pub use animation_player::{DAffine2, DVec2, LayerInput, MeshFallback, MeshPose, Player, RigInputs, SampleScratch};
pub use asset::{CompiledAnimation, CompiledAnimationLoader};
pub use components::{
	AnimationMarkerEvent, AnimationMeshSlots, AnimationPlayer2d, AnimationPoseState, AnimationSlotSurface, AnimationSocketFollower, AnimationSocketTracker,
	AnimationTrack, RetessellationReason, SampledPose, SampledSlot, SampledTransform, SlotMeshMode, SlotRenderBinding, SocketTarget,
};
pub use error::AnimationBevyError;
pub use plugin::{AnimationBevyConfig, AnimationBevyPlugin, AnimationSystemSet, affine_to_bevy_transform};
pub use tessellation::{BuiltSlotMesh, BuiltSlotMeshMeta, MeshBuildScratch, build_slot_mesh};
