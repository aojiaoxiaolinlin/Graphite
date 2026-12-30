//! Procedural node inspection, public parameter read/write, and procedural modifier attachment.

use super::document::WriteOutcome;
use super::idempotency::{IdempotencyCache, IdempotentRecord};
use super::{Access, SelectionError, document_targets, editable_node, layer_id, parse_blend_mode, parse_boolean_operation, parse_color, resolve_layer};
use crate::application::Editor;
use crate::messages::portfolio::document::node_graph::document_node_definitions::{DefinitionIdentifier, resolve_proto_node_type};
use crate::messages::portfolio::document::utility_types::document_metadata::LayerNodeIdentifier;
use crate::messages::portfolio::document::utility_types::network_interface::{FlowType, InputConnector, NodeNetworkInterface};
use crate::messages::prelude::*;
use glam::DVec2;
use graph_craft::document::value::TaggedValue;
use graph_craft::document::{NodeId, NodeInput};
use graphene_std::Color;
use graphene_std::color::SRGBA8;
use graphene_std::NodeParameter;
use graphene_std::repeat::{repeat_array, repeat_radial};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProceduralNodeSummary {
	pub node_id: String,
	pub name: String,
	pub reference: String,
	pub editable: bool,
	pub parameter_count: usize,
	pub editable_parameter_count: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ParameterType {
	Number,
	Integer,
	Bool,
	Vec2,
	Color,
	String,
	Enum,
	Connected,
	Unsupported,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ParameterValue {
	Bool(bool),
	Integer(i64),
	Number(f64),
	Vec2([f64; 2]),
	String(String),
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NodeParameterInfo {
	pub index: usize,
	pub name: String,
	pub value_type: ParameterType,
	pub value: Option<ParameterValue>,
	pub editable: bool,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NodeParameters {
	pub node_id: String,
	pub name: String,
	pub reference: String,
	pub editable: bool,
	pub parameters: Vec<NodeParameterInfo>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LayerParameters {
	pub layer_id: String,
	pub name: String,
	pub nodes: Vec<NodeParameters>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReadLayerParameters {
	pub document_id: String,
	pub revision: String,
	pub layer_ids: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EditLayerParameters {
	pub document_id: String,
	pub revision: String,
	#[serde(default)]
	pub request_id: Option<String>,
	pub edits: Vec<LayerParameterEdit>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LayerParameterEdit {
	pub layer_id: String,
	/// Optional target node ID (decimal string).
	#[serde(default)]
	pub node_id: Option<String>,
	/// Optional target node name or canonical reference (case-insensitive, e.g. "Rectangle", "Repeat Array").
	#[serde(default)]
	pub node: Option<String>,
	pub parameters: Vec<ParameterUpdate>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ParameterUpdate {
	pub name: String,
	pub value: ParameterValue,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AddProceduralModifier {
	pub document_id: String,
	pub revision: String,
	#[serde(default)]
	pub request_id: Option<String>,
	pub layer_id: String,
	pub modifier: ProceduralModifier,
}

fn default_repeat_count() -> i64 {
	5
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", rename_all_fields = "camelCase", deny_unknown_fields)]
pub enum ProceduralModifier {
	/// Mount a native `Repeat Array` node (`graphene_std::repeat::repeat_array`).
	/// Specify either `direction` (total offset from first copy to last) or `spacing` (per-step offset, converted to `direction = spacing * (count - 1)`).
	RepeatArray {
		#[serde(default)]
		direction: Option<[f64; 2]>,
		#[serde(default)]
		spacing: Option<[f64; 2]>,
		#[serde(default)]
		angle: Option<f64>,
		#[serde(default = "default_repeat_count")]
		count: i64,
	},
	/// Mount a native `Repeat Radial` node (`graphene_std::repeat::repeat_radial`).
	RepeatRadial {
		#[serde(default)]
		start_angle: Option<f64>,
		#[serde(default)]
		radius: Option<f64>,
		#[serde(default = "default_repeat_count")]
		count: i64,
	},
}

fn reference_string(reference: Option<&DefinitionIdentifier>) -> String {
	match reference {
		Some(DefinitionIdentifier::ProtoNode(id)) => id.as_str().to_string(),
		Some(DefinitionIdentifier::Network(name)) => name.clone(),
		None => String::new(),
	}
}

/// Collect visible non-layer nodes in `layer`'s own horizontal chain (closest to the layer first, stopping before any upstream layer).
fn layer_chain_nodes(layer: LayerNodeIdentifier, network: &NodeNetworkInterface) -> Vec<NodeId> {
	let mut nodes = Vec::new();
	let layer_node = layer.to_node();
	for upstream in network.upstream_flow_back_from_nodes(vec![layer_node], &[], FlowType::HorizontalFlow) {
		if upstream == layer_node {
			continue;
		}
		if network.is_layer(&upstream, &[]) {
			break;
		}
		if !network.is_visible(&upstream, &[]) {
			continue;
		}
		nodes.push(upstream);
	}
	nodes
}

fn decode_tagged_value(tagged: &TaggedValue) -> (ParameterType, Option<ParameterValue>, Option<String>) {
	match tagged {
		TaggedValue::Number(n) => (ParameterType::Number, Some(ParameterValue::Number(*n)), None),
		TaggedValue::Integer(i) => (ParameterType::Integer, Some(ParameterValue::Integer(*i)), None),
		TaggedValue::Bool(b) => (ParameterType::Bool, Some(ParameterValue::Bool(*b)), None),
		TaggedValue::DVec2(v) => (ParameterType::Vec2, Some(ParameterValue::Vec2([v.x, v.y])), None),
		TaggedValue::Color(c) => (ParameterType::Color, Some(ParameterValue::String(SRGBA8::from(*c).to_css_hex())), None),
		TaggedValue::String(s) => (ParameterType::String, Some(ParameterValue::String(s.clone())), None),
		TaggedValue::BlendMode(mode) => (ParameterType::Enum, Some(ParameterValue::String(mode.to_string())), None),
		TaggedValue::BooleanOperation(op) => (ParameterType::Enum, Some(ParameterValue::String(format!("{op:?}"))), None),
		TaggedValue::None => (ParameterType::Unsupported, None, Some("unsupported_type: None".into())),
		TaggedValue::TypeDefault(_) => (ParameterType::Unsupported, None, Some("unsupported_type: TypeDefault".into())),
		TaggedValue::VectorModification(_) => (ParameterType::Unsupported, None, Some("unsupported_type: VectorModification".into())),
		TaggedValue::DAffine2(_) => (ParameterType::Unsupported, None, Some("unsupported_type: DAffine2".into())),
		TaggedValue::GradientRamp(_) => (ParameterType::Unsupported, None, Some("unsupported_type: GradientRamp".into())),
		_ => (ParameterType::Unsupported, None, Some("unsupported_type".into())),
	}
}

fn read_node_parameters(node_id: NodeId, layer: LayerNodeIdentifier, layer_locked: bool, network: &NodeNetworkInterface) -> Option<NodeParameters> {
	let doc_node = network.document_node(&node_id, &[])?;
	let reference = network.reference(&node_id, &[]);
	let ref_str = reference_string(reference.as_ref());
	let name = network.display_name(&node_id, &[]);
	let node_editable = !layer_locked && editable_node(node_id, layer, network);
	let input_meta = network.view(&[]).and_then(|v| v.input_metadata(&node_id)).ok();

	let mut parameters = Vec::new();
	for (index, input) in doc_node.inputs.iter().enumerate() {
		let param_name = input_meta
			.and_then(|meta| meta.get(index))
			.map(|m| m.persistent_metadata.input_name.clone())
			.filter(|n| !n.is_empty())
			.unwrap_or_else(|| format!("input_{index}"));

		match input {
			NodeInput::Node { .. } | NodeInput::Scope { .. } | NodeInput::Import { .. } => {
				// Skip input 0 when it is the primary upstream chain wire.
				if index == 0 {
					continue;
				}
				parameters.push(NodeParameterInfo {
					index,
					name: param_name,
					value_type: ParameterType::Connected,
					value: None,
					editable: false,
					reason: Some("connected".into()),
				});
			}
			NodeInput::Value { tagged_value, exposed } => {
				// Skip primary data-flow TypeDefault at index 0 (e.g. Boolean Operation / Repeat input slot).
				if index == 0 && matches!(&**tagged_value, TaggedValue::TypeDefault(_) | TaggedValue::None) {
					continue;
				}
				if *exposed {
					parameters.push(NodeParameterInfo {
						index,
						name: param_name,
						value_type: ParameterType::Connected,
						value: None,
						editable: false,
						reason: Some("exposed".into()),
					});
					continue;
				}
				let (value_type, value, reason) = decode_tagged_value(&**tagged_value);
				let editable = node_editable && value.is_some();
				parameters.push(NodeParameterInfo {
					index,
					name: param_name,
					value_type,
					value,
					editable,
					reason,
				});
			}
			NodeInput::Reflection(_) => {
				if index == 0 {
					continue;
				}
				parameters.push(NodeParameterInfo {
					index,
					name: param_name,
					value_type: ParameterType::Unsupported,
					value: None,
					editable: false,
					reason: Some("unsupported_input".into()),
				});
			}
		}
	}

	Some(NodeParameters {
		node_id: node_id.0.to_string(),
		name,
		reference: ref_str,
		editable: node_editable,
		parameters,
	})
}

pub(super) fn procedural_node_summaries(layer: LayerNodeIdentifier, layer_locked: bool, network: &NodeNetworkInterface) -> Vec<ProceduralNodeSummary> {
	layer_chain_nodes(layer, network)
		.into_iter()
		.filter_map(|node_id| {
			let info = read_node_parameters(node_id, layer, layer_locked, network)?;
			let editable_parameter_count = info.parameters.iter().filter(|p| p.editable).count();
			Some(ProceduralNodeSummary {
				node_id: info.node_id,
				name: info.name,
				reference: info.reference,
				editable: info.editable,
				parameter_count: info.parameters.len(),
				editable_parameter_count,
			})
		})
		.collect()
}

pub(super) fn can_add_modifier(layer: LayerNodeIdentifier, layer_locked: bool, network: &NodeNetworkInterface) -> bool {
	if layer_locked || network.is_artboard(&layer.to_node(), &[]) {
		return false;
	}
	network
		.input_from_connector(&InputConnector::layer_secondary_input(layer.to_node()), &[])
		.is_some_and(|input| matches!(input, NodeInput::Node { .. }))
}

fn normalize_key(s: &str) -> String {
	s.chars().filter(|c| c.is_ascii_alphanumeric()).flat_map(char::to_lowercase).collect()
}

fn encode_tagged_value(existing: &TaggedValue, value: &ParameterValue, ref_str: &str, param_name: &str) -> Result<TaggedValue, SelectionError> {
	let param_key = normalize_key(param_name);
	let ref_lower = ref_str.to_ascii_lowercase();
	match existing {
		TaggedValue::Number(_) => {
			let num = match *value {
				ParameterValue::Number(n) => n,
				ParameterValue::Integer(i) => i as f64,
				_ => return Err(SelectionError::InvalidParameter(format!("Parameter '{param_name}' expects a number"))),
			};
			if !num.is_finite() {
				return Err(SelectionError::InvalidParameter(format!("Parameter '{param_name}' must be finite")));
			}
			// Guard positive-dimension shape parameters.
			if (ref_lower.contains("circle") && param_key == "radius" && num <= 0.)
				|| (ref_lower.contains("rectangle") && (param_key == "width" || param_key == "height") && num <= 0.)
				|| (ref_lower.contains("ellipse") && (param_key == "radiusx" || param_key == "radiusy") && num <= 0.)
			{
				return Err(SelectionError::InvalidParameter(format!("Parameter '{param_name}' must be positive")));
			}
			Ok(TaggedValue::Number(num))
		}
		TaggedValue::Integer(_) => {
			let int = match *value {
				ParameterValue::Integer(i) => i,
				ParameterValue::Number(n) if n.is_finite() && n.fract() == 0. => n as i64,
				_ => return Err(SelectionError::InvalidParameter(format!("Parameter '{param_name}' expects an integer"))),
			};
			if ref_lower.contains("repeat") && param_key == "count" && int < 1 {
				return Err(SelectionError::InvalidParameter(format!("Parameter '{param_name}' must be at least 1")));
			}
			Ok(TaggedValue::Integer(int))
		}
		TaggedValue::Bool(_) => match *value {
			ParameterValue::Bool(b) => Ok(TaggedValue::Bool(b)),
			_ => Err(SelectionError::InvalidParameter(format!("Parameter '{param_name}' expects a boolean"))),
		},
		TaggedValue::DVec2(_) => match *value {
			ParameterValue::Vec2([x, y]) if x.is_finite() && y.is_finite() => {
				if ref_lower.contains("rectangle") && param_key == "size" && (x <= 0. || y <= 0.) {
					return Err(SelectionError::InvalidParameter(format!("Parameter '{param_name}' components must be positive")));
				}
				if ref_lower.contains("ellipse") && param_key == "radii" && (x <= 0. || y <= 0.) {
					return Err(SelectionError::InvalidParameter(format!("Parameter '{param_name}' components must be positive")));
				}
				Ok(TaggedValue::DVec2(DVec2::new(x, y)))
			}
			_ => Err(SelectionError::InvalidParameter(format!("Parameter '{param_name}' expects a finite [x, y] vector"))),
		},
		TaggedValue::Color(_) => match value {
			ParameterValue::String(hex) => {
				let color = parse_color(hex)?;
				Ok(TaggedValue::Color(Color::from(color)))
			}
			_ => Err(SelectionError::InvalidParameter(format!("Parameter '{param_name}' expects a CSS hex color"))),
		},
		TaggedValue::String(_) => match value {
			ParameterValue::String(s) => Ok(TaggedValue::String(s.clone())),
			_ => Err(SelectionError::InvalidParameter(format!("Parameter '{param_name}' expects a string"))),
		},
		TaggedValue::BlendMode(_) => match value {
			ParameterValue::String(s) => Ok(TaggedValue::BlendMode(parse_blend_mode(s)?)),
			_ => Err(SelectionError::InvalidParameter(format!("Parameter '{param_name}' expects a blend mode name"))),
		},
		TaggedValue::BooleanOperation(_) => match value {
			ParameterValue::String(s) => Ok(TaggedValue::BooleanOperation(parse_boolean_operation(s)?)),
			_ => Err(SelectionError::InvalidParameter(format!("Parameter '{param_name}' expects a boolean operation name"))),
		},
		_ => Err(SelectionError::InvalidParameter(format!("Parameter '{param_name}' is not an editable scalar/vector/color/enum type"))),
	}
}

pub(super) fn plan_edit_layer_parameters(
	edits: &[LayerParameterEdit],
	network: &NodeNetworkInterface,
) -> Result<(Vec<Message>, Vec<String>), SelectionError> {
	if edits.is_empty() {
		return Err(SelectionError::InvalidTargets);
	}
	let mut messages = Vec::new();
	let mut affected = Vec::new();
	let mut affected_seen = HashSet::new();

	for edit in edits {
		if edit.parameters.is_empty() {
			return Err(SelectionError::InvalidParameter(format!("Layer {} edit requires at least one parameter update", edit.layer_id)));
		}
		let layer = resolve_layer(network, &edit.layer_id)?;
		if network.selected_nodes().layer_locked(layer, network) {
			return Err(SelectionError::Locked(edit.layer_id.clone()));
		}
		let chain = layer_chain_nodes(layer, network);
		let node_infos: Vec<(NodeId, NodeParameters)> = chain
			.into_iter()
			.filter_map(|nid| read_node_parameters(nid, layer, false, network).map(|info| (nid, info)))
			.collect();

		// Narrow candidate nodes if `node_id` or `node` is specified.
		let candidates: Vec<&(NodeId, NodeParameters)> = if let Some(target_node_id) = &edit.node_id {
			let found: Vec<_> = node_infos.iter().filter(|(_, info)| info.node_id == *target_node_id).collect();
			if found.is_empty() {
				return Err(SelectionError::InvalidParameter(format!("Node {target_node_id} not found in layer {} chain", edit.layer_id)));
			}
			found
		} else if let Some(target_node_name) = &edit.node {
			let needle = normalize_key(target_node_name);
			let found: Vec<_> = node_infos
				.iter()
				.filter(|(_, info)| normalize_key(&info.name) == needle || normalize_key(&info.reference) == needle || info.reference.ends_with(target_node_name))
				.collect();
			if found.is_empty() {
				return Err(SelectionError::InvalidParameter(format!("Node '{target_node_name}' not found in layer {} chain", edit.layer_id)));
			}
			found
		} else {
			node_infos.iter().collect()
		};

		let mut seen_params = HashSet::new();
		for update in &edit.parameters {
			let needle = normalize_key(&update.name);
			if needle.is_empty() {
				return Err(SelectionError::InvalidParameter("Parameter name must be nonempty".into()));
			}
			let mut matches = Vec::new();
			for &(nid, info) in &candidates {
				for param in &info.parameters {
					if normalize_key(&param.name) == needle {
						matches.push((*nid, info, param));
					}
				}
			}
			if matches.is_empty() {
				return Err(SelectionError::InvalidParameter(format!("Parameter '{}' not found on layer {}", update.name, edit.layer_id)));
			}
			if matches.len() > 1 {
				return Err(SelectionError::InvalidParameter(format!(
					"Parameter '{}' matches multiple nodes on layer {}; specify nodeId or node",
					update.name, edit.layer_id
				)));
			}
			let (node_id, node_info, param_info) = matches[0];
			if !seen_params.insert((node_id, param_info.index)) {
				return Err(SelectionError::InvalidParameter(format!("Duplicate parameter update '{}' on node {}", update.name, node_id.0)));
			}
			if !node_info.editable {
				return Err(SelectionError::InvalidParameter(format!("Node '{}' ({}) is shared or locked and cannot be edited", node_info.name, node_id.0)));
			}
			if !param_info.editable {
				return Err(SelectionError::InvalidParameter(format!(
					"Parameter '{}' on node '{}' is not editable ({})",
					param_info.name,
					node_info.name,
					param_info.reason.as_deref().unwrap_or("unsupported")
				)));
			}
			let doc_node = network.document_node(&node_id, &[]).ok_or_else(|| SelectionError::NotFound(edit.layer_id.clone()))?;
			let existing = doc_node
				.inputs
				.get(param_info.index)
				.and_then(|input| input.as_non_exposed_value())
				.ok_or_else(|| SelectionError::InvalidParameter(format!("Parameter '{}' is externally connected", param_info.name)))?;
			let tagged = encode_tagged_value(existing, &update.value, &node_info.reference, &param_info.name)?;
			messages.push(
				NodeGraphMessage::SetInputValue {
					node_id,
					input_index: param_info.index,
					value: tagged.into(),
				}
				.into(),
			);
		}

		if affected_seen.insert(layer) {
			affected.push(edit.layer_id.clone());
		}
	}

	Ok((messages, affected))
}

pub(super) fn plan_add_procedural_modifier(
	layer_id_str: &str,
	modifier: &ProceduralModifier,
	network: &NodeNetworkInterface,
) -> Result<(Vec<Message>, String), SelectionError> {
	let layer = resolve_layer(network, layer_id_str)?;
	if network.selected_nodes().layer_locked(layer, network) {
		return Err(SelectionError::Locked(layer_id_str.to_owned()));
	}
	if network.is_artboard(&layer.to_node(), &[]) {
		return Err(SelectionError::InvalidParameter(format!("Cannot attach procedural modifier to artboard {layer_id_str}")));
	}
	let secondary_connector = InputConnector::layer_secondary_input(layer.to_node());
	let Some(current_upstream) = network.input_from_connector(&secondary_connector, &[]).cloned() else {
		return Err(SelectionError::InvalidParameter(format!("Layer {layer_id_str} has no upstream content chain")));
	};
	if !matches!(current_upstream, NodeInput::Node { .. }) {
		return Err(SelectionError::InvalidParameter(format!("Layer {layer_id_str} has no upstream node chain to attach a modifier")));
	}

	let template = match modifier {
		ProceduralModifier::RepeatArray { direction, spacing, angle, count } => {
			if *count < 1 {
				return Err(SelectionError::InvalidParameter("RepeatArray count must be at least 1".into()));
			}
			if direction.is_some() && spacing.is_some() {
				return Err(SelectionError::InvalidParameter("Specify at most one of direction or spacing for RepeatArray".into()));
			}
			let total_direction = if let Some([dx, dy]) = *direction {
				if !dx.is_finite() || !dy.is_finite() {
					return Err(SelectionError::InvalidParameter("RepeatArray direction must be finite".into()));
				}
				DVec2::new(dx, dy)
			} else if let Some([sx, sy]) = *spacing {
				if !sx.is_finite() || !sy.is_finite() {
					return Err(SelectionError::InvalidParameter("RepeatArray spacing must be finite".into()));
				}
				DVec2::new(sx, sy) * ((*count - 1).max(0) as f64)
			} else {
				DVec2::new(100., 0.)
			};
			let angle_deg = angle.unwrap_or(0.);
			if !angle_deg.is_finite() {
				return Err(SelectionError::InvalidParameter("RepeatArray angle must be finite".into()));
			}
			let def = resolve_proto_node_type(repeat_array::IDENTIFIER)
				.ok_or_else(|| SelectionError::InvalidParameter("RepeatArray proto node definition not found".into()))?;
			let mut overrides: Vec<Option<NodeInput>> = vec![None; 4];
			overrides[repeat_array::DirectionInput::INDEX] = Some(NodeInput::value(TaggedValue::DVec2(total_direction), false));
			overrides[repeat_array::AngleInput::INDEX] = Some(NodeInput::value(TaggedValue::Number(angle_deg), false));
			overrides[repeat_array::CountInput::INDEX] = Some(NodeInput::value(TaggedValue::Integer(*count), false));
			def.node_template_input_override(overrides)
		}
		ProceduralModifier::RepeatRadial { start_angle, radius, count } => {
			if *count < 1 {
				return Err(SelectionError::InvalidParameter("RepeatRadial count must be at least 1".into()));
			}
			let start_angle_deg = start_angle.unwrap_or(0.);
			let radius_val = radius.unwrap_or(50.);
			if !start_angle_deg.is_finite() || !radius_val.is_finite() {
				return Err(SelectionError::InvalidParameter("RepeatRadial startAngle and radius must be finite".into()));
			}
			let def = resolve_proto_node_type(repeat_radial::IDENTIFIER)
				.ok_or_else(|| SelectionError::InvalidParameter("RepeatRadial proto node definition not found".into()))?;
			let mut overrides: Vec<Option<NodeInput>> = vec![None; 4];
			overrides[repeat_radial::StartAngleInput::INDEX] = Some(NodeInput::value(TaggedValue::Number(start_angle_deg), false));
			overrides[repeat_radial::RadiusInput::INDEX] = Some(NodeInput::value(TaggedValue::Number(radius_val), false));
			overrides[repeat_radial::CountInput::INDEX] = Some(NodeInput::value(TaggedValue::Integer(*count), false));
			def.node_template_input_override(overrides)
		}
	};

	let new_node_id = NodeId::new();
	let mut new_ids = HashMap::new();
	new_ids.insert(NodeId(0), new_node_id);

	let messages = vec![
		NodeGraphMessage::AddNodes {
			nodes: vec![(NodeId(0), template)],
			new_ids,
		}
		.into(),
		NodeGraphMessage::SetInput {
			input_connector: InputConnector::primary_input(new_node_id),
			input: current_upstream,
		}
		.into(),
		NodeGraphMessage::SetInput {
			input_connector: secondary_connector,
			input: NodeInput::node(new_node_id, 0),
		}
		.into(),
		NodeGraphMessage::RunDocumentGraph.into(),
		DocumentMessage::DocumentStructureChanged.into(),
		NodeGraphMessage::SendGraph.into(),
	];

	Ok((messages, new_node_id.0.to_string()))
}

impl Editor {
	/// Read structured procedural node parameters for arbitrary layers by ID without altering selection.
	pub fn read_layer_parameters(&self, request: &ReadLayerParameters) -> Result<Vec<LayerParameters>, SelectionError> {
		let (_, document) = self.editable_document(&request.document_id, &request.revision)?;
		let network = &document.network_interface;
		let selected = network.selected_nodes();
		let targets = document_targets(network, request.layer_ids.iter(), Access::Read)?;
		Ok(targets
			.into_iter()
			.map(|layer| {
				let locked = selected.layer_locked(layer, network);
				let nodes = layer_chain_nodes(layer, network)
					.into_iter()
					.filter_map(|nid| read_node_parameters(nid, layer, locked, network))
					.collect();
				LayerParameters {
					layer_id: layer_id(layer),
					name: network.display_name(&layer.to_node(), &[]),
					nodes,
				}
			})
			.collect())
	}

	/// Edit exposed scalar/vector/color/enum parameters on parametric shapes or procedural nodes in one undo step.
	pub fn edit_layer_parameters(&mut self, request: &EditLayerParameters) -> Result<(Vec<FrontendMessage>, WriteOutcome), SelectionError> {
		let request_id = IdempotencyCache::validate_request_id(request.request_id.as_deref())?;
		if let Some(req_id) = request_id
			&& let Some(record) = self.check_idempotent(&request.document_id, req_id)?
		{
			return Ok((Vec::new(), self.write_outcome(record, true)?));
		}
		let (id, document) = self.editable_document(&request.document_id, &request.revision)?;
		let (messages, affected_layer_ids) = plan_edit_layer_parameters(&request.edits, &document.network_interface)?;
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

	/// Mount a procedural modifier (such as `RepeatArray` or `RepeatRadial`) onto a layer's horizontal chain in one undo step.
	pub fn add_procedural_modifier(&mut self, request: &AddProceduralModifier) -> Result<(Vec<FrontendMessage>, WriteOutcome), SelectionError> {
		let request_id = IdempotencyCache::validate_request_id(request.request_id.as_deref())?;
		if let Some(req_id) = request_id
			&& let Some(record) = self.check_idempotent(&request.document_id, req_id)?
		{
			return Ok((Vec::new(), self.write_outcome(record, true)?));
		}
		let (id, document) = self.editable_document(&request.document_id, &request.revision)?;
		let (messages, _node_id) = plan_add_procedural_modifier(&request.layer_id, &request.modifier, &document.network_interface)?;
		let frontend = self.apply_selection_edits(messages);
		let record = IdempotentRecord {
			affected_layer_ids: vec![request.layer_id.clone()],
			..Default::default()
		};
		if let Some(req_id) = request_id {
			self.idempotency.insert(id, req_id.to_owned(), record.clone());
		}
		Ok((frontend, self.write_outcome(record, false)?))
	}
}
