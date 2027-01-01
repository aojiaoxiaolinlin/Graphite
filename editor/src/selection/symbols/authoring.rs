//! Plan against the locked layer tree. Neither the scene placement nor its
//! secondary wire may be published until every reference has been checked.
use super::*;
use crate::messages::animation::contract::authoring::SymbolEdit;
use crate::messages::portfolio::document::utility_types::network_interface::NodeTemplate;
use crate::selection::{Access, selected_targets};
use document_format::animation::{Rig, Slot, TimelineError};
use std::collections::HashSet;

type Error = crate::selection::timeline::Error;
type Layer = LayerNodeIdentifier;

struct Source {
	group: Layer,
	members: Vec<Layer>,
}

pub(in crate::selection) struct Placement {
	source: Option<Source>,
	content: NodeId,
	parent: Layer,
	index: usize,
	layer: Layer,
	name: String,
	transform: LocalTransform,
	translation: DVec2,
	opacity: f64,
}

fn selected_stack(network: &NodeNetworkInterface, animation: &Animation, ids: &[u64]) -> Result<(Vec<Layer>, Layer, usize), SelectionError> {
	let names: Vec<_> = ids.iter().map(u64::to_string).collect();
	let targets = selected_targets(network, names.iter(), Access::Edit)?;
	let metadata = network.document_metadata();
	let parent = targets[0].parent(metadata).ok_or(SelectionError::InvalidGroupLayers)?;
	let bound = sources(animation);
	if owner(&bound, network, parent).is_some() {
		return Err(SelectionError::InvalidSymbol("Cannot move artwork out of a shared definition".into()));
	}
	let instances: HashSet<_> = animation.instances.values().filter_map(|i| i.layer_id).collect();
	for &layer in &targets {
		if layer.parent(metadata) != Some(parent) || network.is_artboard(&layer.to_node(), &[]) {
			return Err(SelectionError::InvalidGroupLayers);
		}
		if std::iter::once(layer)
			.chain(layer.descendants(metadata))
			.any(|l| bound.contains_key(&l) || instances.contains(&l.to_node().0))
		{
			return Err(SelectionError::InvalidSymbol("Select unbound artwork".into()));
		}
	}
	let selected: HashSet<_> = targets.into_iter().collect();
	let index = parent.children(metadata).position(|l| selected.contains(&l)).ok_or(SelectionError::InvalidGroupLayers)?;
	let members = parent.children(metadata).filter(|l| selected.contains(l)).collect();
	Ok((members, parent, index))
}

// Give editable paths an immediately usable exposure track. Keep the original
// IDs (including paths under groups) so later drawing edits reach every copy.
fn drawing_slots(network: &NodeNetworkInterface, members: &[Layer]) -> Vec<Slot> {
	let mut names = HashSet::new();
	let mut slots: Vec<_> = members
		.iter()
		.flat_map(|&layer| std::iter::once(layer).chain(layer.descendants(network.document_metadata())))
		.filter(|&layer| network.layer_path_node(layer).is_some() && network.is_layer_visible(layer))
		.map(|layer| {
			let node = layer.to_node();
			let name = network.display_name(&node, &[]);
			let name = if name.trim().is_empty() { format!("#{}", node.0) } else { name };
			let mut id = name.clone();
			let mut n = 2;
			while !names.insert(id.clone()) {
				id = format!("{name} {n}");
				n += 1;
			}
			Slot {
				id,
				joint: None,
				default_attachment: Some(name.clone()),
				attachments: [(name, Some(node.0))].into(),
				deformations: Default::default(),
			}
		})
		.collect();
	// Layer rows are top first. The player paints attachments back to front.
	slots.reverse();
	slots
}

