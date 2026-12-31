//! Non-intrusive document-level reads and export helpers that do not alter the artist's selection.

use super::idempotency::IdempotentRecord;
use super::path::LayerPath;
use super::procedural::{ProceduralNodeSummary, can_add_modifier, procedural_node_summaries};
use super::{Access, LayerFill, LayerStroke, SelectionError, blend_mode_details, document_targets, fill_details, layer_id, opacity_details, path, stroke_details, transform};
use crate::application::Editor;
use crate::messages::frontend::utility_types::{ExportBounds, FileType};
use crate::messages::portfolio::document::utility_types::document_metadata::LayerNodeIdentifier;
use crate::messages::portfolio::document::utility_types::network_interface::{FlowType, NodeNetworkInterface};
use crate::node_graph_executor::ExportConfig;
use glam::DVec2;
use graphene_std::renderer::Quad;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum LayerKind {
	Artboard,
	Group,
	Layer,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DocumentSnapshot {
	pub document_id: String,
	/// Opaque document content token, independent of pan and zoom.
	pub revision: String,
	/// Wait for a fresh snapshot before using its bounds to position artwork.
	pub geometry_pending: bool,
	/// Current artist selection in layer-panel order.
	pub selected_layer_ids: Vec<String>,
	/// Document layers in layer-panel order (top to bottom).
	pub layers: Vec<DocumentLayer>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DocumentLayer {
	pub id: String,
	pub parent_id: Option<String>,
	/// Direct children in layer-panel order.
	pub child_ids: Vec<String>,
	pub kind: LayerKind,
	/// Nesting depth below the document root (0 for top-level layers and artboards).
	pub depth: usize,
	/// 0-based position in the document's full layer-panel order.
	pub panel_index: usize,
	pub name: String,
	pub selected: bool,
	pub locked: bool,
	pub visible: bool,
	/// Min and max corners of the last evaluated geometry, when available.
	pub document_bounds: Option<[[f64; 2]; 2]>,
	pub viewport_bounds: Option<[[f64; 2]; 2]>,
	pub fill: LayerFill,
	pub can_set_fill: bool,
	pub stroke: Option<LayerStroke>,
	pub can_set_stroke: bool,
	pub opacity: Option<f64>,
	pub can_set_opacity: bool,
	pub blend_mode: Option<String>,
	pub can_set_blend_mode: bool,
	pub can_transform: bool,
	pub can_edit_path: bool,
	pub can_edit_parameters: bool,
	pub can_add_modifier: bool,
	pub procedural_nodes: Vec<ProceduralNodeSummary>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReadLayers {
	pub document_id: Option<String>,
	pub revision: Option<String>,
	/// When omitted, returns all layers in the document in panel order.
	pub layer_ids: Option<Vec<String>>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReadPaths {
	pub document_id: String,
	pub revision: String,
	pub layer_ids: Vec<String>,
}

/// Structured outcome of a document-level write operation.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WriteOutcome {
	pub document_id: String,
	pub revision: String,
	pub geometry_pending: bool,
	pub created_layer_ids: Vec<String>,
	pub affected_layer_ids: Vec<String>,
	pub replayed: bool,
	#[serde(default, skip_serializing_if = "HashMap::is_empty")]
	pub refs: HashMap<String, String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExportPngOptions {
	pub artboard_id: Option<String>,
	pub layer_ids: Option<Vec<String>>,
	pub bounds: Option<[[f64; 2]; 2]>,
	pub padding: Option<f64>,
	pub scale_factor: Option<f64>,
}

pub(super) fn layer_kind(layer: LayerNodeIdentifier, network: &NodeNetworkInterface) -> LayerKind {
	let node = layer.to_node();
	if network.is_artboard(&node, &[]) {
		return LayerKind::Artboard;
	}
	if layer.has_children(network.document_metadata()) {
		return LayerKind::Group;
	}
	// An empty group created via NewCustomLayer has no upstream non-layer content in its horizontal flow.
	if network.is_merge(&node, &[]) {
		let has_content = network.upstream_flow_back_from_nodes(vec![node], &[], FlowType::HorizontalFlow).any(|upstream| upstream != node);
		if !has_content {
			return LayerKind::Group;
		}
	}
	LayerKind::Layer
}

pub(super) fn is_container(layer: LayerNodeIdentifier, network: &NodeNetworkInterface) -> bool {
	layer == LayerNodeIdentifier::ROOT_PARENT || matches!(layer_kind(layer, network), LayerKind::Artboard | LayerKind::Group)
}

fn build_document_layer(
	layer: LayerNodeIdentifier,
	panel_index: usize,
	selected_set: &HashSet<LayerNodeIdentifier>,
	geometry_pending: bool,
	network: &NodeNetworkInterface,
) -> DocumentLayer {
	let metadata = network.document_metadata();
	let selected = network.selected_nodes();
	let locked = selected.layer_locked(layer, network);
	let (fill, can_fill) = fill_details(layer, network);
	let (stroke, can_stroke) = stroke_details(layer, network);
	let (opacity, can_opacity) = opacity_details(layer, network);
	let (blend_mode, can_blend_mode) = blend_mode_details(layer, network);
	let procedural_nodes = procedural_node_summaries(layer, locked, network);
	let can_edit_parameters = !locked && procedural_nodes.iter().any(|node| node.editable_parameter_count > 0);
	let can_add_mod = can_add_modifier(layer, locked, network);
	let depth = layer.ancestors(metadata).skip(1).take_while(|&ancestor| ancestor != LayerNodeIdentifier::ROOT_PARENT).count();
	DocumentLayer {
		id: layer_id(layer),
		parent_id: layer.parent(metadata).filter(|&parent| parent != LayerNodeIdentifier::ROOT_PARENT).map(layer_id),
		child_ids: layer.children(metadata).map(layer_id).collect(),
		kind: layer_kind(layer, network),
		depth,
		panel_index,
		name: network.display_name(&layer.to_node(), &[]),
		selected: selected_set.contains(&layer),
		locked,
		visible: selected.layer_visible(layer, network),
		document_bounds: transform::document_bounds(layer, metadata).map(|bounds| bounds.map(Into::into)),
		viewport_bounds: metadata.bounding_box_viewport(layer).map(|bounds| bounds.map(Into::into)),
		can_set_fill: !locked && can_fill,
		fill,
		stroke: stroke.map(|(_, stroke)| stroke),
		can_set_stroke: !locked && can_stroke,
		opacity,
		can_set_opacity: !locked && can_opacity,
		blend_mode,
		can_set_blend_mode: !locked && can_blend_mode,
		can_transform: !locked && !geometry_pending && transform::editable_transform(layer, network).is_some(),
		can_edit_path: !locked && !geometry_pending && path::path_transform(layer, network, Access::Edit).is_some(),
		can_edit_parameters,
		can_add_modifier: can_add_mod,
		procedural_nodes,
	}
}

impl Editor {
	/// Read the full document layer tree without modifying the artist's selection.
	pub fn document_snapshot(&self) -> Result<DocumentSnapshot, SelectionError> {
		self.read_layers(&ReadLayers::default())
	}

	/// Read the geometry flag from the same document as a snapshot without walking its layers.
	pub fn document_geometry_pending(&self) -> Result<bool, SelectionError> {
		let (id, _) = self.selection_document()?;
		Ok(self.dispatcher.message_handlers.portfolio_message_handler.executor.geometry_pending(id))
	}

	/// Read all document layers or a specific subset by ID, without modifying the artist's selection.
	pub fn read_layers(&self, request: &ReadLayers) -> Result<DocumentSnapshot, SelectionError> {
		let (id, document) = self.selection_document()?;
		if let Some(expected_doc) = &request.document_id
			&& *expected_doc != id.0.to_string()
		{
			return Err(SelectionError::StaleDocument);
		}
		if let Some(expected_rev) = &request.revision
			&& *expected_rev != document.current_hash().to_string()
		{
			return Err(SelectionError::StaleDocument);
		}
		let geometry_pending = self.dispatcher.message_handlers.portfolio_message_handler.executor.geometry_pending(id);
		let metadata = document.metadata();
		let network = &document.network_interface;
		let selected = network.selected_nodes();
		let selected_layers: Vec<_> = selected.selected_layers(metadata).collect();
		let selected_set: HashSet<_> = selected_layers.iter().copied().collect();
		let selected_layer_ids = selected_layers.into_iter().map(layer_id).collect();

		let panel_indices: HashMap<LayerNodeIdentifier, usize> = metadata.all_layers().enumerate().map(|(index, layer)| (layer, index)).collect();

		let layers = if let Some(requested_ids) = &request.layer_ids {
			let targets = document_targets(network, requested_ids.iter(), Access::Read)?;
			targets
				.into_iter()
				.map(|layer| {
					let panel_index = panel_indices.get(&layer).copied().unwrap_or(0);
					build_document_layer(layer, panel_index, &selected_set, geometry_pending, network)
				})
				.collect()
		} else {
			metadata
				.all_layers()
				.enumerate()
				.map(|(panel_index, layer)| build_document_layer(layer, panel_index, &selected_set, geometry_pending, network))
				.collect()
		};

		Ok(DocumentSnapshot {
			document_id: id.0.to_string(),
			revision: document.current_hash().to_string(),
			geometry_pending,
			selected_layer_ids,
			layers,
		})
	}

	/// Resolve paths for any document layers by ID, in request order, without modifying the artist's selection.
	pub fn read_paths(&self, request: &ReadPaths) -> Result<Vec<LayerPath>, SelectionError> {
		let (id, document) = self.editable_document(&request.document_id, &request.revision)?;
		if self.dispatcher.message_handlers.portfolio_message_handler.executor.geometry_pending(id) {
			return Err(SelectionError::GeometryPending);
		}
		let network = &document.network_interface;
		document_targets(network, request.layer_ids.iter(), Access::Read)?
			.into_iter()
			.map(|layer| LayerPath::read(layer, network))
			.collect()
	}

	/// Build a standardized WriteOutcome from the current active document and an operation record.
	pub(super) fn write_outcome(&self, record: IdempotentRecord, replayed: bool) -> Result<WriteOutcome, SelectionError> {
		let (id, document) = self.selection_document()?;
		let geometry_pending = self.dispatcher.message_handlers.portfolio_message_handler.executor.geometry_pending(id);
		Ok(WriteOutcome {
			document_id: id.0.to_string(),
			revision: document.current_hash().to_string(),
			geometry_pending,
			created_layer_ids: record.created_layer_ids,
			affected_layer_ids: record.affected_layer_ids,
			replayed,
			refs: record.refs,
		})
	}

	/// Submit a PNG export for the whole artwork, an artboard, specific layers' combined bounds, or explicit document bounds.
	pub fn submit_png_export(&mut self, options: &ExportPngOptions) -> Result<(), SelectionError> {
		let (id, document) = self.selection_document()?;
		let scale_factor = options.scale_factor.unwrap_or(1.);
		if !scale_factor.is_finite() || scale_factor <= 0. {
			return Err(SelectionError::InvalidExportBounds);
		}
		let padding = options.padding.unwrap_or(0.);
		if !padding.is_finite() || padding < 0. {
			return Err(SelectionError::InvalidExportBounds);
		}
		let mode_count = usize::from(options.bounds.is_some()) + usize::from(options.layer_ids.is_some()) + usize::from(options.artboard_id.is_some());
		if mode_count > 1 {
			return Err(SelectionError::InvalidExportBounds);
		}
		let pad_vec = DVec2::splat(padding);
		let (bounds, custom_bounds) = if let Some([min, max]) = options.bounds {
			let min = DVec2::from(min);
			let max = DVec2::from(max);
			if !min.is_finite() || !max.is_finite() || max.x <= min.x || max.y <= min.y {
				return Err(SelectionError::InvalidExportBounds);
			}
			(ExportBounds::AllArtwork, Some([min - pad_vec, max + pad_vec]))
		} else if let Some(layer_ids) = &options.layer_ids {
			if self.dispatcher.message_handlers.portfolio_message_handler.executor.geometry_pending(id) {
				return Err(SelectionError::GeometryPending);
			}
			let network = &document.network_interface;
			let targets = document_targets(network, layer_ids.iter(), Access::Read)?;
			let mut combined: Option<[DVec2; 2]> = None;
			for layer in targets {
				let extent = network
					.document_metadata()
					.bounding_box_document(layer)
					.or_else(|| transform::document_bounds(layer, network.document_metadata()))
					.ok_or(SelectionError::InvalidExportBounds)?;
				combined = Some(combined.map_or(extent, |prev| Quad::combine_bounds(prev, extent)));
			}
			let [min, max] = combined.ok_or(SelectionError::InvalidExportBounds)?;
			(ExportBounds::AllArtwork, Some([min - pad_vec, max + pad_vec]))
		} else if let Some(artboard_id) = &options.artboard_id {
			let network = &document.network_interface;
			let artboard = LayerNodeIdentifier::ROOT_PARENT
				.children(network.document_metadata())
				.find(|&layer| network.is_artboard(&layer.to_node(), &[]) && layer_id(layer) == *artboard_id)
				.ok_or(SelectionError::InvalidArtboard)?;
			if padding > 0. {
				let [min, max] = network.document_metadata().bounding_box_document(artboard).ok_or(SelectionError::InvalidExportBounds)?;
				(ExportBounds::Artboard(artboard), Some([min - pad_vec, max + pad_vec]))
			} else {
				(ExportBounds::Artboard(artboard), None)
			}
		} else {
			(ExportBounds::AllArtwork, None)
		};

		let export_config = ExportConfig {
			name: "Preview".into(),
			file_type: FileType::Png,
			scale_factor,
			bounds,
			custom_bounds,
			text_as_outlines: false,
			animation_time: 0.,
			artboard_name: None,
			artboard_count: 0,
		};
		let portfolio = &mut self.dispatcher.message_handlers.portfolio_message_handler;
		let document = portfolio.documents.get(&id).ok_or(SelectionError::NoDocument)?;
		portfolio
			.executor
			.submit_document_export(document, id, export_config)
			.map_err(|_| SelectionError::InvalidExportBounds)
	}
}

#[cfg(test)]
mod tests {
	use super::SelectionError;
	use crate::messages::prelude::DocumentMessage;
	use crate::test_utils::EditorTestUtils;

	#[tokio::test]
	async fn geometry_status_follows_snapshot_scope_during_edits() {
		let mut editor = EditorTestUtils::create();
		assert_eq!(editor.editor.document_geometry_pending(), Err(SelectionError::NoDocument));

		editor.new_document().await;
		assert_eq!(editor.editor.document_geometry_pending(), Ok(false));
		let node_id = editor.create_empty_subgraph_at(0, 0).await;
		editor.handle_message(DocumentMessage::EnterNestedNetwork { node_id }).await;
		assert_eq!(editor.editor.document_geometry_pending(), Err(SelectionError::NestedNetwork));

		editor.handle_message(DocumentMessage::ExitNestedNetwork { steps_back: 1 }).await;
		editor.dispatch(DocumentMessage::StartTransaction);
		editor.render_without_applying().await;
		assert_eq!(editor.editor.document_geometry_pending(), Ok(true));
	}
}
