//! Shared .graphite authoring contract. IDs are document-local, independent of names, layer order and node IDs.
//! The same versioned object lives in the GDD document attributes and the legacy JSON root.

mod time;
mod timeline;

pub use time::{FrameRate, Tick, TimeError, Timebase};
pub use timeline::*;

use crate::{Error, Gdd, Layout};
use document_graph_storage::{AttributeDelta, RegistryDelta, Value};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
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
	/// Editable source group in the document network. Metadata-only definitions predate this binding.
	#[serde(default, rename = "layerId", skip_serializing_if = "Option::is_none")]
	pub layer_id: Option<u64>,
	#[serde(default, skip_serializing_if = "Rig::is_empty")]
	pub rig: Rig,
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
	/// The layer carrying this placement, independent of the public instance ID.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub layer_id: Option<u64>,
	/// None for scene placements. A placement inside a definition adds an edge to the reference graph.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub parent_definition_id: Option<DefinitionId>,
	/// Instance-local multiplier applied to the whole group after evaluating its contents.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub opacity: Option<f64>,
	#[serde(default, skip_serializing_if = "Overrides::is_empty")]
	pub overrides: Overrides,
}

#[derive(Debug, Clone, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Clip {
	pub definition_id: DefinitionId,
	pub name: String,
	/// Exclusive end in document ticks.
	pub duration: NonZeroU32,
	#[serde(flatten)]
	pub timeline: Timeline,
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
	#[error("Instance {0:?} references missing parent definition {1:?}")]
	MissingParent(InstanceId, DefinitionId),
	#[error("Invalid or multiply bound symbol layer {0}")]
	InvalidLayer(u64),
	#[error("Invalid opacity for instance {0:?}")]
	InvalidOpacity(InstanceId),
	#[error("Symbol reference cycle: {0}")]
	ReferenceCycle(String),
	#[error(transparent)]
	Timeline(#[from] TimelineError),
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
		let mut edges = BTreeMap::<DefinitionId, Vec<DefinitionId>>::new();
		let mut layers = BTreeSet::new();
		for layer in self.definitions.values().filter_map(|d| d.layer_id).chain(self.instances.values().filter_map(|i| i.layer_id)) {
			if layer == 0 || layer == u64::MAX || !layers.insert(layer) {
				return Err(AnimationError::InvalidLayer(layer));
			}
		}
		for (&id, instance) in &self.instances {
			if !self.definitions.contains_key(&instance.definition_id) {
				return Err(AnimationError::MissingDefinition(id, instance.definition_id));
			}
			if instance.opacity.is_some_and(|opacity| !(0.0..=1.0).contains(&opacity)) {
				return Err(AnimationError::InvalidOpacity(id));
			}
			if let Some(parent) = instance.parent_definition_id {
				if !self.definitions.contains_key(&parent) {
					return Err(AnimationError::MissingParent(id, parent));
				}
				edges.entry(parent).or_default().push(instance.definition_id);
			}
			if let Some(clip_id) = instance.clip_id {
				let clip = self.clips.get(&clip_id).ok_or(AnimationError::MissingClip(id, clip_id))?;
				if clip.definition_id != instance.definition_id {
					return Err(AnimationError::WrongOwner(id, clip_id));
				}
			}
		}
		self.validate_references(&edges)?;
		self.validate_timelines()?;
		Ok(())
	}

	/// Walk iteratively so a deep project cannot exhaust the call stack. A repeated child only
	/// closes a cycle when it occurs on the active path, not in a previously visited branch.
	fn validate_references(&self, edges: &BTreeMap<DefinitionId, Vec<DefinitionId>>) -> Result<(), AnimationError> {
		let mut finished = BTreeSet::new();
		let mut active = BTreeMap::new();
		let mut path = Vec::new();
		for &root in edges.keys() {
			let mut stack = vec![(root, false)];
			while let Some((id, leaving)) = stack.pop() {
				if leaving {
					path.pop();
					active.remove(&id);
					finished.insert(id);
					continue;
				}
				if finished.contains(&id) {
					continue;
				}
				if let Some(&start) = active.get(&id) {
					path.push(id);
					let chain = path[start..].iter().map(|id| format!("{} [{}]", self.definitions[id].name, id.0)).collect::<Vec<_>>();
					return Err(AnimationError::ReferenceCycle(chain.join(" -> ")));
				}
				active.insert(id, path.len());
				path.push(id);
				stack.push((id, true));
				if let Some(children) = edges.get(&id) {
					stack.extend(children.iter().rev().map(|&child| (child, false)));
				}
			}
		}
		Ok(())
	}

	/// Shared by graph transactions and standalone timeline edits in the editor.
	pub fn attribute_delta(&self) -> Result<AttributeDelta, AnimationError> {
		self.validate()?;
		let value = if *self == Self::default() { None } else { Some(Value::from(serde_json::to_value(self)?)) };
		Ok(AttributeDelta { key: ATTRIBUTE.into(), value })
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
			if let Some(layer) = definition.layer_id {
				layer.hash(state);
			}
			definition.rig.hash(state);
		}
		for (id, instance) in &self.instances {
			let transform = instance.transform;
			(id, instance.definition_id, instance.clip_id).hash(state);
			(transform.translation.map(f64::to_bits), transform.rotation.to_bits(), transform.scale.map(f64::to_bits)).hash(state);
			if instance.layer_id.is_some() || instance.parent_definition_id.is_some() || instance.opacity.is_some() {
				(instance.layer_id, instance.parent_definition_id, instance.opacity.map(f64::to_bits)).hash(state);
			}
			instance.overrides.hash(state);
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
		let delta = animation.attribute_delta()?;
		if self.animation_attribute() != delta.value.as_ref() {
			self.stage_ops([RegistryDelta::ChangeDocumentAttribute { delta }])?;
		}
		Ok(())
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn migration_reports_only_the_closed_part_of_a_nested_reference_chain() {
		let mut value = serde_json::json!({
			"version": VERSION, "ticksPerSecond": 24000, "fps": {"p":24, "q":1}, "clips": {},
			"definitions": {
				"1": {"name":"Scene", "origin":[0, 0]},
				"2": {"name":"Hand", "origin":[0, 0]},
				"3": {"name":"Sword", "origin":[0, 120]},
				"4": {"name":"Glow", "origin":[0, 0]}
			},
			"instances": {
				"11": {"parentDefinitionId":1, "definitionId":2},
				"12": {"parentDefinitionId":2, "definitionId":3},
				"13": {"parentDefinitionId":3, "definitionId":4},
				"14": {"parentDefinitionId":1, "definitionId":3}
			}
		});
		Animation::migrate(Some(value.clone())).unwrap();
		for (target, expected) in [(2, "Hand [2] -> Sword [3] -> Glow [4] -> Hand [2]"), (4, "Glow [4] -> Glow [4]")] {
			value["instances"]["15"] = serde_json::json!({"parentDefinitionId":4, "definitionId":target});
			let error = Animation::migrate(Some(value.clone())).unwrap_err();
			assert!(matches!(error, AnimationError::ReferenceCycle(chain) if chain == expected));
		}
	}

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
				layer_id: None,
				parent_definition_id: None,
				opacity: None,
				overrides: Default::default(),
			},
		);
		assert!(matches!(animation.validate(), Err(AnimationError::MissingDefinition(..))));
		animation.definitions.insert(
			sword,
			Definition {
				name: "Sword".into(),
				origin: [0., 1.],
				layer_id: None,
				rig: Default::default(),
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
				timeline: Default::default(),
			},
		);
		assert!(matches!(animation.validate(), Err(AnimationError::ClipOwner(..))));
		animation.definitions.insert(
			hand,
			Definition {
				name: "Hand".into(),
				origin: [0.; 2],
				layer_id: None,
				rig: Default::default(),
			},
		);
		assert!(matches!(animation.validate(), Err(AnimationError::WrongOwner(..))));
	}
}
