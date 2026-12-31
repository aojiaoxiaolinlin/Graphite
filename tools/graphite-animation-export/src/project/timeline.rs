use super::{parameter, placement_joint};
use crate::Result;
use animation_asset as asset;
use document_format::animation::{self as doc, Animation, ClipId, DefinitionId, InstanceId, ParameterValue, Property, Target};
use std::collections::{BTreeMap, BTreeSet};

type Definitions = BTreeMap<DefinitionId, asset::Definition>;

fn property(p: Property) -> String {
	match p {
		Property::X => "x",
		Property::Y => "y",
		Property::Rotation => "rotation",
		Property::ScaleX => "scaleX",
		Property::ScaleY => "scaleY",
	}
	.into()
}

fn channel(track: &doc::Channel) -> asset::Channel {
	let (sampler, parameter) = match &track.source {
		doc::Source::Sampler(i) => (Some(*i), None),
		doc::Source::Parameter(name) => (None, Some(name.clone())),
	};
	let (target, property) = match &track.target {
		Target::Joint { joint, property: p } => (joint.clone(), property(*p)),
		Target::Instance { instance, property: p } => (placement_joint(*instance), property(*p)),
		Target::Parameter { instance, name } => (instance.0.to_string(), name.clone()),
		Target::Morph { slot, name } => (slot.clone(), name.clone()),
	};
	asset::Channel {
		sampler,
		parameter,
		target,
		property,
		scale_by: track.scale_by.clone(),
	}
}

fn sampler(track: &doc::Sampler) -> asset::Sampler {
	asset::Sampler {
		input: "time".into(),
		time_channel: track.time_channel.clone(),
		keys: track.keys.iter().copied().map(asset::Key::Tick).collect(),
		values: track.values.clone(),
		interpolation: match track.interpolation {
			doc::Interpolation::Hold => asset::Interpolation::Hold,
			doc::Interpolation::Linear => asset::Interpolation::Linear,
			doc::Interpolation::CubicBezier => asset::Interpolation::CubicBezier,
		},
		handles: track.handles.clone(),
	}
}

fn markers(clip: &doc::Clip) -> Vec<asset::Marker> {
	clip.timeline.markers.iter().map(|m| asset::Marker { time: m.time, name: m.name.clone() }).collect()
}

fn clip(id: ClipId, source: &doc::Clip, hidden: &BTreeSet<InstanceId>) -> asset::Clip {
	let timeline = &source.timeline;
	asset::Clip {
		name: id.0.to_string(),
		duration: source.duration.get(),
		samplers: timeline.samplers.iter().map(sampler).collect(),
		channels: timeline.channels.iter().map(channel).collect(),
		exposures: timeline
			.exposures
			.iter()
			.map(|e| asset::Exposure {
				slot: e.slot.clone(),
				start: e.start,
				end: e.end,
				attachment: e.attachment.clone(),
			})
			.collect(),
		children: timeline
			.children
			.iter()
			.filter(|c| !hidden.contains(&c.instance))
			.map(|c| asset::Child {
				instance: c.instance.0.to_string(),
				clip: c.clip.0.to_string(),
				start: c.start,
				end: c.end,
				offset: c.offset,
				rate: c.rate,
				time_channel: c.time_channel.clone(),
				mode: match c.mode {
					doc::Mode::Once => asset::Mode::Once,
					doc::Mode::Loop => asset::Mode::Loop,
					doc::Mode::Fixed => asset::Mode::Fixed,
				},
			})
			.collect(),
		markers: markers(source),
	}
}

fn empty_clip(name: String, duration: u32) -> asset::Clip {
	asset::Clip {
		name,
		duration,
		samplers: Vec::new(),
		channels: Vec::new(),
		exposures: Vec::new(),
		children: Vec::new(),
		markers: Vec::new(),
	}
}

fn binding(id: InstanceId, clip: String) -> asset::Child {
	child_binding(id.0.to_string(), clip)
}

fn child_binding(instance: String, clip: String) -> asset::Child {
	asset::Child {
		instance,
		clip,
		start: 0,
		end: None,
		offset: 0,
		rate: 1.,
		mode: asset::Mode::Once,
		time_channel: None,
	}
}

fn entry_name(id: Option<ClipId>) -> String {
	id.map_or_else(|| "static".into(), |id| id.0.to_string())
}

// G2DA stores offsets on clip edges. Specialize only the clips on overridden
// paths, including shared prefixes just once. Definitions and artwork stay shared.
fn specialize(animation: &Animation, definitions: &mut Definitions, root: InstanceId, hidden: &BTreeSet<InstanceId>) -> String {
	let instance = &animation.instances[&root];
	let mut variants = BTreeMap::new();
	let mut entry = entry_name(instance.clip_id);
	for offset in &instance.overrides.offsets {
		if offset.path.iter().any(|id| hidden.contains(id)) {
			continue;
		}
		let mut id = instance.clip_id.unwrap(); // Animation::validate checked the complete path.
		let mut name = format!("{}@{}", id.0, root.0);
		entry.clone_from(&name);
		for (index, &step) in offset.path.iter().enumerate() {
			let source = &animation.clips[&id];
			let (_, variant) = variants.entry(name.clone()).or_insert_with(|| {
				let mut variant = clip(id, source, hidden);
				variant.name.clone_from(&name);
				(source.definition_id, variant)
			});
			let child_id = step.0.to_string();
			let child = variant.children.iter_mut().find(|c| c.instance == child_id).unwrap();
			if index + 1 == offset.path.len() {
				child.offset = offset.offset;
			} else {
				id = source.timeline.children.iter().find(|c| c.instance == step).unwrap().clip;
				name = format!("{name}/{}", step.0);
				child.clip.clone_from(&name);
			}
		}
	}
	for (owner, variant) in variants.into_values() {
		definitions.get_mut(&owner).unwrap().clips.push(variant);
	}
	entry
}

