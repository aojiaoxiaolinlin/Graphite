//! Document-level object mutations by explicit layer ID without altering the artist's selection,
//! plus multi-step atomic batch execution with in-batch `$ref` / `clientId` resolution and `requestId` idempotency.

use super::create::Shape;
use super::document::{WriteOutcome, is_container};
use super::idempotency::{IdempotencyCache, IdempotentRecord};
use super::path::{LayerEdit, path_transform};
use super::procedural::{LayerParameterEdit, ProceduralModifier, plan_add_procedural_modifier, plan_edit_layer_parameters};
use super::transform::SelectionTransform;
use super::{
	Access, BooleanOpKind, FillSpec, SelectionError, StrokeEdit, document_targets, layer_id, parse_blend_mode, plan_blending, plan_style, resolve_layer, transform, validate_fill_spec,
};
use crate::application::Editor;
use crate::messages::portfolio::document::graph_operation::utility_types::TransformIn;
use crate::messages::portfolio::document::utility_types::document_metadata::LayerNodeIdentifier;
use crate::messages::portfolio::document::utility_types::network_interface::{FlowType, InputConnector, NodeNetworkInterface, NodeTemplate};
use crate::messages::prelude::*;
use glam::{DAffine2, DVec2};
use graph_craft::document::value::TaggedValue;
use graph_craft::document::{NodeId, NodeInput};
use serde::Deserialize;
use std::collections::{HashMap, HashSet, VecDeque};

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EditLayers {
	pub document_id: String,
	pub revision: String,
	#[serde(default)]
	pub request_id: Option<String>,
	pub edits: Vec<DocumentLayerEdit>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DocumentLayerEdit {
	pub layer_id: String,
	pub name: Option<String>,
	pub fill: Option<FillSpec>,
	pub stroke: Option<StrokeEdit>,
	pub opacity: Option<f64>,
	pub blend_mode: Option<String>,
	pub transform: Option<SelectionTransform>,
	#[serde(default)]
	pub anchors: Vec<super::PathAnchor>,
	#[serde(default)]
	pub segments: Vec<super::PathSegmentEdit>,
	#[serde(default)]
	pub insert_anchors: Vec<super::InsertPathAnchor>,
	#[serde(default)]
	pub remove_anchors: Vec<super::RemovePathAnchor>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BooleanLayers {
	pub document_id: String,
	pub revision: String,
	#[serde(default)]
	pub request_id: Option<String>,
	#[serde(default)]
	pub client_id: Option<String>,
	pub layer_ids: Vec<String>,
	pub operation: BooleanOpKind,
	pub name: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GroupLayers {
	pub document_id: String,
	pub revision: String,
	#[serde(default)]
	pub request_id: Option<String>,
	#[serde(default)]
	pub client_id: Option<String>,
	pub layer_ids: Vec<String>,
	pub name: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DeleteLayers {
	pub document_id: String,
	pub revision: String,
	#[serde(default)]
	pub request_id: Option<String>,
	pub layer_ids: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DuplicateLayers {
	pub document_id: String,
	pub revision: String,
	#[serde(default)]
	pub request_id: Option<String>,
	pub items: Vec<DuplicateLayerItem>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DuplicateLayerItem {
	pub layer_id: String,
	#[serde(default)]
	pub client_id: Option<String>,
	pub name: Option<String>,
	/// Optional document-space translation applied to the duplicated layer.
	pub offset: Option<DVec2>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MoveLayers {
	pub document_id: String,
	pub revision: String,
	#[serde(default)]
	pub request_id: Option<String>,
	pub layer_ids: Vec<String>,
	/// Target parent layer/group/artboard ID, or null for the document root.
	pub parent_id: Option<String>,
	/// 0-based insertion index within target parent's children (panel order, top = 0). Defaults to 0.
	pub insert_index: Option<usize>,
	/// When true (default), compensate local transforms on reparent so visual document position stays unchanged.
	#[serde(default = "default_preserve_visual_transform")]
	pub preserve_visual_transform: bool,
}

fn default_preserve_visual_transform() -> bool {
	true
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BatchDocumentOps {
	pub document_id: String,
	pub revision: String,
	#[serde(default)]
	pub request_id: Option<String>,
	pub operations: Vec<DocumentOp>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "op", rename_all = "camelCase", rename_all_fields = "camelCase", deny_unknown_fields)]
pub enum DocumentOp {
	CreateShapes {
		artboard_id: Option<String>,
		parent_id: Option<String>,
		shapes: Vec<Shape>,
	},
	EditLayers {
		edits: Vec<DocumentLayerEdit>,
	},
	GroupLayers {
		client_id: Option<String>,
		layer_ids: Vec<String>,
		name: String,
	},
	DeleteLayers {
		layer_ids: Vec<String>,
	},
	DuplicateLayers {
		items: Vec<DuplicateLayerItem>,
	},
	MoveLayers {
		layer_ids: Vec<String>,
		parent_id: Option<String>,
		insert_index: Option<usize>,
		#[serde(default = "default_preserve_visual_transform")]
		preserve_visual_transform: bool,
	},
	BooleanLayers {
		client_id: Option<String>,
		layer_ids: Vec<String>,
		operation: BooleanOpKind,
		name: String,
	},
	EditLayerParameters {
		edits: Vec<LayerParameterEdit>,
	},
	AddProceduralModifier {
		layer_id: String,
		modifier: ProceduralModifier,
	},
	ImportSvg {
		#[serde(default)]
		client_id: Option<String>,
		svg: String,
		#[serde(default)]
		name: Option<String>,
		#[serde(default)]
		artboard_id: Option<String>,
		#[serde(default, alias = "parentId")]
		parent_layer_id: Option<String>,
		#[serde(default)]
		target_bounds: Option<[[f64; 2]; 2]>,
	},
}

fn resolve_ref(id: &str, refs: &HashMap<String, String>) -> Result<String, SelectionError> {
	if let Some(key) = id.strip_prefix('$') {
		refs.get(key).cloned().ok_or_else(|| SelectionError::InvalidReference(id.to_owned()))
	} else {
		Ok(id.to_owned())
	}
}

fn resolve_opt_ref(id: Option<&String>, refs: &HashMap<String, String>) -> Result<Option<String>, SelectionError> {
	id.map(|s| resolve_ref(s, refs)).transpose()
}

fn copy_layer_messages(
	layer: LayerNodeIdentifier,
	network: &NodeNetworkInterface,
	messages: &mut Vec<Message>,
) -> Result<LayerNodeIdentifier, SelectionError> {
	let mut copy_ids = HashMap::new();
	copy_ids.insert(layer.to_node(), NodeId(0));
	network
		.upstream_flow_back_from_nodes(vec![layer.to_node()], &[], FlowType::LayerChildrenUpstreamFlow)
		.enumerate()
		.for_each(|(index, node_id)| {
			copy_ids.insert(node_id, NodeId((index + 1) as u64));
		});
	let nodes: Vec<(NodeId, NodeTemplate)> = network.copy_nodes(&copy_ids, &[]).collect();
	let new_ids: HashMap<NodeId, NodeId> = nodes.iter().map(|(id, _)| (*id, NodeId::new())).collect();
	let &new_root = new_ids.get(&NodeId(0)).ok_or_else(|| SelectionError::NotFound(layer_id(layer)))?;
	messages.push(NodeGraphMessage::AddNodes { nodes, new_ids }.into());
	Ok(LayerNodeIdentifier::new_unchecked(new_root))
}

fn validate_move_destination(
	targets: &[LayerNodeIdentifier],
	parent: LayerNodeIdentifier,
	insert_index: usize,
	network: &NodeNetworkInterface,
) -> Result<(), SelectionError> {
	let metadata = network.document_metadata();
	if parent != LayerNodeIdentifier::ROOT_PARENT {
		if !is_container(parent, network) {
			return Err(SelectionError::InvalidParent);
		}
		if network.selected_nodes().layer_locked(parent, network) {
			return Err(SelectionError::Locked(layer_id(parent)));
		}
	}
	let child_count = parent.children(metadata).count();
	if insert_index > child_count {
		return Err(SelectionError::InvalidMove);
	}
	let any_artboard = targets.iter().any(|l| network.is_artboard(&l.to_node(), &[]));
	if any_artboard && parent != LayerNodeIdentifier::ROOT_PARENT {
		return Err(SelectionError::InvalidMove);
	}
	let has_top_level_artboards = LayerNodeIdentifier::ROOT_PARENT
		.children(metadata)
		.any(|l| network.is_artboard(&l.to_node(), &[]));
	let any_non_artboard = targets.iter().any(|l| !network.is_artboard(&l.to_node(), &[]));
	if any_non_artboard && parent == LayerNodeIdentifier::ROOT_PARENT && has_top_level_artboards {
		return Err(SelectionError::InvalidMove);
	}
	// Reject moving a layer into itself or one of its descendants.
	for &target in targets {
		if parent == target || parent.ancestors(metadata).any(|ancestor| ancestor == target) {
			return Err(SelectionError::InvalidMove);
		}
	}
	// Reject moving both a layer and its descendant in the same call.
	let target_set: HashSet<_> = targets.iter().copied().collect();
	if targets.iter().any(|layer| layer.ancestors(metadata).skip(1).any(|ancestor| target_set.contains(&ancestor))) {
		return Err(SelectionError::InvalidMove);
	}
	Ok(())
}

impl Editor {
	/// Edit arbitrary layers by ID (fill, stroke, document-space transform, path anchors/controls/topology)
	/// in a single undo step, without modifying the artist's selection.
	pub fn edit_layers(&mut self, request: &EditLayers) -> Result<(Vec<FrontendMessage>, WriteOutcome), SelectionError> {
		let request_id = IdempotencyCache::validate_request_id(request.request_id.as_deref())?;
		if let Some(req_id) = request_id
			&& let Some(record) = self.check_idempotent(&request.document_id, req_id)?
		{
			return Ok((Vec::new(), self.write_outcome(record, true)?));
		}
		let (id, document) = self.editable_document(&request.document_id, &request.revision)?;
		let geometry_pending = self.dispatcher.message_handlers.portfolio_message_handler.executor.geometry_pending(id);
		let (messages, affected_layer_ids) = plan_edit_layers_messages(&request.edits, &document.network_interface, geometry_pending)?;
		let frontend = self.apply_selection_edits(messages);
		let record = IdempotentRecord {
			affected_layer_ids,
			..Default::default()
		};
		if let Some(req_id) = request_id {
			self.idempotency.insert(id, req_id.to_owned(), record.clone());
		}
		Ok((frontend, self.write_outcome(record, false)?))
	}

	/// Group sibling layers by ID without modifying the artist's selection.
	pub fn group_layers(&mut self, request: &GroupLayers) -> Result<(Vec<FrontendMessage>, WriteOutcome), SelectionError> {
		let request_id = IdempotencyCache::validate_request_id(request.request_id.as_deref())?;
		if let Some(req_id) = request_id
			&& let Some(record) = self.check_idempotent(&request.document_id, req_id)?
		{
			return Ok((Vec::new(), self.write_outcome(record, true)?));
		}
		let (doc_id, document) = self.editable_document(&request.document_id, &request.revision)?;
		let (create_msgs, move_msgs, group_id, refs) = plan_group_layers_messages(&request.layer_ids, &request.name, request.client_id.as_deref(), &document.network_interface)?;
		let mut frontend = self.handle_message(DocumentMessage::StartTransaction);
		frontend.extend(self.handle_message(Message::Batched {
			messages: create_msgs.into_boxed_slice(),
		}));
		frontend.extend(self.handle_message(Message::Batched {
			messages: move_msgs.into_boxed_slice(),
		}));
		frontend.extend(self.repair_untyped_merge_inputs());
		frontend.extend(self.handle_message(DocumentMessage::EndTransaction));
		let record = IdempotentRecord {
			created_layer_ids: vec![group_id.clone()],
			affected_layer_ids: vec![group_id],
			refs,
		};
		if let Some(req_id) = request_id {
			self.idempotency.insert(doc_id, req_id.to_owned(), record.clone());
		}
		Ok((frontend, self.write_outcome(record, false)?))
	}


	/// Combine two or more sibling vector layers using a native Boolean Operation layer in one undo step,
	/// without modifying the artist's selection.
	pub fn boolean_layers(&mut self, request: &BooleanLayers) -> Result<(Vec<FrontendMessage>, WriteOutcome), SelectionError> {
		let request_id = IdempotencyCache::validate_request_id(request.request_id.as_deref())?;
		if let Some(req_id) = request_id
			&& let Some(record) = self.check_idempotent(&request.document_id, req_id)?
		{
			return Ok((Vec::new(), self.write_outcome(record, true)?));
		}
		let (doc_id, document) = self.editable_document(&request.document_id, &request.revision)?;
		let (create_msgs, move_msgs, bool_id, refs) =
			plan_boolean_layers_messages(&request.layer_ids, request.operation, &request.name, request.client_id.as_deref(), &document.network_interface)?;
		let mut frontend = self.handle_message(DocumentMessage::StartTransaction);
		frontend.extend(self.handle_message(Message::Batched {
			messages: create_msgs.into_boxed_slice(),
		}));
		frontend.extend(self.handle_message(Message::Batched {
			messages: move_msgs.into_boxed_slice(),
		}));
		frontend.extend(self.repair_untyped_merge_inputs());
		frontend.extend(self.handle_message(DocumentMessage::EndTransaction));
		let record = IdempotentRecord {
			created_layer_ids: vec![bool_id.clone()],
			affected_layer_ids: vec![bool_id],
			refs,
		};
		if let Some(req_id) = request_id {
			self.idempotency.insert(doc_id, req_id.to_owned(), record.clone());
		}
		Ok((frontend, self.write_outcome(record, false)?))
	}

	/// Delete layers by ID in a single undo step, keeping the rest of the artist's selection intact.
	pub fn delete_layers(&mut self, request: &DeleteLayers) -> Result<(Vec<FrontendMessage>, WriteOutcome), SelectionError> {
		let request_id = IdempotencyCache::validate_request_id(request.request_id.as_deref())?;
		if let Some(req_id) = request_id
			&& let Some(record) = self.check_idempotent(&request.document_id, req_id)?
		{
			return Ok((Vec::new(), self.write_outcome(record, true)?));
		}
		let (doc_id, document) = self.editable_document(&request.document_id, &request.revision)?;
		let (messages, affected_layer_ids) = plan_delete_layers_messages(&request.layer_ids, document)?;
		let frontend = self.apply_selection_edits(messages);
		let record = IdempotentRecord {
			affected_layer_ids,
			..Default::default()
		};
		if let Some(req_id) = request_id {
			self.idempotency.insert(doc_id, req_id.to_owned(), record.clone());
		}
		Ok((frontend, self.write_outcome(record, false)?))
	}


	/// Duplicate layers or groups by ID in a single undo step, without modifying the artist's selection.
	pub fn duplicate_layers(&mut self, request: &DuplicateLayers) -> Result<(Vec<FrontendMessage>, WriteOutcome), SelectionError> {
		let request_id = IdempotencyCache::validate_request_id(request.request_id.as_deref())?;
		if let Some(req_id) = request_id
			&& let Some(record) = self.check_idempotent(&request.document_id, req_id)?
		{
			return Ok((Vec::new(), self.write_outcome(record, true)?));
		}
		let (doc_id, document) = self.editable_document(&request.document_id, &request.revision)?;
		let original_selection: Vec<NodeId> = document.network_interface.selected_nodes().selected_nodes().copied().collect();
		let geometry_pending = self.dispatcher.message_handlers.portfolio_message_handler.executor.geometry_pending(doc_id);
		let (mut messages, created_layer_ids, refs) = plan_duplicate_layers_messages(&request.items, &document.network_interface, geometry_pending)?;
		// NodeGraphMessage::AddNodes selects the newly added nodes; restore the artist's selection.
		messages.push(NodeGraphMessage::SelectedNodesSet { nodes: original_selection }.into());
		let frontend = self.apply_selection_edits(messages);
		let record = IdempotentRecord {
			affected_layer_ids: created_layer_ids.clone(),
			created_layer_ids,
			refs,
		};
		if let Some(req_id) = request_id {
			self.idempotency.insert(doc_id, req_id.to_owned(), record.clone());
		}
		Ok((frontend, self.write_outcome(record, false)?))
	}


	/// Reorder layers within a parent or reparent them across containers in a single undo step,
	/// compensating local transforms when reparenting so visual document positions are preserved.
	pub fn move_layers(&mut self, request: &MoveLayers) -> Result<(Vec<FrontendMessage>, WriteOutcome), SelectionError> {
		let request_id = IdempotencyCache::validate_request_id(request.request_id.as_deref())?;
		if let Some(req_id) = request_id
			&& let Some(record) = self.check_idempotent(&request.document_id, req_id)?
		{
			return Ok((Vec::new(), self.write_outcome(record, true)?));
		}
		let (doc_id, document) = self.editable_document(&request.document_id, &request.revision)?;
		let geometry_pending = self.dispatcher.message_handlers.portfolio_message_handler.executor.geometry_pending(doc_id);
		let (messages, affected_layer_ids) = plan_move_layers_messages(
			&request.layer_ids,
			request.parent_id.as_deref(),
			request.insert_index,
			request.preserve_visual_transform,
			document,
			geometry_pending,
		)?;
		let frontend = self.apply_selection_edits(messages);
		let record = IdempotentRecord {
			affected_layer_ids,
			..Default::default()
		};
		if let Some(req_id) = request_id {
			self.idempotency.insert(doc_id, req_id.to_owned(), record.clone());
		}
		Ok((frontend, self.write_outcome(record, false)?))
	}


	/// Execute a sequence of document operations in one atomic undo transaction, supporting
	/// `clientId` declarations and `$clientId` references across steps within the same batch.
	/// Any validation or execution failure aborts the entire transaction cleanly.
	pub fn apply_document_batch(&mut self, request: &BatchDocumentOps) -> Result<(Vec<FrontendMessage>, WriteOutcome), SelectionError> {
		let request_id = IdempotencyCache::validate_request_id(request.request_id.as_deref())?;
		if let Some(req_id) = request_id
			&& let Some(record) = self.check_idempotent(&request.document_id, req_id)?
		{
			return Ok((Vec::new(), self.write_outcome(record, true)?));
		}
		if request.operations.is_empty() {
			return Err(SelectionError::EmptyEdit);
		}
		let (doc_id, document) = self.editable_document(&request.document_id, &request.revision)?;
		let original_selection: Vec<NodeId> = document.network_interface.selected_nodes().selected_nodes().copied().collect();

		// Start one outer transaction so every step shares one undo record and can be aborted atomically.
		let mut all_frontend = self.handle_message(Message::Batched {
			messages: Box::new([
				DocumentMessage::StartTransaction.into(),
				DocumentMessage::NameInteraction { action: "Document Batch Edit".into() }.into(),
			]),
		});

		let mut refs: HashMap<String, String> = HashMap::new();
		let mut created_layer_ids: Vec<String> = Vec::new();
		let mut affected_set: HashSet<String> = HashSet::new();
		let mut affected_layer_ids: Vec<String> = Vec::new();

		let mut push_affected = |ids: Vec<String>| {
			for id in ids {
				if affected_set.insert(id.clone()) {
					affected_layer_ids.push(id);
				}
			}
		};

		let step_result: Result<(), SelectionError> = (|| {
			for op in &request.operations {
				let geometry_pending = self.dispatcher.message_handlers.portfolio_message_handler.executor.geometry_pending(doc_id);
				let (_, document) = self.selection_document()?;
				let network = &document.network_interface;
				let metadata = document.metadata();

				let messages: Vec<Message> = match op {
					DocumentOp::CreateShapes { artboard_id, parent_id, shapes } => {
						if shapes.is_empty() {
							return Err(SelectionError::InvalidShapes);
						}
						let resolved_artboard = resolve_opt_ref(artboard_id.as_ref(), &refs)?;
						let resolved_parent = resolve_opt_ref(parent_id.as_ref(), &refs)?;
						if resolved_parent.is_some() && resolved_artboard.is_some() {
							return Err(SelectionError::InvalidParent);
						}
						let parent = if let Some(pid) = &resolved_parent {
							let p = resolve_layer(network, pid)?;
							if !is_container(p, network) {
								return Err(SelectionError::InvalidParent);
							}
							if network.selected_nodes().layer_locked(p, network) {
								return Err(SelectionError::Locked(pid.clone()));
							}
							p
						} else {
							let mut artboards = LayerNodeIdentifier::ROOT_PARENT
								.children(metadata)
								.filter(|l| network.is_artboard(&l.to_node(), &[]));
							let p = if let Some(aid) = &resolved_artboard {
								artboards.find(|&l| layer_id(l) == *aid).ok_or(SelectionError::InvalidArtboard)?
							} else {
								match artboards.next() {
									Some(first) => {
										if artboards.next().is_some() {
											return Err(SelectionError::InvalidArtboard);
										}
										first
									}
									None => LayerNodeIdentifier::ROOT_PARENT,
								}
							};
							if p != LayerNodeIdentifier::ROOT_PARENT {
								if network.selected_nodes().layer_locked(p, network) {
									return Err(SelectionError::Locked(layer_id(p)));
								}
								if !network.is_layer_visible(p) {
									return Err(SelectionError::InvalidArtboard);
								}
							}
							p
						};
						if parent != LayerNodeIdentifier::ROOT_PARENT && geometry_pending {
							return Err(SelectionError::GeometryPending);
						}
						let mut deque = VecDeque::new();
						let mut new_nodes = Vec::with_capacity(shapes.len());
						for shape in shapes.iter().rev() {
							let node_id = shape.plan(parent, metadata.document_to_viewport, &mut deque)?;
							if let Some(cid) = &shape.client_id {
								if cid.trim().is_empty() || refs.insert(cid.clone(), node_id.0.to_string()).is_some() {
									return Err(SelectionError::InvalidReference(cid.clone()));
								}
							}
							new_nodes.push(node_id.0.to_string());
						}
						new_nodes.reverse();
						created_layer_ids.extend(new_nodes.iter().cloned());
						push_affected(new_nodes);
						Vec::from(deque)
					}
					DocumentOp::EditLayers { edits } => {
						let mut resolved_edits = Vec::with_capacity(edits.len());
						for e in edits {
							resolved_edits.push(DocumentLayerEdit {
								layer_id: resolve_ref(&e.layer_id, &refs)?,
								name: e.name.clone(),
								fill: e.fill.clone(),
								stroke: e.stroke.as_ref().map(|s| StrokeEdit {
									color: s.color.clone(),
									width: s.width,
								}),
								opacity: e.opacity,
								blend_mode: e.blend_mode.clone(),
								transform: e.transform.as_ref().map(|t| SelectionTransform {
									translate: t.translate,
									position: t.position,
									scale: t.scale,
									rotation_degrees: t.rotation_degrees,
									pivot: t.pivot,
								}),
								anchors: e.anchors.iter().map(|a| super::PathAnchor { id: a.id.clone(), position: a.position }).collect(),
								segments: e.segments.iter().map(|s| super::PathSegmentEdit { id: s.id.clone(), controls: s.controls.clone() }).collect(),
								insert_anchors: e.insert_anchors.clone(),
								remove_anchors: e.remove_anchors.clone(),
							});
						}
						let (msgs, affected) = plan_edit_layers_messages(&resolved_edits, network, geometry_pending)?;
						push_affected(affected);
						msgs
					}
					DocumentOp::GroupLayers { client_id, layer_ids, name } => {
						let resolved_ids: Vec<String> = layer_ids.iter().map(|id| resolve_ref(id, &refs)).collect::<Result<_, _>>()?;
						let (create_msgs, move_msgs, group_id, new_refs) = plan_group_layers_messages(&resolved_ids, name, client_id.as_deref(), network)?;
						for (k, v) in new_refs {
							if refs.insert(k.clone(), v).is_some() {
								return Err(SelectionError::InvalidReference(k));
							}
						}
						created_layer_ids.push(group_id.clone());
						push_affected(vec![group_id]);
						all_frontend.extend(self.handle_message(Message::Batched {
							messages: create_msgs.into_boxed_slice(),
						}));
						move_msgs
					}
					DocumentOp::DeleteLayers { layer_ids } => {
						let resolved_ids: Vec<String> = layer_ids.iter().map(|id| resolve_ref(id, &refs)).collect::<Result<_, _>>()?;
						let (msgs, affected) = plan_delete_layers_messages(&resolved_ids, document)?;
						push_affected(affected);
						msgs
					}
					DocumentOp::DuplicateLayers { items } => {
						let mut resolved_items = Vec::with_capacity(items.len());
						for item in items {
							resolved_items.push(DuplicateLayerItem {
								layer_id: resolve_ref(&item.layer_id, &refs)?,
								client_id: item.client_id.clone(),
								name: item.name.clone(),
								offset: item.offset,
							});
						}
						let (msgs, created, new_refs) = plan_duplicate_layers_messages(&resolved_items, network, geometry_pending)?;
						for (k, v) in new_refs {
							if refs.insert(k.clone(), v).is_some() {
								return Err(SelectionError::InvalidReference(k));
							}
						}
						created_layer_ids.extend(created.iter().cloned());
						push_affected(created);
						msgs
					}
					DocumentOp::MoveLayers {
						layer_ids,
						parent_id,
						insert_index,
						preserve_visual_transform,
					} => {
						let resolved_ids: Vec<String> = layer_ids.iter().map(|id| resolve_ref(id, &refs)).collect::<Result<_, _>>()?;
						let resolved_parent = resolve_opt_ref(parent_id.as_ref(), &refs)?;
						let (msgs, affected) = plan_move_layers_messages(&resolved_ids, resolved_parent.as_deref(), *insert_index, *preserve_visual_transform, document, geometry_pending)?;
						push_affected(affected);
						msgs
					}
					DocumentOp::BooleanLayers {
						client_id,
						layer_ids,
						operation,
						name,
					} => {
						let resolved_ids: Vec<String> = layer_ids.iter().map(|id| resolve_ref(id, &refs)).collect::<Result<_, _>>()?;
						let (create_msgs, move_msgs, bool_id, new_refs) = plan_boolean_layers_messages(&resolved_ids, *operation, name, client_id.as_deref(), network)?;
						for (k, v) in new_refs {
							if refs.insert(k.clone(), v).is_some() {
								return Err(SelectionError::InvalidReference(k));
							}
						}
						created_layer_ids.push(bool_id.clone());
						push_affected(vec![bool_id]);
						all_frontend.extend(self.handle_message(Message::Batched {
							messages: create_msgs.into_boxed_slice(),
						}));
						move_msgs
					}
					DocumentOp::EditLayerParameters { edits } => {
						let mut resolved = Vec::with_capacity(edits.len());
						for e in edits {
							resolved.push(LayerParameterEdit {
								layer_id: resolve_ref(&e.layer_id, &refs)?,
								node_id: e.node_id.clone(),
								node: e.node.clone(),
								parameters: e.parameters.clone(),
							});
						}
						let (msgs, affected) = plan_edit_layer_parameters(&resolved, network)?;
						push_affected(affected);
						msgs
					}
					DocumentOp::AddProceduralModifier { layer_id, modifier } => {
						let resolved_layer = resolve_ref(layer_id, &refs)?;
						let (msgs, _node_id) = plan_add_procedural_modifier(&resolved_layer, modifier, network)?;
						push_affected(vec![resolved_layer]);
						msgs
					}
					DocumentOp::ImportSvg {
						client_id,
						svg,
						name,
						artboard_id,
						parent_layer_id,
						target_bounds,
					} => {
						let resolved_artboard = resolve_opt_ref(artboard_id.as_ref(), &refs)?;
						let resolved_parent = resolve_opt_ref(parent_layer_id.as_ref(), &refs)?;
						let prepared = super::svg::prepare_svg_import(
							svg,
							name.as_deref(),
							resolved_artboard.as_deref(),
							resolved_parent.as_deref(),
							*target_bounds,
							client_id.as_deref(),
							network,
							geometry_pending,
						)?;
						let root_id = prepared.root_id;
						if let Some(cid) = client_id
							&& refs.insert(cid.clone(), root_id.0.to_string()).is_some()
						{
							return Err(SelectionError::InvalidReference(cid.clone()));
						}
						all_frontend.extend(self.handle_message(GraphOperationMessage::NewSvg {
							id: root_id,
							svg: svg.clone(),
							name: prepared.name,
							transform: prepared.transform,
							parent: prepared.parent,
							insert_index: 0,
							center: false,
						}));
						let (_, updated_doc) = self.selection_document()?;
						let ids = super::svg::collect_imported_layer_ids(LayerNodeIdentifier::new_unchecked(root_id), &updated_doc.network_interface);
						created_layer_ids.extend(ids.iter().cloned());
						push_affected(ids);
						Vec::new()
					}
				};

				if !messages.is_empty() {
					let step_frontend = self.handle_message(Message::Batched {
						messages: messages.into_boxed_slice(),
					});
					all_frontend.extend(step_frontend);
				}
				all_frontend.extend(self.repair_untyped_merge_inputs());
			}
			Ok(())
		})();

		if let Err(err) = step_result {
			let _ = self.handle_message(DocumentMessage::AbortTransaction);
			return Err(err);
		}

		// Restore surviving original selection so the batch stays non-intrusive even if AddNodes ran.
		if let Ok((_, doc)) = self.selection_document() {
			let surviving: Vec<NodeId> = original_selection
				.into_iter()
				.filter(|nid| doc.network_interface.document_network().nodes.contains_key(nid))
				.collect();
			all_frontend.extend(self.handle_message(NodeGraphMessage::SelectedNodesSet { nodes: surviving }));
		}

		let end_frontend = self.handle_message(DocumentMessage::EndTransaction);
		all_frontend.extend(end_frontend);

		let record = IdempotentRecord {
			created_layer_ids,
			affected_layer_ids,
			refs,
		};
		if let Some(req_id) = request_id {
			self.idempotency.insert(doc_id, req_id.to_owned(), record.clone());
		}
		Ok((all_frontend, self.write_outcome(record, false)?))
	}

	/// When a freshly created Merge layer has its primary wire disconnected before its first graph
	/// compile, `disconnect_input` falls back to `TaggedValue::None` instead of `TypeDefault(Graphic[])`.
	/// Restore the proper empty graphic default so the graph compiles cleanly.
	fn repair_untyped_merge_inputs(&mut self) -> Vec<FrontendMessage> {
		let Ok((_, doc)) = self.selection_document() else { return Vec::new() };
		let network = &doc.network_interface;
		let to_fix: Vec<NodeId> = doc
			.metadata()
			.all_layers()
			.map(|layer| layer.to_node())
			.filter(|node_id| {
				network.is_merge(node_id, &[])
					&& matches!(
						network.document_network().nodes.get(node_id).and_then(|n| n.inputs.first()),
						Some(NodeInput::Value { tagged_value, .. }) if matches!(**tagged_value, TaggedValue::None)
					)
			})
			.collect();
		if to_fix.is_empty() {
			return Vec::new();
		}
		let messages: Vec<Message> = to_fix
			.into_iter()
			.map(|node_id| {
				NodeGraphMessage::SetInput {
					input_connector: InputConnector::primary_input(node_id),
					input: NodeInput::value(TaggedValue::TypeDefault(graph_craft::list!(graphene_std::Graphic)), true),
				}
				.into()
			})
			.collect();
		self.handle_message(Message::Batched {
			messages: messages.into_boxed_slice(),
		})
	}
}

pub(super) fn plan_edit_layers_messages(
	edits: &[DocumentLayerEdit],
	network: &NodeNetworkInterface,
	geometry_pending: bool,
) -> Result<(Vec<Message>, Vec<String>), SelectionError> {
	let targets = document_targets(network, edits.iter().map(|e| &e.layer_id), Access::Edit)?;
	let mut messages = Vec::new();
	let mut affected = Vec::with_capacity(targets.len());
	for (layer, edit) in targets.into_iter().zip(edits) {
		if let Some(name) = &edit.name {
			messages.push(
				NodeGraphMessage::SetDisplayNameImpl {
					node_id: layer.to_node(),
					network_path: Vec::new(),
					alias: name.trim().to_owned(),
				}
				.into(),
			);
		}
		let fill = edit.fill.as_ref().map(validate_fill_spec).transpose()?;
		let blend_mode = edit.blend_mode.as_deref().map(parse_blend_mode).transpose()?;
		plan_style(layer, fill.as_ref(), edit.stroke.as_ref(), network, &mut messages)?;
		plan_blending(layer, edit.opacity, blend_mode, network, &mut messages)?;

		let has_path = !edit.anchors.is_empty() || !edit.segments.is_empty() || !edit.insert_anchors.is_empty() || !edit.remove_anchors.is_empty();
		if edit.name.is_none() && fill.is_none() && edit.stroke.is_none() && edit.opacity.is_none() && blend_mode.is_none() && edit.transform.is_none() && !has_path {
			return Err(SelectionError::EmptyLayerEdit(edit.layer_id.clone()));
		}

		if let Some(xform) = &edit.transform {
			if geometry_pending {
				return Err(SelectionError::GeometryPending);
			}
			let mut single = HashSet::new();
			single.insert(layer);
			xform.plan(&single, network, &mut messages)?;
		}

		if has_path {
			if geometry_pending {
				return Err(SelectionError::GeometryPending);
			}
			let unsupported = || SelectionError::UnsupportedPath(edit.layer_id.clone());
			let to_document = path_transform(layer, network, Access::Edit).ok_or_else(unsupported)?;
			let vector = network.compute_modified_vector(layer).ok_or_else(unsupported)?;
			let path_edit = LayerEdit {
				layer_id: edit.layer_id.clone(),
				fill: None,
				stroke: None,
				anchors: edit.anchors.iter().map(|a| super::PathAnchor { id: a.id.clone(), position: a.position }).collect(),
				segments: edit.segments.iter().map(|s| super::PathSegmentEdit { id: s.id.clone(), controls: s.controls.clone() }).collect(),
				insert_anchors: edit.insert_anchors.clone(),
				remove_anchors: edit.remove_anchors.clone(),
			};
			let modification_types = path_edit.path_edits(&vector, to_document)?;
			if !modification_types.is_empty() {
				messages.push(GraphOperationMessage::VectorEdits { layer, modification_types }.into());
			}
		}
		affected.push(layer_id(layer));
	}
	Ok((messages, affected))
}

fn plan_group_layers_messages(
	layer_ids: &[String],
	name: &str,
	client_id: Option<&str>,
	network: &NodeNetworkInterface,
) -> Result<(Vec<Message>, Vec<Message>, String, HashMap<String, String>), SelectionError> {
	let name = name.trim();
	if name.is_empty() {
		return Err(SelectionError::InvalidGroupName);
	}
	if let Some(cid) = client_id
		&& cid.trim().is_empty()
	{
		return Err(SelectionError::InvalidReference(cid.to_owned()));
	}
	let metadata = network.document_metadata();
	let targets = document_targets(network, layer_ids.iter(), Access::Edit)?;
	let parent = targets[0].parent(metadata).ok_or(SelectionError::InvalidGroupLayers)?;
	if targets.iter().any(|layer| layer.parent(metadata) != Some(parent) || network.is_artboard(&layer.to_node(), &[])) {
		return Err(SelectionError::InvalidGroupLayers);
	}
	let members: HashSet<_> = targets.iter().copied().collect();
	// Keep panel order (top to bottom) regardless of input order.
	let ordered_members: Vec<LayerNodeIdentifier> = parent.children(metadata).filter(|child| members.contains(child)).collect();
	let insert_index = parent.children(metadata).position(|child| members.contains(&child)).ok_or(SelectionError::InvalidGroupLayers)?;

	let id = NodeId::new();
	let group = LayerNodeIdentifier::new_unchecked(id);
	// Phase 1 creates and wires the group layer into `parent` (NewCustomLayer defers its MoveLayerToStack).
	let create_msgs: Vec<Message> = vec![
		DocumentMessage::NameInteraction { action: "Grouped Layers".into() }.into(),
		GraphOperationMessage::NewCustomLayer {
			id,
			nodes: Vec::new(),
			parent,
			insert_index,
		}
		.into(),
		NodeGraphMessage::SetDisplayNameImpl {
			node_id: id,
			network_path: Vec::new(),
			alias: name.to_owned(),
		}
		.into(),
	];
	// Phase 2 moves members into the now-wired group layer without touching selection.
	let mut move_msgs: Vec<Message> = Vec::with_capacity(ordered_members.len() + 3);
	for member in ordered_members.into_iter().rev() {
		move_msgs.push(
			NodeGraphMessage::MoveLayerToStack {
				layer: member,
				parent: group,
				insert_index: 0,
			}
			.into(),
		);
	}
	move_msgs.push(NodeGraphMessage::RunDocumentGraph.into());
	move_msgs.push(DocumentMessage::DocumentStructureChanged.into());
	move_msgs.push(NodeGraphMessage::SendGraph.into());

	let group_id = id.0.to_string();
	let mut refs = HashMap::new();
	if let Some(cid) = client_id {
		refs.insert(cid.to_owned(), group_id.clone());
	}
	Ok((create_msgs, move_msgs, group_id, refs))
}

fn plan_boolean_layers_messages(
	layer_ids: &[String],
	operation: BooleanOpKind,
	name: &str,
	client_id: Option<&str>,
	network: &NodeNetworkInterface,
) -> Result<(Vec<Message>, Vec<Message>, String, HashMap<String, String>), SelectionError> {
	let name = name.trim();
	if name.is_empty() || layer_ids.len() < 2 {
		return Err(SelectionError::InvalidBooleanLayers);
	}
	if let Some(cid) = client_id
		&& cid.trim().is_empty()
	{
		return Err(SelectionError::InvalidReference(cid.to_owned()));
	}
	let metadata = network.document_metadata();
	let targets = document_targets(network, layer_ids.iter(), Access::Edit)?;
	let parent = targets[0].parent(metadata).ok_or(SelectionError::InvalidBooleanLayers)?;
	if targets.iter().any(|layer| layer.parent(metadata) != Some(parent) || network.is_artboard(&layer.to_node(), &[])) {
		return Err(SelectionError::InvalidBooleanLayers);
	}
	let members: HashSet<_> = targets.iter().copied().collect();
	let ordered_members: Vec<LayerNodeIdentifier> = parent.children(metadata).filter(|child| members.contains(child)).collect();
	let insert_index = parent.children(metadata).position(|child| members.contains(&child)).ok_or(SelectionError::InvalidBooleanLayers)?;

	let id = NodeId::new();
	let bool_layer = LayerNodeIdentifier::new_unchecked(id);
	let create_msgs: Vec<Message> = vec![
		DocumentMessage::NameInteraction {
			action: "Boolean Operation".into(),
		}
		.into(),
		GraphOperationMessage::NewBooleanOperationLayer {
			id,
			operation: operation.into(),
			parent,
			insert_index,
		}
		.into(),
		NodeGraphMessage::SetDisplayNameImpl {
			node_id: id,
			network_path: Vec::new(),
			alias: name.to_owned(),
		}
		.into(),
	];
	let mut move_msgs: Vec<Message> = Vec::with_capacity(ordered_members.len() + 3);
	for member in ordered_members.into_iter().rev() {
		move_msgs.push(
			NodeGraphMessage::MoveLayerToStack {
				layer: member,
				parent: bool_layer,
				insert_index: 0,
			}
			.into(),
		);
	}
	move_msgs.push(NodeGraphMessage::RunDocumentGraph.into());
	move_msgs.push(DocumentMessage::DocumentStructureChanged.into());
	move_msgs.push(NodeGraphMessage::SendGraph.into());

	let bool_id = id.0.to_string();
	let mut refs = HashMap::new();
	if let Some(cid) = client_id {
		refs.insert(cid.to_owned(), bool_id.clone());
	}
	Ok((create_msgs, move_msgs, bool_id, refs))
}

fn plan_delete_layers_messages(layer_ids: &[String], document: &DocumentMessageHandler) -> Result<(Vec<Message>, Vec<String>), SelectionError> {
	let network = &document.network_interface;
	let targets = document_targets(network, layer_ids.iter(), Access::Edit)?;
	document.validate_symbol_deletion(&targets)?;
	let metadata = network.document_metadata();
	let target_set: HashSet<_> = targets.iter().copied().collect();
	// Only delete shallowest roots; deleting a parent deletes its children.
	let roots: Vec<LayerNodeIdentifier> = targets
		.iter()
		.copied()
		.filter(|layer| !layer.ancestors(metadata).skip(1).any(|ancestor| target_set.contains(&ancestor)))
		.collect();
	let node_ids: Vec<NodeId> = roots.iter().map(|layer| layer.to_node()).collect();
	let affected: Vec<String> = targets.into_iter().map(layer_id).collect();
	let messages = vec![
		DocumentMessage::NameInteraction { action: "Deleted Layers".into() }.into(),
		NodeGraphMessage::DeleteNodes {
			node_ids,
			delete_children: true,
		}
		.into(),
		NodeGraphMessage::RunDocumentGraph.into(),
		DocumentMessage::DocumentStructureChanged.into(),
		NodeGraphMessage::SendGraph.into(),
	];
	Ok((messages, affected))
}

fn plan_duplicate_layers_messages(
	items: &[DuplicateLayerItem],
	network: &NodeNetworkInterface,
	geometry_pending: bool,
) -> Result<(Vec<Message>, Vec<String>, HashMap<String, String>), SelectionError> {
	if items.is_empty() {
		return Err(SelectionError::InvalidTargets);
	}
	let metadata = network.document_metadata();
	let mut messages: Vec<Message> = vec![DocumentMessage::NameInteraction { action: "Duplicated Layers".into() }.into()];
	let mut created = Vec::with_capacity(items.len());
	let mut refs = HashMap::new();
	let mut seen_targets = HashSet::new();

	for item in items {
		let layer = resolve_layer(network, &item.layer_id)?;
		if !seen_targets.insert(layer) {
			return Err(SelectionError::InvalidTargets);
		}
		if network.is_artboard(&layer.to_node(), &[]) {
			return Err(SelectionError::InvalidGroupLayers);
		}
		let parent = layer.parent(metadata).ok_or_else(|| SelectionError::NotFound(item.layer_id.clone()))?;
		if parent != LayerNodeIdentifier::ROOT_PARENT && network.selected_nodes().layer_locked(parent, network) {
			return Err(SelectionError::Locked(layer_id(parent)));
		}
		if let Some(name) = &item.name
			&& name.trim().is_empty()
		{
			return Err(SelectionError::InvalidGroupName);
		}
		if let Some(cid) = &item.client_id
			&& cid.trim().is_empty()
		{
			return Err(SelectionError::InvalidReference(cid.clone()));
		}
		if let Some(offset) = item.offset {
			if !offset.is_finite() {
				return Err(SelectionError::InvalidTransform);
			}
			if offset != DVec2::ZERO && geometry_pending {
				return Err(SelectionError::GeometryPending);
			}
		}

		let insert_index = parent.children(metadata).position(|child| child == layer).unwrap_or(0);
		let new_layer = copy_layer_messages(layer, network, &mut messages)?;
		messages.push(
			NodeGraphMessage::MoveLayerToStack {
				layer: new_layer,
				parent,
				insert_index,
			}
			.into(),
		);
		if let Some(name) = &item.name {
			messages.push(
				NodeGraphMessage::SetDisplayNameImpl {
					node_id: new_layer.to_node(),
					network_path: Vec::new(),
					alias: name.trim().to_owned(),
				}
				.into(),
			);
		}
		if let Some(offset) = item.offset
			&& offset != DVec2::ZERO
		{
			let current = transform::editable_transform(layer, network).ok_or_else(|| SelectionError::UnsupportedTransform(item.layer_id.clone()))?;
			let parent_to_doc = metadata.parent_to_document(layer);
			let delta = DAffine2::from_translation(offset);
			let next = parent_to_doc.inverse() * delta * parent_to_doc * current;
			if !transform::invertible(next) {
				return Err(SelectionError::InvalidTransform);
			}
			messages.push(
				GraphOperationMessage::TransformSet {
					layer: new_layer,
					transform: next,
					transform_in: TransformIn::Local,
					skip_rerender: false,
				}
				.into(),
			);
		}

		let new_id = layer_id(new_layer);
		if let Some(cid) = &item.client_id
			&& refs.insert(cid.clone(), new_id.clone()).is_some()
		{
			return Err(SelectionError::InvalidReference(cid.clone()));
		}
		created.push(new_id);
	}

	messages.push(NodeGraphMessage::RunDocumentGraph.into());
	messages.push(DocumentMessage::DocumentStructureChanged.into());
	messages.push(NodeGraphMessage::SendGraph.into());
	Ok((messages, created, refs))
}

fn plan_move_layers_messages(
	layer_ids: &[String],
	parent_id: Option<&str>,
	insert_index: Option<usize>,
	preserve_visual_transform: bool,
	document: &DocumentMessageHandler,
	geometry_pending: bool,
) -> Result<(Vec<Message>, Vec<String>), SelectionError> {
	let network = &document.network_interface;
	let targets = document_targets(network, layer_ids.iter(), Access::Edit)?;
	let metadata = network.document_metadata();
	let parent = match parent_id {
		Some(pid) => resolve_layer(network, pid)?,
		None => LayerNodeIdentifier::ROOT_PARENT,
	};
	let insert_index = insert_index.unwrap_or(0);
	validate_move_destination(&targets, parent, insert_index, network)?;
	document.validate_symbol_move(&targets, parent)?;

	let needs_compensation = preserve_visual_transform && targets.iter().any(|l| l.parent(metadata) != Some(parent));
	if needs_compensation && geometry_pending {
		return Err(SelectionError::GeometryPending);
	}

	let new_parent_to_doc = if parent == LayerNodeIdentifier::ROOT_PARENT {
		DAffine2::IDENTITY
	} else if let Some(child) = parent.children(metadata).find(|&c| metadata.is_evaluated(c)) {
		metadata.parent_to_document(child)
	} else {
		metadata.document_to_viewport.inverse() * metadata.transform_to_viewport_with_first_transform_node_if_group(parent, network)
	};
	if needs_compensation && !transform::invertible(new_parent_to_doc) {
		return Err(SelectionError::InvalidTransform);
	}

	let mut compensated_transforms: Vec<(LayerNodeIdentifier, DAffine2)> = Vec::new();
	if preserve_visual_transform {
		for &layer in &targets {
			if layer.parent(metadata) != Some(parent) {
				let old_parent_to_doc = metadata.parent_to_document(layer);
				let current_local = transform::editable_transform(layer, network).ok_or_else(|| SelectionError::UnsupportedTransform(layer_id(layer)))?;
				let new_local = new_parent_to_doc.inverse() * old_parent_to_doc * current_local;
				if !transform::invertible(new_local) {
					return Err(SelectionError::InvalidTransform);
				}
				compensated_transforms.push((layer, new_local));
			}
		}
	}

	let mut messages: Vec<Message> = vec![DocumentMessage::NameInteraction { action: "Moved Layers".into() }.into()];
	// Move layers in reverse order into `insert_index` or as a block via MoveLayersToStack.
	// Note: MoveLayersToStack requires layers after the first to be unconnected, so move one by one in reverse
	// while adjusting the target index when moving within the same parent.
	if targets.len() == 1 {
		messages.push(
			NodeGraphMessage::MoveLayerToStack {
				layer: targets[0],
				parent,
				insert_index,
			}
			.into(),
		);
	} else {
		// Compute how many targets are currently above `insert_index` in the same parent.
		let target_set: HashSet<_> = targets.iter().copied().collect();
		let vacated_above = parent.children(metadata).take(insert_index).filter(|c| target_set.contains(c)).count();
		let adjusted_index = insert_index - vacated_above;
		for (offset, &layer) in targets.iter().enumerate() {
			// Each subsequent layer is placed directly below the previous one in the target parent.
			messages.push(
				NodeGraphMessage::MoveLayerToStack {
					layer,
					parent,
					insert_index: adjusted_index + offset,
				}
				.into(),
			);
		}
	}

	for (layer, transform) in compensated_transforms {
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

	messages.push(NodeGraphMessage::RunDocumentGraph.into());
	messages.push(DocumentMessage::DocumentStructureChanged.into());
	messages.push(NodeGraphMessage::SendGraph.into());

	let affected = targets.into_iter().map(layer_id).collect();
	Ok((messages, affected))
}
