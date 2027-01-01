//! A definition keeps its editable layer stack. Each placement reads the same grouped graphic
//! through a secondary wire, so the layer panel has one owner for the original child layers.

mod bindings;
pub(super) mod authoring;

use bindings::{owner, sources};

use super::document::is_container;
use super::idempotency::IdempotentRecord;
use super::ops::plan_edit_layers_messages;
use super::{DocumentLayerEdit, IdempotencyCache, SelectionError, WriteOutcome, editable_node, layer_id, resolve_layer, transform};
use crate::application::{Editor, generate_uuid};
use crate::messages::portfolio::document::graph_operation::{transform_utils, utility_types::ModifyInputsContext};
use crate::messages::portfolio::document::node_graph::document_node_definitions::{DefinitionIdentifier, resolve_network_node_type, resolve_proto_node_type};
use crate::messages::portfolio::document::utility_types::document_metadata::LayerNodeIdentifier;
use crate::messages::portfolio::document::utility_types::network_interface::{InputConnector, NodeNetworkInterface};
use crate::messages::prelude::*;
use document_format::animation::{Animation, Definition, DefinitionId, Instance, InstanceId, LocalTransform};
use glam::{DAffine2, DVec2};
use graph_craft::document::value::TaggedValue;
use graph_craft::document::{NodeId, NodeInput};
use graphene_std::blending_nodes::opacity;
use graphene_std::graphic::{extend, group};
use graphene_std::transform_nodes::transform as transform_node;
use serde::{Deserialize, Serialize};

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EditSymbol {
	pub document_id: String,
	pub revision: String,
	pub request_id: Option<String>,
	pub operation: SymbolOperation,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "op", rename_all = "camelCase", rename_all_fields = "camelCase", deny_unknown_fields)]
