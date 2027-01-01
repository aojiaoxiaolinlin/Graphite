//! Resolve the selected drawing after channel evaluation, exposure selection and joint solving.
pub(super) mod edit;
mod mesh;
use super::{Pose, RigInputs};
use crate::messages::animation::{contract::authoring::AttachmentRef, panel::SkinCanvas};
use crate::messages::portfolio::document::utility_types::document_metadata::{DocumentMetadata, LayerNodeIdentifier};
use crate::messages::portfolio::document::utility_types::network_interface::NodeNetworkInterface;
use crate::selection::symbols::placement_matrix;
use animation_rig::{Bone, solve_two_bone};
use document_format::animation::{Animation, BendPool, Definition, Deformation, Influence, ParameterValue, Rig, SurfaceSocket, TimelineError};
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
	for definition in animation.definitions.values() {
		for socket in definition.rig.sockets.values().flatten() {
			surface_rest(definition, network, socket)?;
		}
	}
	for slot in animation.definitions.values().flat_map(|d| &d.rig.slots) {
		for (name, binding) in &slot.deformations {
			source(network, slot.attachments[name], name, binding)?;
		}
	}
	Ok(())
}

// The editable vector pool contributes one source path, possibly with several
// welded contours. Keep original curve indices even when a bend splits a curve.
struct SurfaceSample<'a> {
	name: &'a str,
	source: &'a SurfaceSocket,
	piece: Option<(usize, f64)>,
}

fn surface_position(contours: &[ContourPose], points: &[DVec2], socket: &SurfaceSocket, piece: Option<(usize, f64)>) -> Result<DVec2, TimelineError> {
	let invalid = || TimelineError::reference("surface segment", &socket.attachment);
	let contour = contours.get(socket.contour as usize).filter(|_| socket.path == 0).ok_or_else(invalid)?;
	let (i, t) = piece.unwrap_or((socket.segment as usize, socket.t));
	let segment = contour.segments.get(i).ok_or_else(invalid)?;
	let start = if i == 0 { contour.start } else { *contour.segments[i - 1].last().ok_or_else(invalid)? };
	let mut curve = [DVec2::ZERO; 4];
	for (dest, index) in curve.iter_mut().zip(std::iter::once(&start).chain(segment)) {
		*dest = *points.get(*index as usize).ok_or_else(invalid)?;
	}
	for n in (1..=segment.len()).rev() {
		for i in 0..n {
			curve[i] = curve[i].lerp(curve[i + 1], t);
		}
	}
	Ok(curve[0])
}

pub(super) fn surface_rest(def: &Definition, network: &NodeNetworkInterface, socket: &SurfaceSocket) -> Result<(Option<String>, [f64; 2]), TimelineError> {
	let slot = def.rig.slots.iter().find(|s| s.id == socket.slot).ok_or_else(|| TimelineError::reference("slot", &socket.slot))?;
	let layer = slot.attachments.get(&socket.attachment).copied().flatten();
	let (layer, vector) = drawing(network, layer, &socket.attachment)?;
	let curves = outlines(&vector, None, &socket.attachment, &mut [])?;
	let points = vector.positions().collect::<Vec<_>>();
	let point = surface_position(&curves, &points, socket, None)?;
	let rest = attachment_transform(layer, def, network).transform_point2(point);
	Ok((slot.joint.clone(), rest.to_array()))
}