pub(in crate::selection) fn prepare(operation: &SymbolEdit, animation: &mut Animation, network: &NodeNetworkInterface) -> Result<Placement, Error> {
	let mut source = None;
	let mut duplicate = None;
	let (key, transform, parent, index) = match operation {
		SymbolEdit::ConvertToSymbol { layer_ids, name, origin } => {
			crate::selection::timeline::name_ok(name)?;
			let (members, parent, index) = selected_stack(network, animation, layer_ids)?;
			let group = Layer::new_unchecked(NodeId::new());
			let key = DefinitionId(generate_uuid());
			let rig = Rig {
				slots: drawing_slots(network, &members),
				..Default::default()
			};
			animation.definitions.insert(
				key,
				Definition {
					name: name.clone(),
					origin: *origin,
					layer_id: Some(group.to_node().0),
					rig,
				},
			);
			source = Some(Source { group, members });
			(key, LocalTransform::default(), parent, index)
		}
		SymbolEdit::PlaceInstance {
			definition_id,
			parent_layer_id,
			transform,
		} => {
			let parent = parent_layer_id.map(|id| unlocked_layer(network, &id.to_string())).transpose()?.unwrap_or(Layer::ROOT_PARENT);
			if !is_container(parent, network) {
				return Err(SelectionError::InvalidParent.into());
			}
			(*definition_id, *transform, parent, 0)
		}
		SymbolEdit::DuplicateInstance { instance_id, transform } => {
			let instance = animation.instances.get(instance_id).ok_or_else(|| TimelineError::reference("instance", instance_id.0))?;
			let layer = instance.layer_id.ok_or_else(|| TimelineError::reference("instance layer", instance_id.0))?;
			let layer = unlocked_layer(network, &layer.to_string())?;
			let metadata = network.document_metadata();
			let parent = layer.parent(metadata).ok_or(SelectionError::InvalidParent)?;
			let index = parent.children(metadata).position(|l| l == layer).ok_or(SelectionError::InvalidParent)?;
			duplicate = Some(instance.clone());
			(instance.definition_id, *transform, parent, index)
		}
	};
	let definition = animation.definitions.get(&key).ok_or_else(|| TimelineError::reference("definition", key.0))?;
	let content = if source.is_some() {
		NodeId::new()
	} else {
		let group = definition.layer_id.ok_or_else(|| TimelineError::reference("definition layer", key.0))?;
		network
			.input_from_connector(&InputConnector::layer_secondary_input(NodeId(group)), &[])
			.and_then(NodeInput::as_node)
			.ok_or_else(|| SelectionError::InvalidSymbol("Missing definition content".into()))?
	};
	let node = NodeId::new();
	let parent_definition_id = owner(&sources(animation), network, parent);
	let clip_id = animation.clips.iter().find_map(|(&id, clip)| (clip.definition_id == key).then_some(id));
	let mut instance = duplicate.unwrap_or(Instance {
		definition_id: key,
		clip_id,
		transform,
		layer_id: None,
		parent_definition_id,
		opacity: None,
		overrides: Default::default(),
	});
	instance.layer_id = Some(node.0);
	instance.transform = transform;
	let plan = Placement {
		source,
		content,
		parent,
		index,
		layer: Layer::new_unchecked(node),
		name: definition.name.clone(),
		transform,
		translation: local_matrix(transform, definition.origin)?.translation,
		opacity: instance.opacity.unwrap_or(1.),
	};
	animation.instances.insert(InstanceId(generate_uuid()), instance);
	animation.validate()?;
	Ok(plan)
}

