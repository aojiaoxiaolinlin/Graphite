//! Resolve the selected drawing after channel evaluation, exposure selection and joint solving.
use super::{Pose, RigInputs};
use crate::messages::portfolio::document::utility_types::document_metadata::{DocumentMetadata, LayerNodeIdentifier};
use crate::messages::portfolio::document::utility_types::network_interface::NodeNetworkInterface;
use crate::selection::symbols::placement_matrix;
use animation_rig::{Bone, solve_two_bone};
use document_format::animation::{Animation, BendPool, Definition, Deformation, Influence, ParameterValue, Rig, TimelineError};
use glam::{DAffine2, DVec2};
use graph_craft::document::NodeId;
use graphene_std::vector::{VectorGeometry, curve_type_at};
use graphene_std::vector_types::vector::contours;
use serde::Serialize;
use std::collections::BTreeMap;

pub(super) type MorphWeights<'a> = BTreeMap<(&'a str, &'a str), f64>;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ContourPose {
	pub start: u32,
	/// Each segment lists its zero, one or two handles followed by its endpoint.
	pub segments: Vec<Vec<u32>>,
	pub closed: bool,
}

fn source(network: &NodeNetworkInterface, layer: Option<u64>, name: &str, binding: &Deformation) -> Result<(LayerNodeIdentifier, VectorGeometry), TimelineError> {
	let (layer, vector) = drawing(network, layer, name)?;
	binding.check_point_count(name, vector.point_count())?;
	Ok((layer, vector))
}

fn drawing(network: &NodeNetworkInterface, layer: Option<u64>, name: &str) -> Result<(LayerNodeIdentifier, VectorGeometry), TimelineError> {
	let id = layer.ok_or_else(|| TimelineError::reference("deformation layer", name))?;
	let layer = LayerNodeIdentifier::new_unchecked(NodeId(id));
	let vector = network
		.compute_modified_vector(layer)
		.or_else(|| {
			// Hidden source groups may never have rendered. An unfed Path stores the entire
			// editable pool in its modification, including the original handle order.
			let (node, modification) = network.layer_path_node(layer)?;
			if network.document_network().nodes.get(&node)?.inputs.first()?.as_node().is_some() {
				return None;
			}
			let mut geometry = VectorGeometry::default();
			modification?.apply(&mut geometry.vector, &mut geometry.paths);
			Some(geometry)
		})
		.ok_or_else(|| TimelineError::reference("deformation vector layer", id))?;
	Ok((layer, vector))
}

pub(super) fn validate_sources(animation: &Animation, network: &NodeNetworkInterface) -> Result<(), TimelineError> {
	for slot in animation.definitions.values().flat_map(|d| &d.rig.slots) {
		for (name, binding) in &slot.deformations {
			source(network, slot.attachments[name], name, binding)?;
		}
	}
	Ok(())
}

fn outlines(vector: &VectorGeometry, mut pool: Option<&mut BendPool>, name: &str) -> Result<Vec<ContourPose>, TimelineError> {
	let invalid = || TimelineError::reference("deformation path", name);
	let mut output = Vec::new();
	for contour in contours(vector.point_count(), &vector.paths) {
		let mut segments = Vec::new();
		for part in contour.parts {
			let path = vector.paths.element(part as usize).ok_or_else(invalid)?;
			let stride = curve_type_at(&vector.paths, part as usize).stride();
			let indices: Vec<_> = path.references().collect();
			for curve in indices.windows(stride + 1).step_by(stride) {
				if let Some(pool) = &mut pool {
					pool.split(curve, |piece, _| segments.push(piece.to_vec())).map_err(|_| invalid())?;
				} else {
					segments.push(curve[1..].to_vec());
				}
			}
		}
		output.push(ContourPose {
			start: contour.entry,
			segments,
			closed: contour.closed,
		});
	}
	Ok(output)
}

fn blend(point: DVec2, palette: &[DAffine2], row: impl Iterator<Item = Influence>) -> DVec2 {
	let mut world = DVec2::ZERO;
	let mut total = 0.;
	for influence in row.filter(|i| i.weight > 0.) {
		world += influence.weight * palette[influence.joint as usize].transform_point2(point);
		total += influence.weight;
	}
	world / total
}

// Render metadata can describe any visible placement of a hidden source. Walk the source
// layers instead, stopping at the same definition group the exporter evaluates in isolation.
fn attachment_transform(layer: LayerNodeIdentifier, definition: &Definition, network: &NodeNetworkInterface) -> DAffine2 {
	let mut transform = DAffine2::IDENTITY;
	for ancestor in layer.ancestors(network.document_metadata()).take_while(|&id| id != LayerNodeIdentifier::ROOT_PARENT) {
		transform = DocumentMetadata::transform_node_value(ancestor, network) * transform;
		if Some(ancestor.to_node().0) == definition.layer_id {
			break;
		}
	}
	transform
}

