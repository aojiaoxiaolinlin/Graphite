//! Inspect and edit selected artwork through the same graph operations and undo history as the tools.
//! IDs cross JSON boundaries as decimal strings so a JavaScript client can round-trip every bit.

use crate::application::Editor;
use crate::messages::portfolio::document::graph_operation::utility_types::ModifyInputsContext;
use crate::messages::portfolio::document::node_graph::document_node_definitions::DefinitionIdentifier;
use crate::messages::portfolio::document::utility_types::document_metadata::LayerNodeIdentifier;
use crate::messages::portfolio::document::utility_types::network_interface::{NodeNetworkInterface, SoleDependentStep, TransactionStatus};
use crate::messages::prelude::*;
use graph_craft::document::value::TaggedValue;
use graphene_std::Color;
use graphene_std::color::SRGBA8;
use serde::{Deserialize, Serialize};

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SelectionSnapshot {
	pub document_id: String,
	/// Opaque document content token, independent of pan and zoom.
	pub revision: String,
	pub layers: Vec<SelectedLayer>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SelectedLayer {
	pub id: String,
	pub parent_id: Option<String>,
	pub name: String,
	pub locked: bool,
	pub visible: bool,
	/// Min and max corners of the last evaluated geometry, when available.
	pub document_bounds: Option<[[f64; 2]; 2]>,
	pub viewport_bounds: Option<[[f64; 2]; 2]>,
	pub fill: LayerFill,
	pub can_set_fill: bool,
}

#[derive(Debug, PartialEq, Serialize)]
#[serde(tag = "kind", content = "color", rename_all = "camelCase")]
pub enum LayerFill {
	None,
	Solid(String),
	Gradient,
	Connected,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetSelectionFill {
	pub document_id: String,
	pub revision: String,
	pub layer_ids: Vec<String>,
	/// CSS sRGB in #rrggbb or #rrggbbaa form.
	pub color: String,
}

#[derive(Debug, PartialEq, thiserror::Error)]
pub enum SelectionError {
	#[error("No active document")]
	NoDocument,
	#[error("Select layers in the document network")]
	NestedNetwork,
	#[error("Finish the active edit or history preview first")]
	Busy,
	#[error("Document changed, read the selection again")]
	StaleDocument,
	#[error("Expected a nonempty list of unique layer IDs")]
	InvalidTargets,
	#[error("Expected #rrggbb or #rrggbbaa")]
	InvalidColor,
	#[error("Layer {0} is not selected")]
	NotSelected(String),
	#[error("Layer {0} or its parent is locked")]
	Locked(String),
	#[error("Layer {0} has no editable fill input")]
	UnsupportedFill(String),
}

fn layer_id(layer: LayerNodeIdentifier) -> String {
	layer.to_node().0.to_string()
}

/// Look up precisely the visible Fill node that FillColorSet would modify. A user can wire
/// the same node into several layers, in which case a local recolor would also affect siblings.
fn fill_details(layer: LayerNodeIdentifier, network: &NodeNetworkInterface) -> (LayerFill, bool) {
	let target = layer.to_node();
	let paintable = !network.is_artboard(&target, &[]) && network.layer_hosts_paint_nodes(&target, &[]);
	let fill = DefinitionIdentifier::ProtoNode(graphene_std::vector::fill::IDENTIFIER);
	let Some(id) = ModifyInputsContext::locate_node_in_layer_chain(&fill, layer, network) else {
		return (LayerFill::None, paintable);
	};
	let paint = network.document_network().nodes.get(&id).and_then(|node| node.input(graphene_std::vector::fill::PaintInput));
	let fill = match paint.and_then(|input| input.as_value()) {
		Some(TaggedValue::Color(color)) => LayerFill::Solid(SRGBA8::from(*color).to_css_hex()),
		Some(TaggedValue::GradientRamp(_)) => LayerFill::Gradient,
		Some(value) if value.is_no_paint() => LayerFill::None,
		_ => return (LayerFill::Connected, false),
	};
	let local = network.is_sole_dependent(id, &[], |downstream, _| {
		if downstream == target {
			SoleDependentStep::Terminate
		} else if network.is_layer(&downstream, &[]) {
			SoleDependentStep::Escape
		} else {
			SoleDependentStep::Continue
		}
	});
	(fill, paintable && local && !network.is_locked(&id, &[]))
}

impl Editor {
	fn selection_document(&self) -> Result<(DocumentId, &DocumentMessageHandler), SelectionError> {
		let portfolio = &self.dispatcher.message_handlers.portfolio_message_handler;
		let id = portfolio.active_document_id().ok_or(SelectionError::NoDocument)?;
		let document = portfolio.active_document().ok_or(SelectionError::NoDocument)?;
		if !document.selection_network_path().is_empty() {
			return Err(SelectionError::NestedNetwork);
		}
		Ok((id, document))
	}

	/// Selected artwork in layer-panel order, including layers with inherited locks.
	pub fn selection_snapshot(&self) -> Result<SelectionSnapshot, SelectionError> {
		let (id, document) = self.selection_document()?;
		let metadata = document.metadata();
		let network = &document.network_interface;
		let selected = network.selected_nodes();
		let layers = selected
			.selected_layers(metadata)
			.map(|layer| {
				let locked = selected.layer_locked(layer, network);
				let (fill, editable) = fill_details(layer, network);
				SelectedLayer {
					id: layer_id(layer),
					parent_id: layer.parent(metadata).filter(|&parent| parent != LayerNodeIdentifier::ROOT_PARENT).map(layer_id),
					name: network.display_name(&layer.to_node(), &[]),
					locked,
					visible: selected.layer_visible(layer, network),
					document_bounds: metadata.bounding_box_document(layer).map(|bounds| bounds.map(Into::into)),
					viewport_bounds: metadata.bounding_box_viewport(layer).map(|bounds| bounds.map(Into::into)),
					can_set_fill: !locked && editable,
					fill,
				}
			})
			.collect();
		Ok(SelectionSnapshot {
			document_id: id.0.to_string(),
			revision: document.current_hash().to_string(),
			layers,
		})
	}

	/// Change an explicit subset of the current selection as one undo step. Deliver the returned
	/// frontend messages just like the result of Editor::handle_message.
	pub fn set_selection_fill(&mut self, request: &SetSelectionFill) -> Result<Vec<FrontendMessage>, SelectionError> {
		let (id, document) = self.selection_document()?;
		let network = &document.network_interface;
		if network.transaction_status() != TransactionStatus::Finished || document.previewed_history_step().is_some() {
			return Err(SelectionError::Busy);
		}
		if request.document_id != id.0.to_string() || request.revision != document.current_hash().to_string() {
			return Err(SelectionError::StaleDocument);
		}
		let hex = request
			.color
			.strip_prefix('#')
			.filter(|hex| hex.bytes().all(|b| b.is_ascii_hexdigit()))
			.ok_or(SelectionError::InvalidColor)?;
		let color = SRGBA8::from_hex_str(hex).ok_or(SelectionError::InvalidColor)?;
		let desired = LayerFill::Solid(color.to_css_hex());
		let selected = network.selected_nodes();
		let available: HashMap<_, _> = selected.selected_layers(document.metadata()).map(|layer| (layer_id(layer), layer)).collect();
		let mut seen = HashSet::new();
		if request.layer_ids.is_empty() || !request.layer_ids.iter().all(|id| seen.insert(id)) {
			return Err(SelectionError::InvalidTargets);
		}

		// Validate the whole batch before starting a transaction.
		let mut messages = Vec::new();
		for id in &request.layer_ids {
			let &layer = available.get(id).ok_or_else(|| SelectionError::NotSelected(id.clone()))?;
			if selected.layer_locked(layer, network) {
				return Err(SelectionError::Locked(id.clone()));
			}
			let (fill, editable) = fill_details(layer, network);
			if !editable {
				return Err(SelectionError::UnsupportedFill(id.clone()));
			}
			if fill != desired {
				messages.push(
					GraphOperationMessage::FillColorSet {
						layer,
						color: Some(Color::from(color)),
					}
					.into(),
				);
			}
		}
		if messages.is_empty() {
			return Ok(Vec::new());
		}
		messages.insert(0, DocumentMessage::StartTransaction.into());
		messages.push(DocumentMessage::EndTransaction.into());
		Ok(self.handle_message(Message::Batched {
			messages: messages.into_boxed_slice(),
		}))
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::messages::portfolio::document::utility_types::misc::GroupFolderType;
	use crate::messages::portfolio::document::utility_types::network_interface::InputConnector;
	use crate::messages::tool::common_functionality::graph_modification_utils::{get_fill_color, get_fill_id};
	use crate::test_utils::EditorTestUtils;
	use graph_craft::document::NodeInput;

	fn recolor(snapshot: &SelectionSnapshot) -> SetSelectionFill {
		SetSelectionFill {
			document_id: snapshot.document_id.clone(),
			revision: snapshot.revision.clone(),
			layer_ids: snapshot.layers.iter().map(|layer| layer.id.clone()).collect(),
			color: "#d4a63980".into(),
		}
	}

	async fn rectangles(editor: &mut EditorTestUtils) -> [LayerNodeIdentifier; 2] {
		editor.new_document().await;
		editor.draw_rect(10., 20., 50., 60.).await;
		let left = editor.get_selected_layer().await.unwrap();
		editor.draw_rect(100., 20., 140., 60.).await;
		[left, editor.get_selected_layer().await.unwrap()]
	}

	#[tokio::test]
	async fn recolor_selected_layers_in_one_undo_step() {
		let mut editor = EditorTestUtils::create();
		let layers = rectangles(&mut editor).await;
		let nodes = layers.map(|layer| layer.to_node()).to_vec();
		editor.handle_message(NodeGraphMessage::SelectedNodesSet { nodes }).await;
		let snapshot = editor.editor.selection_snapshot().unwrap();
		assert_eq!(snapshot.layers.len(), 2);
		assert_eq!(snapshot.layers[0].name, snapshot.layers[1].name);
		assert!(snapshot.layers.iter().all(|layer| layer.document_bounds.is_some() && layer.can_set_fill));
		assert_ne!(snapshot.layers[0].document_bounds, snapshot.layers[1].document_bounds);
		let json = serde_json::to_value(&snapshot).unwrap();
		assert!(json["layers"][0]["id"].is_string());
		let before = layers.map(|layer| get_fill_color(layer, &editor.active_document().network_interface));
		let request = recolor(&snapshot);
		editor.editor.set_selection_fill(&request).unwrap();
		editor.eval_graph_until_finished().await.unwrap();
		let after = editor.editor.selection_snapshot().unwrap();
		assert_ne!(snapshot.revision, after.revision);
		assert!(after.layers.iter().all(|layer| layer.fill == LayerFill::Solid(request.color.clone())));
		assert!(editor.editor.set_selection_fill(&recolor(&after)).unwrap().is_empty());
		assert_eq!(editor.editor.set_selection_fill(&request).unwrap_err(), SelectionError::StaleDocument);

		editor.handle_message(DocumentMessage::Undo).await;
		assert_eq!(layers.map(|layer| get_fill_color(layer, &editor.active_document().network_interface)), before);
		editor.handle_message(DocumentMessage::Redo).await;
		for layer in layers {
			let fill = get_fill_color(layer, &editor.active_document().network_interface).unwrap();
			assert_eq!(SRGBA8::from(fill).to_css_hex(), request.color);
		}
	}

	#[tokio::test]
	async fn a_fill_shared_with_an_unselected_layer_is_read_only() {
		let mut editor = EditorTestUtils::create();
		let [left, right] = rectangles(&mut editor).await;
		let network = &mut editor.active_document_mut().network_interface;
		let shared = get_fill_id(right, network).unwrap();
		network.set_input(&InputConnector::layer_secondary_input(left.to_node()), NodeInput::node(shared, 0), &[]);
		let snapshot = editor.editor.selection_snapshot().unwrap();
		assert_eq!(snapshot.layers.len(), 1);
		assert_eq!(snapshot.layers[0].id, layer_id(right));
		assert!(!snapshot.layers[0].can_set_fill);
		assert_eq!(editor.editor.set_selection_fill(&recolor(&snapshot)).unwrap_err(), SelectionError::UnsupportedFill(layer_id(right)));
		assert_eq!(editor.editor.selection_snapshot().unwrap().revision, snapshot.revision);
	}

	#[tokio::test]
	async fn stale_selection_and_bad_requests_leave_the_document_untouched() {
		let mut editor = EditorTestUtils::create();
		let [left, right] = rectangles(&mut editor).await;
		let snapshot = editor.editor.selection_snapshot().unwrap();
		let mut request = recolor(&snapshot);
		request.color = "#ééé".into();
		assert_eq!(editor.editor.set_selection_fill(&request).unwrap_err(), SelectionError::InvalidColor);
		request = recolor(&snapshot);
		request.layer_ids.push(layer_id(right));
		assert_eq!(editor.editor.set_selection_fill(&request).unwrap_err(), SelectionError::InvalidTargets);
		request = recolor(&snapshot);
		editor.dispatch(DocumentMessage::StartTransaction);
		assert_eq!(editor.editor.set_selection_fill(&request).unwrap_err(), SelectionError::Busy);
		editor.dispatch(DocumentMessage::EndTransaction);
		editor.handle_message(NodeGraphMessage::SelectedNodesSet { nodes: vec![left.to_node()] }).await;
		assert_eq!(editor.editor.set_selection_fill(&request).unwrap_err(), SelectionError::NotSelected(layer_id(right)));
		assert_eq!(editor.editor.selection_snapshot().unwrap().revision, snapshot.revision);
		editor.new_document().await;
		assert_eq!(editor.editor.set_selection_fill(&request).unwrap_err(), SelectionError::StaleDocument);
	}

	#[tokio::test]
	async fn reject_a_locked_descendant_before_changing_any_layer() {
		let mut editor = EditorTestUtils::create();
		let [left, right] = rectangles(&mut editor).await;
		editor
			.handle_message(DocumentMessage::GroupSelectedLayers {
				group_folder_type: GroupFolderType::Layer,
			})
			.await;
		let parent = right.parent(editor.active_document().metadata()).unwrap();
		editor
			.handle_message(NodeGraphMessage::SetLocked {
				node_id: parent.to_node(),
				network_path: vec![],
				locked: true,
			})
			.await;
		editor
			.handle_message(NodeGraphMessage::SelectedNodesSet {
				nodes: vec![left.to_node(), right.to_node()],
			})
			.await;

		let snapshot = editor.editor.selection_snapshot().unwrap();
		let child = snapshot.layers.iter().find(|layer| layer.id == layer_id(right)).unwrap();
		assert_eq!(child.parent_id, Some(layer_id(parent)));
		assert!(child.locked && !child.can_set_fill);
		let mut request = recolor(&snapshot);
		request.layer_ids = vec![layer_id(left), layer_id(right)];
		assert_eq!(editor.editor.set_selection_fill(&request).unwrap_err(), SelectionError::Locked(layer_id(right)));
		assert_eq!(editor.editor.selection_snapshot().unwrap().revision, snapshot.revision);
		request.layer_ids.pop();
		editor.editor.set_selection_fill(&request).unwrap();
		editor.eval_graph_until_finished().await.unwrap();
		assert_eq!(fill_details(left, &editor.active_document().network_interface).0, LayerFill::Solid(request.color));
		assert_eq!(fill_details(right, &editor.active_document().network_interface).0, child.fill);
	}
}
