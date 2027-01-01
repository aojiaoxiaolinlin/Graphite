//! Skin authoring works in the same attachment space and point order as sampling.
use super::super::{Error, SelectionError, rig::bind_world};
use super::{attachment_transform, drawing, mesh, outlines};
use crate::messages::animation::contract::authoring::{AttachmentRef, AuthoringEdit, SkinEdit, WeightPool};
use crate::messages::portfolio::document::node_graph::document_node_definitions::resolve_network_node_type;
use crate::messages::portfolio::document::utility_types::document_metadata::{DocumentMetadata, LayerNodeIdentifier};
use crate::messages::portfolio::document::utility_types::network_interface::NodeNetworkInterface;
use crate::messages::prelude::*;
use crate::selection::{Access, LayerFill, document_targets, fill_details, selected_targets};
use document_format::animation::{Animation, Definition, DefinitionId, Deformation, Influence, Skin, SkinMesh, Slot, TimelineError};
use glam::{DAffine2, DVec2};
use graph_craft::document::NodeId;
use std::collections::BTreeMap;

fn invalid(message: &str) -> Error {
	SelectionError::InvalidParameter(message.into()).into()
}

// A rig started on a blank page has a logical instance but no source group yet.
// Wrap the drawing in place. Do not claim its siblings or another symbol's source.
pub(in crate::selection::timeline) struct GroupMove {
	layer: LayerNodeIdentifier,
	group: LayerNodeIdentifier,
	create: Option<(LayerNodeIdentifier, usize, String)>,
}

impl GroupMove {
	pub(in crate::selection::timeline) fn apply(self, network: &mut NodeNetworkInterface) {
		if let Some((parent, index, name)) = self.create {
			let mut merge = resolve_network_node_type("Merge").expect("Merge layer").default_node_template();
			merge.display_name = name;
			network.insert_node(self.group.to_node(), merge, &[]);
			network.move_layer_to_stack(self.group, parent, index, &[]);
		}
		network.move_layer_to_stack(self.layer, self.group, 0, &[]);
	}

	pub(in crate::selection::timeline) fn queue(self, next: Animation, responses: &mut VecDeque<Message>) {
		responses.add(DocumentMessage::StartTransaction);
		if let Some((parent, insert_index, alias)) = self.create {
			let id = self.group.to_node();
			responses.add(GraphOperationMessage::NewCustomLayer {
				id,
				nodes: vec![],
				parent,
				insert_index,
			});
			responses.add(NodeGraphMessage::SetDisplayNameImpl {
				node_id: id,
				network_path: vec![],
				alias,
			});
		}
		responses.add(NodeGraphMessage::MoveLayerToStack {
			layer: self.layer,
			parent: self.group,
			insert_index: 0,
		});
		// EndTransaction snapshots both the modified graph and this animation attribute.
		responses.add(DocumentMessage::SetAnimationPreview { animation: Box::new(next) });
		responses.add(DocumentMessage::NameInteraction { action: "Edit Skin".into() });
		responses.add(DocumentMessage::EndTransaction);
		responses.add(DocumentMessage::DocumentStructureChanged);
		responses.add(NodeGraphMessage::RunDocumentGraph);
		responses.add(NodeGraphMessage::SendGraph);
		responses.add(AnimationMessage::RefreshView);
	}
}