pub enum SymbolOperation {
	/// Convert the source group to a hidden, editable definition. Its existing layers keep their IDs.
	CreateDefinition {
		layer_id: String,
		#[serde(default)]
		origin: [f64; 2],
	},
	/// Place in the scene, or within another definition by targeting its source group.
	PlaceInstance {
		definition_id: String,
		parent_id: Option<String>,
		name: Option<String>,
		#[serde(default)]
		transform: LocalTransform,
		opacity: Option<f64>,
	},
	EditDefinition {
		definition_id: String,
		edits: Vec<DocumentLayerEdit>,
	},
	/// Absolute local transform, in design units and clockwise radians. Omitted properties are preserved.
	EditInstance {
		instance_id: String,
		transform: Option<LocalTransform>,
		opacity: Option<f64>,
	},
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SymbolSnapshot {
	pub document_id: String,
	pub revision: String,
	pub definitions: Vec<SymbolDefinition>,
	pub instances: Vec<SymbolInstance>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SymbolDefinition {
	pub id: String,
	pub layer_id: Option<String>,
	pub name: String,
	pub origin: [f64; 2],
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SymbolInstance {
	pub id: String,
	pub layer_id: Option<String>,
	pub definition_id: String,
	pub parent_definition_id: Option<String>,
	pub clip_id: Option<String>,
	pub transform: LocalTransform,
	pub opacity: Option<f64>,
}

impl Editor {
	pub fn read_symbols(&self) -> Result<SymbolSnapshot, SelectionError> {
		let (id, document) = self.selection_document()?;
		let animation = &document.animation;
		Ok(SymbolSnapshot {
			document_id: id.0.to_string(),
			revision: document.current_hash().to_string(),
			definitions: animation
				.definitions
				.iter()
				.map(|(id, definition)| SymbolDefinition {
					id: id.0.to_string(),
					layer_id: definition.layer_id.map(|id| id.to_string()),
					name: definition.name.clone(),
					origin: definition.origin,
				})
				.collect(),
			instances: animation
				.instances
				.iter()
				.map(|(id, instance)| SymbolInstance {
					id: id.0.to_string(),
					layer_id: instance.layer_id.map(|id| id.to_string()),
					definition_id: instance.definition_id.0.to_string(),
					parent_definition_id: instance.parent_definition_id.map(|id| id.0.to_string()),
					clip_id: instance.clip_id.map(|id| id.0.to_string()),
					transform: instance.transform,
					opacity: instance.opacity,
				})
				.collect(),
		})
	}

	/// One undo step for the graph and its metadata. Creation returns public IDs in
	/// WriteOutcome.refs (definitionId or instanceId), separate from createdLayerIds.
	pub fn edit_symbol(&mut self, request: &EditSymbol) -> Result<(Vec<FrontendMessage>, WriteOutcome), SelectionError> {
		let request_id = IdempotencyCache::validate_request_id(request.request_id.as_deref())?;
		if let Some(key) = request_id
			&& let Some(record) = self.check_idempotent(&request.document_id, key)?
		{
			return Ok((Vec::new(), self.write_outcome(record, true)?));
		}
		let (id, _) = self.editable_document(&request.document_id, &request.revision)?;
		let geometry_pending = self.dispatcher.message_handlers.portfolio_message_handler.executor.geometry_pending(id);
		let mut frontend = self.handle_message(DocumentMessage::StartTransaction);
		let document = self.dispatcher.message_handlers.portfolio_message_handler.document_mut(id).ok_or(SelectionError::NoDocument)?;
		let mut messages = Vec::new();
		let record = match request.operation.apply(&mut document.animation, &mut document.network_interface, geometry_pending, &mut messages) {
			Ok(record) => record,
			Err(error) => {
				self.handle_message(DocumentMessage::AbortTransaction);
				return Err(error);
			}
		};
		messages.push(DocumentMessage::NameInteraction { action: "Edited Symbol".into() }.into());
		messages.push(DocumentMessage::EndTransaction.into());
		messages.push(DocumentMessage::DocumentStructureChanged.into());
		messages.push(AnimationMessage::RefreshView.into());
		messages.push(OverlaysMessage::Draw.into());
		messages.push(NodeGraphMessage::RunDocumentGraph.into());
		messages.push(NodeGraphMessage::SendGraph.into());
		frontend.extend(self.handle_message(Message::Batched {
			messages: messages.into_boxed_slice(),
		}));
		if let Some(key) = request_id {
			self.idempotency.insert(id, key.to_owned(), record.clone());
		}
		Ok((frontend, self.write_outcome(record, false)?))
	}
}

fn unlocked_layer(network: &NodeNetworkInterface, id: &str) -> Result<LayerNodeIdentifier, SelectionError> {
	let layer = resolve_layer(network, id)?;
	if network.selected_nodes().layer_locked(layer, network) {
		return Err(SelectionError::Locked(id.to_owned()));
	}
	Ok(layer)
}

fn definition<'a>(animation: &'a Animation, id: &str) -> Result<(DefinitionId, &'a Definition), SelectionError> {
	let missing = || SelectionError::InvalidSymbol(format!("Unknown symbol definition {id}"));
	let key = DefinitionId(id.parse().map_err(|_| missing())?);
	Ok((key, animation.definitions.get(&key).ok_or_else(missing)?))
}

impl DocumentMessageHandler {
	/// Keep the local opacity node and its serialized override in one transaction.
	/// Restoring a root leaves timing overrides on its descendants intact.
	pub(crate) fn set_symbol_opacity(&mut self, instance: InstanceId, opacity: Option<f64>) -> Result<(), SelectionError> {
		SymbolOperation::EditInstance {
			instance_id: instance.0.to_string(),
			transform: None,
			opacity: Some(opacity.unwrap_or(1.)),
		}
		.apply(&mut self.animation, &mut self.network_interface, false, &mut Vec::new())?;
		if opacity.is_none()
			&& let Some(instance) = self.animation.instances.get_mut(&instance)
		{
			instance.opacity = None;
			instance.overrides.parameters.clear();
		}
		Ok(())
	}
}

impl SymbolOperation {
	/// Also usable inside a shared authoring transaction with a staged animation snapshot.
	pub(super) fn apply(&self, animation: &mut Animation, network: &mut NodeNetworkInterface, geometry_pending: bool, messages: &mut Vec<Message>) -> Result<IdempotentRecord, SelectionError> {
		let sources = sources(animation);
		let mut record = IdempotentRecord::default();
		match self {
			Self::CreateDefinition { layer_id: source, origin } => {
				let layer = unlocked_layer(network, source)?;
				if !network.is_merge(&layer.to_node(), &[])
					|| !layer.has_children(network.document_metadata())
					|| owner(&sources, network, layer).is_some()
					|| layer.descendants(network.document_metadata()).any(|child| sources.contains_key(&child))
				{
					return Err(SelectionError::InvalidSymbol("Expected an unbound layer group".into()));
				}
				if !DVec2::from(*origin).is_finite() {
					return Err(SelectionError::InvalidTransform);
				}
				let id = DefinitionId(generate_uuid());
				let name = network.display_name(&layer.to_node(), &[]);
				animation.definitions.insert(
					id,
					Definition {
						name,
						origin: *origin,
						layer_id: Some(layer.to_node().0),
						rig: Default::default(),
					},
				);
				// Keep a stable output even when the topmost child is reordered or replaced.
				append_node(network, layer, group::IDENTIFIER);
				network.set_visibility(&layer.to_node(), &[], false);
				record.affected_layer_ids.push(source.clone());
				record.refs.insert("definitionId".into(), id.0.to_string());
			}
			Self::PlaceInstance {
				definition_id,
				parent_id,
				name,
				transform,
				opacity,
			} => {
				let (key, definition) = definition(animation, definition_id)?;
				let source = definition
					.layer_id
					.ok_or_else(|| SelectionError::InvalidSymbol(format!("Definition {} has no source group", definition.name)))?;
				let content = network
					.input_from_connector(&InputConnector::layer_secondary_input(NodeId(source)), &[])
					.and_then(NodeInput::as_node)
					.ok_or_else(|| SelectionError::InvalidSymbol("Missing definition content".into()))?;
				let parent = match parent_id {
					Some(id) => unlocked_layer(network, id)?,
					None => LayerNodeIdentifier::ROOT_PARENT,
				};
				if !is_container(parent, network) {
					return Err(SelectionError::InvalidParent);
				}
				let display_name = name.as_deref().unwrap_or(&definition.name).trim().to_string();
				if opacity.is_some_and(|value| !(0.0..=1.0).contains(&value)) {
					return Err(SelectionError::InvalidOpacity);
				}
				let matrix = local_matrix(*transform, definition.origin)?;
				let id = InstanceId(generate_uuid());
				let node = NodeId::new();
				let instance = Instance {
					definition_id: key,
					clip_id: None,
					transform: *transform,
					layer_id: Some(node.0),
					parent_definition_id: owner(&sources, network, parent),
					opacity: *opacity,
					overrides: Default::default(),
				};
				let mut next = animation.clone();
				next.instances.insert(id, instance);
				next.validate().map_err(|error| SelectionError::InvalidSymbol(error.to_string()))?;
				let mut merge = resolve_network_node_type("Merge").expect("Merge layer").default_node_template();
				merge.display_name = display_name;
				network.insert_node(node, merge, &[]);
				let layer = LayerNodeIdentifier::new(node, network);
				// The layer tree follows primary wires. Extend reads artwork on its second wire,
				// leaving source children under one editable group and the instance's layer path local.
				let link = append_node(network, layer, extend::IDENTIFIER);
				network.set_input(&InputConnector::node(link, extend::NewInput), NodeInput::node(content, 0), &[]);
				let transform_id = append_node(network, layer, transform_node::IDENTIFIER);
				let opacity_id = append_node(network, layer, opacity::IDENTIFIER);
				transform_utils::update_transform(network, &transform_id, matrix);
				set_opacity(network, opacity_id, opacity.unwrap_or(1.));
				network.move_layer_to_stack(layer, parent, 0, &[]);
				*animation = next;
				record.created_layer_ids.push(layer_id(layer));
				record.affected_layer_ids.push(layer_id(layer));
				record.refs.insert("instanceId".into(), id.0.to_string());
			}
			Self::EditDefinition { definition_id, edits } => {
				let (key, source) = definition(animation, definition_id)?;
				for edit in edits {
					let layer = resolve_layer(network, &edit.layer_id)?;
					if owner(&sources, network, layer) != Some(key) || source.layer_id == Some(layer.to_node().0) {
						return Err(SelectionError::InvalidSymbol(format!("Layer {} is outside definition {definition_id}", edit.layer_id)));
					}
				}
				let (edits, affected) = plan_edit_layers_messages(edits, network, geometry_pending)?;
				messages.extend(edits);
				record.affected_layer_ids = affected;
			}
			Self::EditInstance { instance_id, transform, opacity } => {
				let missing = || SelectionError::InvalidSymbol(format!("Unknown or unbound symbol instance {instance_id}"));
				let id = InstanceId(instance_id.parse().map_err(|_| missing())?);
				let instance = animation.instances.get_mut(&id).ok_or_else(missing)?;
				let layer = unlocked_layer(network, &instance.layer_id.ok_or_else(missing)?.to_string())?;
				if transform.is_none() && opacity.is_none() {
					return Err(SelectionError::EmptyEdit);
				}
				if opacity.is_some_and(|value| !(0.0..=1.0).contains(&value)) {
					return Err(SelectionError::InvalidOpacity);
				}
				// Validate both controls before touching either. Leave wired inputs to the node graph.
				let opacity_id = opacity.map(|_| local_node(network, layer, opacity::IDENTIFIER)).transpose()?;
				if let Some(transform) = transform {
					let transform_id = local_node(network, layer, transform_node::IDENTIFIER)?;
					let matrix = local_matrix(*transform, animation.definitions[&instance.definition_id].origin)?;
					transform_utils::update_transform(network, &transform_id, matrix);
					instance.transform = *transform;
				}
				if let (Some(value), Some(opacity_id)) = (opacity, opacity_id) {
					set_opacity(network, opacity_id, *value);
					instance.opacity = Some(*value);
				}
				// Explicit 100% opacity and equivalent rotations can change metadata alone.
				network.transaction_modified();
				record.affected_layer_ids.push(layer_id(layer));
			}
		}
		Ok(record)
	}
}

fn append_node(network: &mut NodeNetworkInterface, layer: LayerNodeIdentifier, proto: graph_craft::ProtoNodeIdentifier) -> NodeId {
	let id = NodeId::new();
	let template = resolve_proto_node_type(proto).expect("registered symbol node").default_node_template();
	network.insert_node(id, template, &[]);
	network.move_node_to_chain_start(&id, layer, &[], false);
	id
}

fn local_node(network: &NodeNetworkInterface, layer: LayerNodeIdentifier, proto: graph_craft::ProtoNodeIdentifier) -> Result<NodeId, SelectionError> {
	ModifyInputsContext::locate_node_in_layer_chain(&DefinitionIdentifier::ProtoNode(proto), layer, network)
		.filter(|&id| editable_node(id, layer, network))
		.filter(|id| network.document_node(id, &[]).is_some_and(|node| node.inputs.iter().skip(1).all(|input| input.as_value().is_some())))
		.ok_or_else(|| SelectionError::InvalidSymbol(format!("No editable local control on instance layer {}", layer_id(layer))))
}

pub(super) fn placement_matrix(transform: LocalTransform, origin: [f64; 2]) -> DAffine2 {
	let origin = DVec2::from(origin);
	DAffine2::from_scale_angle_translation(transform.scale.into(), transform.rotation, DVec2::from(transform.translation) + origin) * DAffine2::from_translation(-origin)
}

fn local_matrix(transform: LocalTransform, origin: [f64; 2]) -> Result<DAffine2, SelectionError> {
	let matrix = placement_matrix(transform, origin);
	transform::invertible(matrix).then_some(matrix).ok_or(SelectionError::InvalidTransform)
}

fn set_opacity(network: &mut NodeNetworkInterface, id: NodeId, value: f64) {
	network.set_input(&InputConnector::node(id, opacity::HasOpacityInput), NodeInput::value(TaggedValue::Bool(true), false), &[]);
	network.set_input(&InputConnector::node(id, opacity::OpacityInput), NodeInput::value(TaggedValue::Number(value * 100.), false), &[]);
}