fn outlines(vector: &VectorGeometry, mut pool: Option<&mut BendPool>, name: &str, sockets: &mut [SurfaceSample<'_>]) -> Result<Vec<ContourPose>, TimelineError> {
	let invalid = || TimelineError::reference("deformation path", name);
	let mut output = Vec::new();
	for contour in contours(vector.point_count(), &vector.paths) {
		let mut segments = Vec::new();
		let mut source_segment = 0;
		for part in contour.parts {
			let path = vector.paths.element(part as usize).ok_or_else(invalid)?;
			let stride = curve_type_at(&vector.paths, part as usize).stride();
			let indices: Vec<_> = path.references().collect();
			for curve in indices.windows(stride + 1).step_by(stride) {
				if let Some(pool) = &mut pool {
					let mut start = 0.;
					pool.split(curve, |piece, end| {
						for sample in sockets.iter_mut() {
							let source = sample.source;
							if sample.piece.is_none() && source.contour as usize == output.len() && source.segment == source_segment && source.t <= end {
								sample.piece = Some((segments.len(), (source.t - start) / (end - start)));
							}
						}
						start = end;
						segments.push(piece.to_vec());
					})
					.map_err(|_| invalid())?;
				} else {
					segments.push(curve[1..].to_vec());
				}
				source_segment += 1;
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
		slot.contours = outlines(&vector, None, name, &mut [])?;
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
			let mut sockets: Vec<_> = rig
				.sockets
				.iter()
				.filter_map(|(key, binding)| {
					let surface = binding.as_ref().filter(|s| s.slot == slot.id && s.attachment == *name)?;
					Some(SurfaceSample {
						name: key,
						source: surface,
						piece: None,
					})
				})
				.collect();
			let Some(binding) = slot.deformations.get(name) else {
				for sample in sockets {
					let (_, point) = surface_rest(definition, network, sample.source)?;
					let pose = self.joints.get_mut(sample.name).unwrap();
					pose.local.translation = point;
					pose.world.translation = drawing.world.transform_point2(point.into());
				}
				continue;
			};
			let (layer, vector) = source(network, drawing.layer_id, name, binding)?;
			let transform = attachment_transform(layer, definition, network);
			let mut rest: Vec<_> = vector.positions().map(|p| transform.transform_point2(p).to_array()).collect();
			let bend = binding.skin.as_ref().and_then(|skin| skin.bend);
			let mut pool = bend.map(|bend| BendPool::new(bend, &mut rest));
			drawing.contours = outlines(&vector, pool.as_mut(), name, &mut sockets)?;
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
			for sample in sockets {
				if bend.is_some() && sample.piece.is_none() {
					return Err(TimelineError::reference("surface segment", sample.name));
				}
				let pose = self.joints.get_mut(sample.name).unwrap();
				pose.world.translation = surface_position(&drawing.contours, &drawing.points, sample.source, sample.piece)?;
				pose.local.translation = drawing.world.inverse().transform_point2(pose.world.translation).to_array();
				if !pose.local.translation.into_iter().all(f64::is_finite) {
					return Err(TimelineError::Transform(sample.name.into()));
				}
			}
		}
		Ok(())
	}
}

pub(crate) fn weight_canvas(def: &Definition, network: &NodeNetworkInterface, binding: &AttachmentRef) -> Option<SkinCanvas> {
	let slot = def.rig.slots.iter().find(|s| s.id == binding.slot)?;
	let name = &binding.attachment;
	let d = slot.deformations.get(name)?;
	let skin = d.skin.as_ref()?;
	let (layer, vector) = source(network, *slot.attachments.get(name)?, name, d).ok()?;
	let transform = attachment_transform(layer, def, network);
	let points: Vec<_> = vector.positions().map(|p| transform.transform_point2(p)).collect();
	let curves = outlines(&vector, None, name, &mut []).ok()?;
	let mut canvas = SkinCanvas {
		contours: mesh::flatten_contours(&points, &curves),
		points: points.into_iter().map(|p| p.to_array()).collect(),
		point_weights: skin.weights.clone(),
		..Default::default()
	};
	if let Some(mesh) = &skin.mesh {
		canvas.vertices.clone_from(&mesh.vertices);
		canvas.mesh_weights.clone_from(&mesh.weights);
		canvas.faces = mesh.triangles.iter().flatten().copied().collect();
	}
	Some(canvas)
}

pub(crate) fn pose_canvas(pose: &Pose) -> SkinCanvas {
	let mut canvas = SkinCanvas::default();
	for slot in pose.slots.iter().filter(|s| !s.points.is_empty()) {
		let rings = mesh::flatten_contours(&slot.points, &slot.contours);
		if slot.contours.iter().all(|c| c.closed)
			&& let Some(mesh) = mesh::tessellate(&rings)
		{
			let base = canvas.vertices.len() as u32;
			canvas.vertices.extend(mesh.vertices);
			canvas.faces.extend(mesh.triangles.iter().map(|face| face.map(|i| i + base)));
		}
		canvas.contours.extend(rings);
	}
	canvas
}