fn bind(animation: &mut Animation, id: DefinitionId, binding: &AttachmentRef, layer_id: u64, make_default: bool, network: &NodeNetworkInterface) -> Result<Option<GroupMove>, Error> {
	let layer = selected_targets(network, std::iter::once(&layer_id.to_string()), Access::Edit)?[0];
	let (_, vector) = drawing(network, Some(layer_id), &binding.attachment)?;
	if vector.point_count() == 0 || layer.has_children(network.document_metadata()) || network.layer_path_node(layer).is_none() {
		return Err(invalid("Select an editable vector path"));
	}
	let metadata = network.document_metadata();
	let parent = layer.parent(metadata).ok_or(SelectionError::InvalidParent)?;
	let owner = layer
		.ancestors(metadata)
		.take_while(|&p| p != LayerNodeIdentifier::ROOT_PARENT)
		.find_map(|ancestor| animation.definitions.iter().find(|(_, d)| d.layer_id == Some(ancestor.to_node().0)).map(|(&id, _)| id));
	let def = animation.definitions.get_mut(&id).ok_or_else(|| TimelineError::reference("definition", id.0))?;
	let plan = match (owner, def.layer_id) {
		(Some(source), _) if source == id => None,
		(None, None) => {
			let group = LayerNodeIdentifier::new_unchecked(NodeId::new());
			let index = parent.children(metadata).position(|child| child == layer).ok_or(SelectionError::InvalidParent)?;
			def.layer_id = Some(group.to_node().0);
			Some(GroupMove {
				layer,
				group,
				create: Some((parent, index, def.name.clone())),
			})
		}
		(None, Some(source)) => {
			let group = LayerNodeIdentifier::new_unchecked(NodeId(source));
			if group.parent(metadata) != Some(parent) || network.selected_nodes().layer_locked(group, network) || DocumentMetadata::transform_node_value(group, network) != DAffine2::IDENTITY {
				return Err(invalid("Select a path inside the definition's source group"));
			}
			Some(GroupMove { layer, group, create: None })
		}
		_ => return Err(invalid("A drawing cannot belong to two definitions")),
	};
	let slots = &mut def.rig.slots;
	let slot = if let Some(slot) = slots.iter_mut().find(|slot| slot.id == binding.slot) {
		slot
	} else {
		slots.push(Slot {
			id: binding.slot.clone(),
			joint: None,
			default_attachment: None,
			attachments: Default::default(),
			deformations: Default::default(),
		});
		slots.last_mut().unwrap()
	};
	let name = &binding.attachment;
	if slot.attachments.get(name).copied().flatten() != Some(layer_id) && slot.deformations.contains_key(name) {
		return Err(invalid("Use a new attachment name to preserve the existing skin and morphs"));
	}
	slot.attachments.insert(name.clone(), Some(layer_id));
	if make_default {
		slot.default_attachment = Some(name.clone());
	}
	Ok(plan)
}

struct Segment {
	joint: u32,
	start: DVec2,
	delta: DVec2,
}

impl Segment {
	fn distance(&self, p: DVec2) -> f64 {
		let v = p - self.start;
		let len = self.delta.length_squared();
		let t = if len > 0. { (v.dot(self.delta) / len).clamp(0., 1.) } else { 0. };
		(v - self.delta * t).length_squared()
	}
}

fn auto(def: &Definition, id: DefinitionId, binding: &AttachmentRef, layer_id: Option<u64>, joints: &[String], network: &NodeNetworkInterface) -> Result<(u32, Skin), Error> {
	let (layer, vector) = drawing(network, layer_id, &binding.attachment)?;
	if matches!(fill_details(layer, network).0, LayerFill::None) {
		return Err(invalid("Fill the closed vector path before skinning it"));
	}
	let transform = attachment_transform(layer, def, network);
	let points: Vec<_> = vector.positions().map(|p| transform.transform_point2(p)).collect();
	let curves = outlines(&vector, None, &binding.attachment, &mut [])?;
	if curves.iter().any(|c| !c.closed) || points.iter().any(|p| !p.is_finite()) {
		return Err(invalid("Automatic skinning needs finite, closed contours"));
	}
	let mesh = mesh::tessellate(&mesh::flatten_contours(&points, &curves)).ok_or_else(|| invalid("The drawing has no triangulable fill. Check for crossing edges."))?;
	let rig = &def.rig;
	let world = bind_world(rig, id)?;
	// A joint rotates the outgoing segment, including when the child isn't
	// selected. Leaf joints act as point handles. Keep storage indices intact.
	let mut segments = Vec::new();
	for name in joints {
		let index = rig
			.joints
			.iter()
			.position(|j| &j.id == name && !rig.sockets.contains_key(name))
			.ok_or_else(|| TimelineError::reference("bone", name))?;
		let start = world[index].translation;
		let joint = index as u32;
		let before = segments.len();
		for (child, _) in rig.joints.iter().enumerate().filter(|(_, j)| j.parent.as_ref() == Some(name) && !rig.sockets.contains_key(&j.id)) {
			segments.push(Segment {
				joint,
				start,
				delta: world[child].translation - start,
			});
		}
		if segments.len() == before {
			segments.push(Segment { joint, start, delta: DVec2::ZERO });
		}
	}
	// A soft radius proportional to the skeleton avoids a discontinuity on
	// the centerline and keeps the result invariant under uniform scaling.
	let radius = segments.iter().map(|s| s.delta.length()).fold(0., f64::max) * 0.16;
	let soft = radius.max(1e-8).powi(2);
	let weights = |p: DVec2| {
		let mut distances = BTreeMap::<u32, f64>::new();
		for segment in &segments {
			let d = segment.distance(p);
			distances.entry(segment.joint).and_modify(|v| *v = v.min(d)).or_insert(d);
		}
		let mut row: Vec<_> = distances.into_iter().map(|(joint, d)| Influence { joint, weight: 1. / (soft + d) }).collect();
		let total: f64 = row.iter().map(|i| i.weight).sum();
		for i in &mut row {
			i.weight /= total;
		}
		row
	};
	let mesh = SkinMesh {
		weights: mesh.vertices.iter().map(|&p| weights(p.into())).collect(),
		vertices: mesh.vertices,
		triangles: vec![mesh.triangles],
		// At other poses the player retessellates the exact deformed Béziers.
		scale_range: [0.01, 2.],
		pose_ranges: vec![],
	};
	Ok((
		points.len() as u32,
		Skin {
			inverse_bind: world.iter().map(|m| m.inverse().to_cols_array()).collect(),
			weights: points.into_iter().map(weights).collect(),
			bend: None,
			mesh: Some(mesh),
		},
	))
}