// Parent channels take precedence over an instance's scalar defaults in the editor.
fn child_defaults(id: InstanceId, instance: &doc::Instance, parent: &mut asset::Definition) -> Result<()> {
	for (name, value) in &instance.overrides.parameters {
		let ParameterValue::Scalar(value) = value else {
			return Err(format!("{id:?}: G2DA v1 cannot bind boolean override '{name}'").into());
		};
		let target = id.0.to_string();
		for clip in &mut parent.clips {
			if !clip.children.iter().any(|c| c.instance == target) || clip.channels.iter().any(|c| c.target == target && c.property == *name) {
				continue;
			}
			clip.channels.push(asset::Channel {
				target: target.clone(),
				property: name.clone(),
				sampler: Some(clip.samplers.len()),
				parameter: None,
				scale_by: None,
			});
			clip.samplers.push(asset::Sampler {
				input: "time".into(),
				time_channel: None,
				keys: vec![asset::Key::Tick(0)],
				values: vec![*value],
				interpolation: asset::Interpolation::Hold,
				handles: Vec::new(),
			});
		}
	}
	Ok(())
}

pub(super) fn populate(animation: &Animation, definitions: &mut Definitions, scene: &mut asset::Definition, hidden: &BTreeSet<InstanceId>) -> Result<()> {
	for (&id, source) in &animation.clips {
		definitions.get_mut(&source.definition_id).unwrap().clips.push(clip(id, source, hidden));
	}
	let frame = animation.timebase.ticks_per_frame();
	for (&id, definition) in definitions.iter_mut() {
		if definition.clips.is_empty() || animation.instances.values().any(|i| i.definition_id == id && i.clip_id.is_none()) {
			let mut still = empty_clip("static".into(), frame);
			for (&child, placement) in &animation.instances {
				if placement.parent_definition_id == Some(id) && !hidden.contains(&child) {
					still.children.push(binding(child, entry_name(placement.clip_id)));
				}
			}
			definition.clips.push(still);
		}
	}
	let mut combined = empty_clip("scene".into(), 1);
	let mut marked = BTreeSet::new();
	for (&id, instance) in &animation.instances {
		if instance.parent_definition_id.is_some() || hidden.contains(&id) {
			continue;
		}
		let source = instance.clip_id.map(|key| &animation.clips[&key]);
		let mut entry = empty_clip(format!("{}/{}", id.0, entry_name(instance.clip_id)), source.map_or(frame, |clip| clip.duration.get()));
		if let Some(source) = source {
			entry.markers = markers(source);
			if marked.insert(instance.clip_id) {
				combined.markers.extend(markers(source));
			}
		}
		let selected = specialize(animation, definitions, id, hidden);
		entry.children.push(binding(id, selected.clone()));
		combined.children.push(binding(id, selected));
		combined.duration = combined.duration.max(entry.duration);
		for (name, &param) in &animation.definitions[&instance.definition_id].rig.parameters {
			let input = format!("{}.{name}", id.0);
			let value = instance.overrides.parameters.get(name).copied().unwrap_or_else(|| param.default_value());
			scene.parameters.push(parameter(input.clone(), param, value));
			if matches!(value, ParameterValue::Scalar(_)) {
				for clip in [&mut entry, &mut combined] {
					clip.channels.push(asset::Channel {
						sampler: None,
						parameter: Some(input.clone()),
						target: id.0.to_string(),
						property: name.clone(),
						scale_by: None,
					});
				}
			}
		}
		scene.clips.push(entry);
	}
	scene.clips.push(combined);
	for (&id, instance) in &animation.instances {
		if let Some(parent) = instance.parent_definition_id {
			child_defaults(id, instance, definitions.get_mut(&parent).unwrap())?;
		}
	}
	Ok(())
}

/// A layer or nested clip can be selected without rebinding an authored placement.
/// Add one identity placement per requested definition to the private render snapshot.
/// These entries never enter the scene clip, editor document or exported G2DA file.
pub(crate) fn add_local_clip(root: &mut asset::Definition, id: ClipId, clip: &doc::Clip) {
	let instance = format!("definition/{}", clip.definition_id.0);
	if !root.instances.iter().any(|item| item.id == instance) {
		root.instances.push(asset::Instance {
			id: instance.clone(),
			definition: clip.definition_id.0.to_string(),
			parent: None,
			local: Default::default(),
		});
	}
	let mut entry = empty_clip(id.0.to_string(), clip.duration.get());
	entry.children.push(child_binding(instance, id.0.to_string()));
	root.clips.push(entry);
}
