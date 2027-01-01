//! Rig operations only mutate the transaction's working copy. Joint storage order is
//! independent of hierarchy order because the skin pools use numeric joint indices.
use super::{Error, SelectionError, skin};
use crate::messages::animation::contract::authoring::{AuthoringEdit, RigEdit, SocketBinding};
use crate::messages::portfolio::document::utility_types::network_interface::NodeNetworkInterface;
use crate::selection::symbols::placement_matrix;
use document_format::animation::{
	Animation, Clip, ClipId, Definition, DefinitionId, Instance, InstanceId, Joint, LocalTransform, Parameter, ParameterValue, Rig, SurfaceSocket, Target, TimelineError,
};
use glam::DAffine2;
use std::collections::BTreeMap;

fn invalid(reason: &str) -> Error {
	SelectionError::InvalidParameter(reason.into()).into()
}

fn name_ok(name: &str) -> Result<(), Error> {
	if name.is_empty() || name.trim() != name || name.chars().any(char::is_control) {
		return Err(invalid("Use a nonempty name without control characters or surrounding whitespace"));
	}
	Ok(())
}

// On a blank page the first click also creates the playable, metadata-only
// definition. Existing definitions, including unclipped ones, keep their owners.
fn bootstrap(animation: &mut Animation, id: DefinitionId) {
	animation.definitions.insert(
		id,
		Definition {
			name: "Rig".into(),
			origin: [0.; 2],
			layer_id: None,
			rig: Rig::default(),
		},
	);
	animation.clips.insert(
		ClipId(1),
		Clip {
			definition_id: id,
			name: "Pose".into(),
			duration: animation.timebase.ticks_per_second().try_into().expect("nonzero timebase"),
			timeline: Default::default(),
		},
	);
	animation.instances.insert(
		InstanceId(1),
		Instance {
			definition_id: id,
			clip_id: Some(ClipId(1)),
			transform: LocalTransform::default(),
			layer_id: None,
			parent_definition_id: None,
			opacity: None,
			overrides: Default::default(),
		},
	);
}

fn joint_index(rig: &Rig, name: &str) -> Result<usize, Error> {
	rig.joints.iter().position(|j| j.id == name).ok_or_else(|| TimelineError::reference("joint", name).into())
}

pub(super) fn bind_world(rig: &Rig, id: DefinitionId) -> Result<Vec<DAffine2>, Error> {
	let mut matrices = BTreeMap::new();
	for joint in rig.joint_order(id)? {
		let parent = joint.parent.as_ref().map_or(DAffine2::IDENTITY, |key| matrices[key]);
		let world = parent * placement_matrix(joint.rest, [0.; 2]);
		if !world.is_finite() || !world.inverse().is_finite() {
			return Err(TimelineError::Transform(joint.id.clone()).into());
		}
		matrices.insert(&joint.id, world);
	}
	Ok(rig.joints.iter().map(|j| matrices[&j.id]).collect())
}

fn delete_joint(rig: &mut Rig, index: usize) -> Result<(), Error> {
	// All symbolic references are checked by Animation::validate. Never silently
	// move a painted influence to a different bone when compacting the palette.
	let remap = |i: &mut u32| -> Result<(), Error> {
		if *i as usize == index {
			return Err(invalid("Remove the joint's skin bindings before deleting it"));
		}
		if *i as usize > index {
			*i -= 1;
		}
		Ok(())
	};
	for skin in rig.slots.iter_mut().flat_map(|s| s.deformations.values_mut()).filter_map(|d| d.skin.as_mut()) {
		for influence in skin.weights.iter_mut().flatten() {
			remap(&mut influence.joint)?;
		}
		if let Some(bend) = &mut skin.bend {
			for joint in &mut bend.joints {
				remap(joint)?;
			}
		}
		if let Some(mesh) = &mut skin.mesh {
			for influence in mesh.weights.iter_mut().flatten() {
				remap(&mut influence.joint)?;
			}
			for range in &mut mesh.pose_ranges {
				remap(&mut range.joint)?;
			}
		}
		skin.inverse_bind.remove(index);
	}
	rig.joints.remove(index);
	Ok(())
}

fn rename(animation: &mut Animation, id: DefinitionId, joint: &str, name: &str) -> Result<(), Error> {
	name_ok(name)?;
	let rig = &mut animation.definitions.get_mut(&id).unwrap().rig;
	let index = joint_index(rig, joint)?;
	let replace = |key: &mut String| {
		if key == joint {
			*key = name.into();
		}
	};
	replace(&mut rig.joints[index].id);
	for parent in rig.joints.iter_mut().filter_map(|j| j.parent.as_mut()) {
		replace(parent);
	}
	for parent in rig.slots.iter_mut().filter_map(|s| s.joint.as_mut()) {
		replace(parent);
	}
	for chain in &mut rig.two_bone_ik {
		replace(&mut chain.root);
		replace(&mut chain.mid);
		replace(&mut chain.tip);
	}
	for key in rig.layers.iter_mut().flat_map(|l| &mut l.mask) {
		replace(key);
	}
	for clip in animation.clips.values_mut().filter(|c| c.definition_id == id) {
		for parent in clip.timeline.children.iter_mut().filter_map(|c| c.joint.as_mut()) {
			replace(parent);
		}
		for channel in &mut clip.timeline.channels {
			if let Target::Joint { joint, .. } = &mut channel.target {
				replace(joint);
			}
		}
	}
	Ok(())
}