// The dispatcher only has a shared document. Emit the very same graph operations
// as the direct API, with preallocated IDs for the new cross-layer wire.
pub(in crate::selection) enum Graph<'a> {
	Direct(&'a mut NodeNetworkInterface),
	Queued(&'a mut VecDeque<Message>),
}

impl Graph<'_> {
	fn insert(&mut self, node_id: NodeId, template: NodeTemplate) {
		match self {
			Self::Direct(network) => {
				network.insert_node(node_id, template, &[]);
			}
			Self::Queued(queue) => queue.add(NodeGraphMessage::InsertNode {
				node_id,
				node_template: Box::new(template),
			}),
		}
	}

	fn stack(&mut self, layer: Layer, parent: Layer, insert_index: usize) {
		match self {
			Self::Direct(network) => network.move_layer_to_stack(layer, parent, insert_index, &[]),
			Self::Queued(queue) => queue.add(NodeGraphMessage::MoveLayerToStack { layer, parent, insert_index }),
		}
	}

	fn append(&mut self, parent: Layer, node_id: NodeId, template: NodeTemplate) {
		self.insert(node_id, template);
		match self {
			Self::Direct(network) => network.move_node_to_chain_start(&node_id, parent, &[], false),
			Self::Queued(queue) => queue.add(NodeGraphMessage::MoveNodeToChainStart { node_id, parent }),
		}
	}
}

impl Placement {
	pub(in crate::selection) fn apply(self, mut graph: Graph) {
		let mut merge = resolve_network_node_type("Merge").expect("Merge layer").default_node_template();
		merge.display_name = self.name;
		let template = |proto| resolve_proto_node_type(proto).expect("registered symbol node").default_node_template();
		if let Some(source) = self.source {
			let mut hidden = merge.clone();
			hidden.visible = false;
			graph.insert(source.group.to_node(), hidden);
			graph.stack(source.group, self.parent, self.index);
			for layer in source.members.into_iter().rev() {
				graph.stack(layer, source.group, 0);
			}
			graph.append(source.group, self.content, template(group::IDENTIFIER));
		}
		graph.insert(self.layer.to_node(), merge);
		let link = NodeId::new();
		graph.append(self.layer, link, template(extend::IDENTIFIER));
		let input_connector = InputConnector::node(link, extend::NewInput);
		let input = NodeInput::node(self.content, 0);
		match &mut graph {
			Graph::Direct(network) => {
				network.set_input(&input_connector, input, &[]);
			}
			Graph::Queued(queue) => queue.add(NodeGraphMessage::SetInput { input_connector, input }),
		}
		let mut transform = template(transform_node::IDENTIFIER);
		*transform.input_mut(transform_node::TranslationInput).unwrap() = NodeInput::value(TaggedValue::DVec2(self.translation), false);
		*transform.input_mut(transform_node::RotationInput).unwrap() = NodeInput::value(TaggedValue::Number(self.transform.rotation.to_degrees()), false);
		*transform.input_mut(transform_node::ScaleInput).unwrap() = NodeInput::value(TaggedValue::DVec2(self.transform.scale.into()), false);
		graph.append(self.layer, NodeId::new(), transform);
		let mut alpha = template(opacity::IDENTIFIER);
		*alpha.input_mut(opacity::HasOpacityInput).unwrap() = NodeInput::value(TaggedValue::Bool(true), false);
		*alpha.input_mut(opacity::OpacityInput).unwrap() = NodeInput::value(TaggedValue::Number(self.opacity * 100.), false);
		graph.append(self.layer, NodeId::new(), alpha);
		graph.stack(self.layer, self.parent, self.index);
	}

	pub(in crate::selection) fn queue(self, next: Animation, responses: &mut VecDeque<Message>) {
		let node = self.layer.to_node();
		responses.add(DocumentMessage::StartTransaction);
		self.apply(Graph::Queued(responses));
		responses.add(DocumentMessage::SetAnimationPreview { animation: Box::new(next) });
		responses.add(DocumentMessage::NameInteraction { action: "Edit Symbol".into() });
		responses.add(DocumentMessage::EndTransaction);
		responses.add(DocumentMessage::DocumentStructureChanged);
		responses.add(NodeGraphMessage::SelectedNodesSet { nodes: vec![node] });
		responses.add(NodeGraphMessage::RunDocumentGraph);
		responses.add(NodeGraphMessage::SendGraph);
		responses.add(AnimationMessage::RefreshView);
	}
}
