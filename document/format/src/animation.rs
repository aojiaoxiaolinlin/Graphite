//! Shared .graphite authoring contract. IDs are document-local, independent of names, layer order and node IDs.
//! The same versioned object lives in the GDD document attributes and the legacy JSON root.

mod time;

pub use time::{FrameRate, Tick, TimeError, Timebase};

use crate::{Error, Gdd, Layout};
use document_graph_storage::{AttributeDelta, RegistryDelta, Value};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::num::NonZeroU32;

/// Project animation schema, independent of both the GDD container and the G2DA delivery format.
pub const VERSION: u32 = 1;
pub const ATTRIBUTE: &str = "animation";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct DefinitionId(pub u64);
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct InstanceId(pub u64);
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ClipId(pub u64);

/// Local origin in design units. X points right, Y down. Positive rotations are clockwise radians.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Definition {
	pub name: String,
	pub origin: [f64; 2],
}

/// Scale about the definition's origin, rotate, then translate into the parent space.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LocalTransform {
	pub translation: [f64; 2],
	pub rotation: f64,
	pub scale: [f64; 2],
}

impl Default for LocalTransform {
	fn default() -> Self {
		Self {
			translation: [0.; 2],
			rotation: 0.,
			scale: [1.; 2],
		}
	}
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Instance {
	pub definition_id: DefinitionId,
	pub clip_id: Option<ClipId>,
	#[serde(default)]
	pub transform: LocalTransform,
}

#[derive(Debug, Clone, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Clip {
	pub definition_id: DefinitionId,
	pub name: String,
	/// Exclusive end in document ticks.
	pub duration: NonZeroU32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Animation {
	version: u32,
	#[serde(flatten)]
	pub timebase: Timebase,
	pub definitions: BTreeMap<DefinitionId, Definition>,
	pub instances: BTreeMap<InstanceId, Instance>,
	pub clips: BTreeMap<ClipId, Clip>,
}

impl Default for Animation {
	fn default() -> Self {
		Self {
			version: VERSION,
			timebase: Timebase::default(),
			definitions: BTreeMap::new(),
			instances: BTreeMap::new(),
			clips: BTreeMap::new(),
		}
	}
}

#[derive(Debug, thiserror::Error)]
pub enum AnimationError {
	#[error("Unsupported animation version {found}. This build supports version {VERSION}.")]
	UnsupportedVersion { found: u64 },
	#[error("Missing or invalid animation version")]
	MissingVersion,
	#[error("Invalid animation metadata: {0}")]
	Invalid(#[from] serde_json::Error),
	#[error("Clip {0:?} references missing definition {1:?}")]
	ClipOwner(ClipId, DefinitionId),
	#[error("Instance {0:?} references missing definition {1:?}")]
	MissingDefinition(InstanceId, DefinitionId),
	#[error("Instance {0:?} references missing clip {1:?}")]
	MissingClip(InstanceId, ClipId),
	#[error("Clip {1:?} does not belong to the definition of instance {0:?}")]
	WrongOwner(InstanceId, ClipId),
}

impl Animation {
	/// Missing metadata predates animation. Inspect the version before interpreting any version-specific fields.
	pub fn migrate(value: Option<serde_json::Value>) -> Result<Self, AnimationError> {
		let Some(value) = value else { return Ok(Self::default()) };
		let found = value.get("version").and_then(serde_json::Value::as_u64).ok_or(AnimationError::MissingVersion)?;
		if found != u64::from(VERSION) {
			return Err(AnimationError::UnsupportedVersion { found });
		}
		let animation: Self = serde_json::from_value(value)?;
		animation.validate()?;
		Ok(animation)
	}