pub(super) fn apply(edit: &AuthoringEdit, animation: &mut Animation, network: &NodeNetworkInterface) -> Result<(), Error> {
	let AuthoringEdit::Rig { definition_id, operation } = edit else {
		return Err(invalid("Expected a rig edit"));
	};
	let id = *definition_id;
	if animation.definitions.is_empty() && id == DefinitionId(1) && matches!(operation, RigEdit::CreateJoint { joint } if joint.parent.is_none()) {
		bootstrap(animation, id);
	}
	let definition = animation.definitions.get_mut(&id).ok_or_else(|| TimelineError::reference("definition", id.0))?;
	let rig = &definition.rig;
	let before = bind_world(rig, id)?;
	let bone = |name: &str| {
		if rig.sockets.contains_key(name) {
			return Err(invalid("Edit the named socket in the sockets panel"));
		}
		joint_index(rig, name)
	};
	match operation {
		RigEdit::CreateJoint { joint } => {
			name_ok(&joint.id)?;
			definition.rig.joints.push(joint.clone());
		}
		RigEdit::ConnectJoint { joint, parent } => {
			let index = bone(joint)?;
			definition.rig.joints[index].parent.clone_from(parent);
		}
		RigEdit::RenameJoint { joint, name } => {
			bone(joint)?;
			return rename(animation, id, joint, name);
		}
		RigEdit::DeleteJoint { joint } => {
			let index = bone(joint)?;
			return delete_joint(&mut definition.rig, index);
		}
		RigEdit::SetRestPose { joint, rest } => {
			let index = bone(joint)?;
			definition.rig.joints[index].rest = *rest;
		}
		RigEdit::CreateIk { chain, target_local } | RigEdit::EditIk { chain, target_local, .. } => {
			let rig = &mut definition.rig;
			for (name, &value) in [(&chain.target.x, &target_local[0]), (&chain.target.y, &target_local[1])] {
				name_ok(name)?;
				let axis = rig.parameters.entry(name.clone()).or_insert(Parameter::Scalar { default: value, range: None });
				if !axis.accepts(ParameterValue::Scalar(value)) {
					return Err(TimelineError::Parameter(name.clone()).into());
				}
				if let Parameter::Scalar { default, .. } = axis {
					*default = value;
				}
			}
			if let RigEdit::EditIk { tip, .. } = operation {
				let existing = rig.two_bone_ik.iter_mut().find(|ik| ik.tip == *tip).ok_or_else(|| TimelineError::reference("IK tip", tip))?;
				*existing = chain.clone();
			} else {
				rig.two_bone_ik.push(chain.clone());
			}
			return Ok(());
		}
		RigEdit::DeleteIk { tip } => {
			let index = rig.two_bone_ik.iter().position(|ik| ik.tip == *tip).ok_or_else(|| TimelineError::reference("IK tip", tip))?;
			definition.rig.two_bone_ik.remove(index);
			// Parameters are live inputs and may still drive channels or other chains.
			return Ok(());
		}
		RigEdit::CreateSocket { name, binding } | RigEdit::EditSocket { name, binding } => {
			name_ok(name)?;
			let (parent, rest, surface) = match binding {
				SocketBinding::Transform { joint, local } => (Some(joint.clone()), *local, None),
				SocketBinding::Surface { binding, path, contour, segment, t } => {
					let surface = SurfaceSocket {
						slot: binding.slot.clone(),
						attachment: binding.attachment.clone(),
						path: *path,
						contour: *contour,
						segment: *segment,
						t: *t,
					};
					let (parent, translation) = skin::surface_rest(definition, network, &surface)?;
					(parent, LocalTransform { translation, ..Default::default() }, Some(surface))
				}
			};
			let joint = Joint { id: name.clone(), parent, rest };
			if matches!(operation, RigEdit::CreateSocket { .. }) {
				definition.rig.joints.push(joint);
			} else {
				let index = socket_index(rig, name)?;
				definition.rig.joints[index] = joint;
			}
			definition.rig.sockets.insert(name.clone(), surface);
		}
		RigEdit::DeleteSocket { name } => {
			let index = socket_index(rig, name)?;
			definition.rig.sockets.remove(name);
			return delete_joint(&mut definition.rig, index);
		}
	}

	// Preserve attachment space even when a parent moves. Only updated matrices
	// are recomputed so an unchanged pose remains an exact no-op.
	let rig = &mut definition.rig;
	let after = bind_world(rig, id)?;
	for skin in rig.slots.iter_mut().flat_map(|s| s.deformations.values_mut()).filter_map(|d| d.skin.as_mut()) {
		for (i, &world) in after.iter().enumerate() {
			if i == skin.inverse_bind.len() {
				skin.inverse_bind.push(world.inverse().to_cols_array());
			} else if before[i] != world {
				skin.inverse_bind[i] = (world.inverse() * before[i] * DAffine2::from_cols_array(&skin.inverse_bind[i])).to_cols_array();
			}
		}
	}
	Ok(())
}

fn socket_index(rig: &Rig, name: &str) -> Result<usize, Error> {
	let index = joint_index(rig, name)?;
	let legacy = (name == "tip" || name.starts_with("socket") || name.ends_with("_socket"))
		&& rig.joints[index].parent.is_some()
		&& !rig.joints.iter().any(|j| j.parent.as_deref() == Some(name))
		&& !rig.slots.iter().any(|s| s.joint.as_deref() == Some(name));
	if !rig.sockets.contains_key(name) && !legacy {
		return Err(TimelineError::reference("socket", name).into());
	}
	Ok(index)
}

#[cfg(test)]
mod tests;