/// The unmodified pool is the reference for an inbetween's morph offsets, even for a rigid drawing.
pub(super) fn rest_drawing(slot: &mut super::SlotPose, definition: &Definition, network: &NodeNetworkInterface) -> Result<Vec<DVec2>, TimelineError> {
	let name = slot.attachment.as_deref().unwrap_or_default();
	let (layer, vector) = drawing(network, slot.layer_id, name)?;
	let transform = attachment_transform(layer, definition, network);
	let rest: Vec<_> = vector.positions().map(|point| transform.transform_point2(point)).collect();
	if slot.points.is_empty() {
		slot.contours = outlines(&vector, None, name)?;
		slot.points = rest.iter().map(|&point| slot.world.transform_point2(point)).collect();
	}
	Ok(rest)
}

impl Pose {
	pub(super) fn solve_ik(&mut self, rig: &Rig, inputs: Option<&RigInputs>) {
		if rig.two_bone_ik.is_empty() {
			return;
		}
		let parents: BTreeMap<_, _> = rig.joints.iter().map(|joint| (&joint.id, joint.parent.as_ref())).collect();
		let scalar = |id: &str| match self.parameters[id] {
			ParameterValue::Scalar(v) => v,
			ParameterValue::Bool(_) => unreachable!("validated IK axis"),
		};
		for ik in &rig.two_bone_ik {
			let weight = inputs.and_then(|controls| controls.ik_weights.get(&ik.tip)).copied().unwrap_or(ik.weight);
			let target = DVec2::new(scalar(&ik.target.x), scalar(&ik.target.y));
			let mut parent = DAffine2::IDENTITY;
			let mut ancestor = parents[&ik.root];
			while let Some(name) = ancestor {
				parent = placement_matrix(self.joints[name].local, [0.; 2]) * parent;
				ancestor = parents[name];
			}
			let bone = |name: &str| {
				let local = self.joints[name].local;
				Bone {
					translation: local.translation.into(),
					rotation: local.rotation,
					scale: local.scale.into(),
				}
			};
			let tip = self.joints[&ik.tip].local.translation.into();
			let [root, mid] = solve_two_bone(parent, bone(&ik.root), bone(&ik.mid), tip, target, ik.clockwise, weight);
			self.joints.get_mut(&ik.root).expect("validated IK root").local.rotation = root;
			self.joints.get_mut(&ik.mid).expect("validated IK mid").local.rotation = mid;
		}
	}

	pub(super) fn deform(&mut self, definition: &Definition, network: &NodeNetworkInterface, weights: &MorphWeights) -> Result<(), TimelineError> {
		let rig = &definition.rig;
		for (slot, drawing) in rig.slots.iter().zip(&mut self.slots) {
			let Some(name) = drawing.attachment.as_deref() else { continue };
			let Some(binding) = slot.deformations.get(name) else { continue };
			let (layer, vector) = source(network, drawing.layer_id, name, binding)?;
			let transform = attachment_transform(layer, definition, network);
			let mut rest: Vec<_> = vector.positions().map(|p| transform.transform_point2(p).to_array()).collect();
			let bend = binding.skin.as_ref().and_then(|skin| skin.bend);
			let mut pool = bend.map(|bend| BendPool::new(bend, &mut rest));
			drawing.contours = outlines(&vector, pool.as_mut(), name)?;
			let mut deltas = BTreeMap::<u32, DVec2>::new();
			for morph in &binding.morphs {
				let Some(&weight) = weights.get(&(slot.id.as_str(), morph.name.as_str())) else { continue };
				let added = pool.as_ref().map(|pool| pool.new_offsets(morph.offsets.iter().copied())).unwrap_or_default();
				for offset in morph.offsets.iter().chain(&added) {
					*deltas.entry(offset.point).or_default() += weight * DVec2::from(offset.delta);
				}
			}
			let mut palette = Vec::new();
			if let Some(skin) = &binding.skin {
				palette.extend(
					rig.joints
						.iter()
						.zip(&skin.inverse_bind)
						.map(|(joint, matrix)| self.joints[&joint.id].world * DAffine2::from_cols_array(matrix)),
				);
			}
			for (i, base) in rest.into_iter().enumerate() {
				// Morph in local space first, but evaluate the weight field at the rest position.
				let point = DVec2::from(base) + deltas.get(&(i as u32)).copied().unwrap_or_default();
				let world = match &binding.skin {
					None => drawing.world.transform_point2(point),
					Some(skin) => match skin.bend {
						Some(bend) => blend(point, &palette, bend.influences(base)),
						None => blend(point, &palette, skin.weights[i].iter().copied()),
					},
				};
				if !world.is_finite() {
					return Err(TimelineError::Transform(name.into()));
				}
				drawing.points.push(world);
			}
		}
		Ok(())
	}
}