	pub fn validate(&self) -> Result<(), AnimationError> {
		if self.version != VERSION {
			return Err(AnimationError::UnsupportedVersion { found: self.version.into() });
		}
		for (&id, clip) in &self.clips {
			if !self.definitions.contains_key(&clip.definition_id) {
				return Err(AnimationError::ClipOwner(id, clip.definition_id));
			}
		}
		for (&id, instance) in &self.instances {
			if !self.definitions.contains_key(&instance.definition_id) {
				return Err(AnimationError::MissingDefinition(id, instance.definition_id));
			}
			if let Some(clip_id) = instance.clip_id {
				let clip = self.clips.get(&clip_id).ok_or(AnimationError::MissingClip(id, clip_id))?;
				if clip.definition_id != instance.definition_id {
					return Err(AnimationError::WrongOwner(id, clip_id));
				}
			}
		}
		Ok(())
	}

	/// Keep pre-animation saved-state hashes valid for static documents. Map order is stable across reopens.
	pub fn hash_into(&self, state: &mut impl std::hash::Hasher) {
		use std::hash::Hash;
		if *self == Self::default() {
			return;
		}
		self.timebase.hash(state);
		for (id, definition) in &self.definitions {
			(id, &definition.name, definition.origin.map(f64::to_bits)).hash(state);
		}
		for (id, instance) in &self.instances {
			let transform = instance.transform;
			(id, instance.definition_id, instance.clip_id).hash(state);
			(transform.translation.map(f64::to_bits), transform.rotation.to_bits(), transform.scale.map(f64::to_bits)).hash(state);
		}
		self.clips.hash(state);
	}
}

impl<L: Layout> Gdd<L> {
	fn animation_attribute(&self) -> Option<&Value> {
		self.registry().attributes.get(ATTRIBUTE).filter(|attr| !attr.deleted).map(|attr| &attr.value)
	}

	pub fn animation(&self) -> Result<Animation, AnimationError> {
		Animation::migrate(self.animation_attribute().cloned().map(Into::into))
	}

	/// Stage with the graph. A static document needs no extra history entry on opening or saving.
	pub fn stage_animation(&mut self, animation: &Animation) -> Result<(), Error> {
		animation.validate()?;
		let value = if *animation == Animation::default() {
			None
		} else {
			Some(Value::from(serde_json::to_value(animation).map_err(AnimationError::Invalid)?))
		};
		if self.animation_attribute() != value.as_ref() {
			let delta = AttributeDelta { key: ATTRIBUTE.into(), value };
			self.stage_ops([RegistryDelta::ChangeDocumentAttribute { delta }])?;
		}
		Ok(())
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn stable_ids_and_optional_clip_references() {
		let mut animation = Animation::default();
		let sword = DefinitionId(u64::MAX);
		let hand = DefinitionId(2);
		let id = InstanceId(3);
		let clip = ClipId(4);
		animation.instances.insert(
			id,
			Instance {
				definition_id: sword,
				clip_id: None,
				transform: LocalTransform::default(),
			},
		);
		assert!(matches!(animation.validate(), Err(AnimationError::MissingDefinition(..))));
		animation.definitions.insert(
			sword,
			Definition {
				name: "Sword".into(),
				origin: [0., 1.],
			},
		);
		let stored = serde_json::to_value(&animation).unwrap();
		assert_eq!(stored["ticksPerSecond"], 24_000);
		assert_eq!(stored["fps"], serde_json::json!({ "p": 24, "q": 1 }));
		assert_eq!(Animation::migrate(Some(stored)).unwrap(), animation);

		animation.instances.get_mut(&id).unwrap().clip_id = Some(clip);
		assert!(matches!(animation.validate(), Err(AnimationError::MissingClip(..))));
		animation.clips.insert(
			clip,
			Clip {
				definition_id: hand,
				name: "grip".into(),
				duration: NonZeroU32::MIN,
			},
		);
		assert!(matches!(animation.validate(), Err(AnimationError::ClipOwner(..))));
		animation.definitions.insert(hand, Definition { name: "Hand".into(), origin: [0.; 2] });
		assert!(matches!(animation.validate(), Err(AnimationError::WrongOwner(..))));
	}
}
