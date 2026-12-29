use super::{SelectionError, editable_node, layer_id};
use crate::messages::portfolio::document::graph_operation::transform_utils;
use crate::messages::portfolio::document::graph_operation::utility_types::{ModifyInputsContext, TransformIn};
use crate::messages::portfolio::document::node_graph::document_node_definitions::DefinitionIdentifier;
use crate::messages::portfolio::document::utility_types::document_metadata::{DocumentMetadata, LayerNodeIdentifier};
use crate::messages::portfolio::document::utility_types::network_interface::NodeNetworkInterface;
use crate::messages::prelude::*;
use glam::{DAffine2, DVec2};
use graph_craft::document::value::TaggedValue;
use graphene_std::renderer::Quad;
use graphene_std::transform_nodes::transform;
use serde::Deserialize;

/// Scale along document axes, rotate clockwise about the shared pivot, then move it.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SelectionTransform {
	/// Relative displacement in document units, mutually exclusive with position.
	pub translate: Option<DVec2>,
	/// Absolute destination of the pivot in document coordinates.
	pub position: Option<DVec2>,
	pub scale: Option<DVec2>,
	pub rotation_degrees: Option<f64>,
	/// Defaults to the center of the targeted layers' combined geometric bounds.
	pub pivot: Option<DVec2>,
}

pub(super) fn document_bounds(layer: LayerNodeIdentifier, metadata: &DocumentMetadata) -> Option<[DVec2; 2]> {
	metadata.bounding_box_with_transform(layer, metadata.transform_to_document_as_rendered(layer))
}

pub(super) fn invertible(matrix: DAffine2) -> bool {
	matrix.is_finite() && matrix.matrix2.determinant().is_normal()
}

/// The graph operation rewrites all four transform parameters. Keep connections and animated
/// parameters intact by only accepting a local transform made entirely of static values.
pub(super) fn editable_transform(layer: LayerNodeIdentifier, network: &NodeNetworkInterface) -> Option<DAffine2> {
	let metadata = network.document_metadata();
	if network.is_artboard(&layer.to_node(), &[]) || !metadata.is_evaluated(layer) || !invertible(metadata.parent_to_document(layer)) {
		return None;
	}
	let reference = DefinitionIdentifier::ProtoNode(transform::IDENTIFIER);
	let Some(id) = ModifyInputsContext::locate_node_in_layer_chain(&reference, layer, network) else {
		if let Some(paint) = ModifyInputsContext::transform_insertion_paint_node(layer, network)
			&& !editable_node(paint, layer, network)
		{
			return None;
		}
		return network.layer_chain_hosts_node(&layer.to_node(), &[], &transform::IDENTIFIER).then_some(DAffine2::IDENTITY);
	};
	let node = network.document_node(&id, &[])?;
	if !editable_node(id, layer, network)
		|| !matches!(node.input_value(transform::TranslationInput), Some(TaggedValue::DVec2(_)))
		|| !matches!(node.input_value(transform::RotationInput), Some(TaggedValue::Number(_)))
		|| !matches!(node.input_value(transform::ScaleInput), Some(TaggedValue::DVec2(_)))
		|| !matches!(node.input_value(transform::SkewInput), Some(TaggedValue::DVec2(_)))
	{
		return None;
	}
	let current = transform_utils::get_current_transform(&node.inputs);
	invertible(current).then_some(current)
}

impl SelectionTransform {
	fn delta(&self, layers: &[LayerNodeIdentifier], metadata: &DocumentMetadata) -> Result<DAffine2, SelectionError> {
		if self.position.is_some() && self.translate.is_some() {
			return Err(SelectionError::InvalidTransform);
		}
		if self.position.is_none() && self.translate.is_none() && self.scale.is_none() && self.rotation_degrees.is_none() {
			return Err(SelectionError::EmptyEdit);
		}
		let scale = self.scale.unwrap_or(DVec2::ONE);
		let angle = self.rotation_degrees.unwrap_or(0.) % 360.;
		let pivot = match self.pivot {
			Some(point) => point,
			None if scale == DVec2::ONE && angle == 0. && self.position.is_none() => DVec2::ZERO,
			None => {
				let mut bounds = None;
				for &layer in layers {
					let extent = document_bounds(layer, metadata).ok_or_else(|| SelectionError::UnsupportedTransform(layer_id(layer)))?;
					bounds = Some(bounds.map_or(extent, |previous| Quad::combine_bounds(previous, extent)));
				}
				let [min, max] = bounds.ok_or(SelectionError::InvalidTargets)?;
				(min + max) / 2.
			}
		};
		let destination = self.position.unwrap_or(pivot + self.translate.unwrap_or_default());
		let delta = DAffine2::from_scale_angle_translation(scale, angle.to_radians(), destination) * DAffine2::from_translation(-pivot);
		invertible(delta).then_some(delta).ok_or(SelectionError::InvalidTransform)
	}

	pub(super) fn plan(&self, targets: &HashSet<LayerNodeIdentifier>, network: &NodeNetworkInterface, messages: &mut Vec<Message>) -> Result<(), SelectionError> {
		let metadata = network.document_metadata();
		// A targeted child already inherits the delta of its targeted parent. An unrequested
		// selected parent must not suppress a requested child.
		let roots: Vec<_> = metadata
			.all_layers()
			.filter(|layer| targets.contains(layer) && !layer.ancestors(metadata).skip(1).any(|parent| targets.contains(&parent)))
			.collect();
		let delta = self.delta(&roots, metadata)?;
		if delta == DAffine2::IDENTITY {
			return Ok(());
		}
		for layer in roots {
			let current = editable_transform(layer, network).ok_or_else(|| SelectionError::UnsupportedTransform(layer_id(layer)))?;
			let parent = metadata.parent_to_document(layer);
			let transform = parent.inverse() * delta * parent * current;
			if !invertible(transform) {
				return Err(SelectionError::InvalidTransform);
			}
			messages.push(
				GraphOperationMessage::TransformSet {
					layer,
					transform,
					transform_in: TransformIn::Local,
					skip_rerender: false,
				}
				.into(),
			);
		}
		Ok(())
	}
}
