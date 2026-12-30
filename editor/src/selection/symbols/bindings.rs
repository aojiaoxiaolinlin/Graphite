//! Keep placements edited through the ordinary layer tools in the same history step as the graph.

use super::*;
use crate::selection::opacity_details;
use graphene_std::transform::Transform;
use std::collections::HashMap;

type Sources = HashMap<LayerNodeIdentifier, DefinitionId>;

fn layer(id: u64) -> LayerNodeIdentifier {
	LayerNodeIdentifier::new_unchecked(NodeId(id))
}

pub(super) fn sources(animation: &Animation) -> Sources {
	animation.definitions.iter().filter_map(|(&id, definition)| Some((layer(definition.layer_id?), id))).collect()
}

pub(super) fn owner(sources: &Sources, network: &NodeNetworkInterface, child: LayerNodeIdentifier) -> Option<DefinitionId> {
	child.ancestors(network.document_metadata()).find_map(|ancestor| sources.get(&ancestor).copied())
}

impl DocumentMessageHandler {
	/// Preflight moves of instances and whole subtrees, including earlier moves in a batch.
	pub(in crate::selection) fn validate_symbol_move(&self, targets: &[LayerNodeIdentifier], parent: LayerNodeIdentifier) -> Result<(), SelectionError> {
		if self.animation.definitions.is_empty() {
			return Ok(());
		}
		let sources = sources(&self.animation);
		let destination = owner(&sources, &self.network_interface, parent);
		let moved = |child: LayerNodeIdentifier| child.ancestors(self.metadata()).any(|ancestor| targets.contains(&ancestor));
		if destination.is_some() && sources.keys().any(|&source| moved(source)) {
			return Err(SelectionError::InvalidSymbol("Nest a symbol by placing an instance of its definition".into()));
		}
		let mut next = self.animation.clone();
		for instance in next.instances.values_mut() {
			let Some(child) = instance.layer_id.map(layer) else { continue };
			// Reaching a definition first means its entire source moves with the instance.
			instance.parent_definition_id = None;
			for ancestor in child.ancestors(self.metadata()) {
				if let Some(&id) = sources.get(&ancestor) {
					instance.parent_definition_id = Some(id);
					break;
				}
				if targets.contains(&ancestor) {
					instance.parent_definition_id = destination;
					break;
				}
			}
		}
		next.validate().map_err(|error| SelectionError::InvalidSymbol(error.to_string()))
	}

	pub(in crate::selection) fn validate_symbol_deletion(&self, targets: &[LayerNodeIdentifier]) -> Result<(), SelectionError> {
		let removed = |child: LayerNodeIdentifier| child.ancestors(self.metadata()).any(|ancestor| targets.contains(&ancestor));
		for (source, id) in sources(&self.animation) {
			if removed(source)
				&& (self.animation.instances.values().any(|i| i.definition_id == id && !i.layer_id.map(layer).is_some_and(removed))
					|| self.animation.clips.values().any(|clip| clip.definition_id == id))
			{
				return Err(SelectionError::InvalidSymbol(format!("Symbol definition {} is still referenced", id.0)));
			}
		}
		Ok(())
	}

	pub(crate) fn refresh_symbol_bindings(&mut self) {
		let animation = &mut self.animation;
		if animation.definitions.is_empty() {
			return;
		}
		let network = &self.network_interface;
		let exists = |id| network.document_network().nodes.contains_key(&NodeId(id));
		animation.instances.retain(|_, instance| instance.layer_id.is_none_or(exists));
		animation.definitions.retain(|&id, definition| {
			if definition.layer_id.is_some_and(|layer| !exists(layer)) {
				// A source deleted directly in the node graph may still have surviving references.
				definition.layer_id = None;
				return animation.instances.values().any(|i| i.definition_id == id) || animation.clips.values().any(|clip| clip.definition_id == id);
			}
			true
		});
		let sources = sources(animation);
		for instance in animation.instances.values_mut() {
			let Some(child) = instance.layer_id.map(layer) else { continue };
			instance.parent_definition_id = owner(&sources, network, child);
			if let (Some(value), _) = opacity_details(child, network)
				&& value != instance.opacity.unwrap_or(1.)
			{
				instance.opacity = Some(value);
			}
			let reference = DefinitionIdentifier::ProtoNode(transform_node::IDENTIFIER);
			let Some(node) = ModifyInputsContext::locate_node_in_layer_chain(&reference, child, network).and_then(|id| network.document_node(&id, &[])) else {
				continue;
			};
			let matrix = transform_utils::get_current_transform(&node.inputs);
			let origin = animation.definitions[&instance.definition_id].origin;
			// Retain the authored angle and signed scales when the graph is already equivalent.
			if local_matrix(instance.transform, origin).is_ok_and(|original| original.abs_diff_eq(matrix, 1e-10)) {
				continue;
			}
			let (rotation, scale, _) = matrix.decompose_rotation_scale_skew();
			let origin = DVec2::from(origin);
			instance.transform = LocalTransform {
				translation: (matrix.transform_point2(origin) - origin).into(),
				rotation,
				scale: scale.into(),
			};
		}
	}
}