pub(in crate::selection::timeline) fn prepare(edit: &AuthoringEdit, animation: &mut Animation, network: &NodeNetworkInterface) -> Result<Option<GroupMove>, Error> {
	let AuthoringEdit::Skin { definition_id, binding, operation } = edit else {
		return Err(invalid("Expected a skin edit"));
	};
	let id = *definition_id;
	if let SkinEdit::BindLayer { layer_id, make_default } = operation {
		return bind(animation, id, binding, *layer_id, *make_default, network);
	}
	let def = animation.definitions.get_mut(&id).ok_or_else(|| TimelineError::reference("definition", id.0))?;
	let index = def
		.rig
		.slots
		.iter()
		.position(|slot| slot.id == binding.slot)
		.ok_or_else(|| TimelineError::reference("slot", &binding.slot))?;
	let name = &binding.attachment;
	let layer_id = def.rig.slots[index]
		.attachments
		.get(name)
		.copied()
		.flatten()
		.ok_or_else(|| TimelineError::reference("attachment layer", name))?;
	document_targets(network, std::iter::once(&layer_id.to_string()), Access::Edit)?;
	match operation {
		SkinEdit::BindLayer { .. } => unreachable!(),
		SkinEdit::AutoSkin { joints } => {
			let (point_count, skin) = auto(def, id, binding, Some(layer_id), joints, network)?;
			let deform = def.rig.slots[index].deformations.entry(name.clone()).or_insert_with(|| Deformation {
				point_count,
				skin: None,
				morphs: vec![],
			});
			deform.check_point_count(name, point_count as usize)?;
			deform.skin = Some(skin);
		}
		SkinEdit::SetWeights { pool, rows } => {
			let skin = def.rig.slots[index]
				.deformations
				.get_mut(name)
				.and_then(|d| d.skin.as_mut())
				.ok_or_else(|| invalid("Skin the attachment first"))?;
			let target = match pool {
				WeightPool::ControlPoint => &mut skin.weights,
				WeightPool::MeshVertex => &mut skin.mesh.as_mut().ok_or_else(|| invalid("No mesh for this attachment"))?.weights,
			};
			for row in rows {
				if row.influences.iter().any(|i| def.rig.joints.get(i.joint as usize).is_none_or(|j| def.rig.sockets.contains_key(&j.id))) {
					return Err(invalid("Expected a bone in the stored joint palette"));
				}
				let dest = target.get_mut(row.index as usize).ok_or_else(|| invalid("Unknown weight row"))?;
				let total: f64 = row.influences.iter().map(|i| i.weight).sum();
				*dest = row
					.influences
					.iter()
					.filter(|i| i.weight > 0.)
					.map(|i| Influence {
						joint: i.joint,
						weight: i.weight / total,
					})
					.collect();
			}
		}
	}
	Ok(None)
}
