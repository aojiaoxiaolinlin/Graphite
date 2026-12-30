use super::{Access, SelectionError, selected_targets};
use crate::application::Editor;
use crate::messages::portfolio::document::utility_types::document_metadata::LayerNodeIdentifier;
use crate::messages::prelude::*;
use graph_craft::document::NodeId;
use serde::Deserialize;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GroupSelection {
	pub document_id: String,
	pub revision: String,
	#[serde(default)]
	pub request_id: Option<String>,
	pub layer_ids: Vec<String>,
	pub name: String,
}

impl Editor {
	/// Group an explicit subset of selected siblings at the topmost target's position. As with
	/// Group Selected, children keep their panel order and the new group becomes the selection.
	pub fn group_selection(&mut self, request: &GroupSelection) -> Result<Vec<FrontendMessage>, SelectionError> {
		let request_id = super::idempotency::IdempotencyCache::validate_request_id(request.request_id.as_deref())?;
		if let Some(req_id) = request_id
			&& self.check_idempotent(&request.document_id, req_id)?.is_some()
		{
			return Ok(Vec::new());
		}
		let (doc_id, document) = self.editable_document(&request.document_id, &request.revision)?;
		let name = request.name.trim();
		if name.is_empty() {
			return Err(SelectionError::InvalidGroupName);
		}
		let network = &document.network_interface;
		let metadata = document.metadata();
		let targets = selected_targets(network, request.layer_ids.iter(), Access::Edit)?;
		// A sibling group introduces an identity transform. Moving across parents would also require
		// remapping each child's transform and handling separate artboard stacks.
		let parent = targets[0].parent(metadata).ok_or(SelectionError::InvalidGroupLayers)?;
		if targets.iter().any(|layer| layer.parent(metadata) != Some(parent) || network.is_artboard(&layer.to_node(), &[])) {
			return Err(SelectionError::InvalidGroupLayers);
		}
		let members: HashSet<_> = targets.iter().copied().collect();
		let insert_index = parent.children(metadata).position(|child| members.contains(&child)).ok_or(SelectionError::InvalidGroupLayers)?;
		let nodes = targets.into_iter().map(LayerNodeIdentifier::to_node).collect();
		let id = NodeId::new();
		let group = LayerNodeIdentifier::new_unchecked(id);
		let frontend = self.apply_selection_edits(vec![
			DocumentMessage::NameInteraction { action: "Grouped Layers".into() }.into(),
			NodeGraphMessage::SelectedNodesSet { nodes }.into(),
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
			DocumentMessage::MoveSelectedLayersToGroup { parent: group }.into(),
		]);
		if let Some(req_id) = request_id {
			let group_id = id.0.to_string();
			self.idempotency.insert(
				doc_id,
				req_id.to_owned(),
				super::idempotency::IdempotentRecord {
					created_layer_ids: vec![group_id.clone()],
					affected_layer_ids: vec![group_id],
					..Default::default()
				},
			);
		}
		Ok(frontend)
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::selection::layer_id;
	use crate::test_utils::EditorTestUtils;
	use glam::DVec2;
	use graphene_std::Color;

	fn request(editor: &EditorTestUtils, targets: &[LayerNodeIdentifier]) -> GroupSelection {
		let snapshot = editor.editor.selection_snapshot().unwrap();
		GroupSelection {
			document_id: snapshot.document_id,
			revision: snapshot.revision,
			request_id: None,
			layer_ids: targets.iter().copied().map(layer_id).collect(),
			name: "剑柄".into(),
		}
	}

	#[tokio::test]
	async fn group_only_requested_siblings_and_restore_the_stack_on_undo() {
		let mut editor = EditorTestUtils::create();
		editor.new_document().await;
		let id = NodeId::new();
		editor
			.handle_message(GraphOperationMessage::NewArtboard {
				id,
				location: DVec2::new(-40., -60.),
				dimensions: DVec2::splat(500.),
				background: Color::WHITE,
				clip: true,
			})
			.await;
		for x in [10., 60., 110., 160.] {
			editor.draw_rect(x, 10., x + 30., 50.).await;
		}
		editor.handle_message(DocumentMessage::SelectAllLayers).await;
		let board = LayerNodeIdentifier::new_unchecked(id);
		let children = |editor: &EditorTestUtils| board.children(editor.active_document().metadata()).collect::<Vec<_>>();
		let original = children(&editor);
		let batch = request(&editor, &[original[3], original[1]]);
		editor.editor.group_selection(&batch).unwrap();
		editor.eval_graph_until_finished().await.unwrap();
		let snapshot = editor.editor.selection_snapshot().unwrap();
		let [folder] = snapshot.layers.as_slice() else { panic!("Expected just the new group") };
		assert_eq!(folder.name, batch.name);
		assert_eq!(folder.parent_id, Some(layer_id(board)));
		assert_eq!(folder.child_ids, [layer_id(original[1]), layer_id(original[3])]);
		let group = editor.get_selected_layer().await.unwrap();
		assert_eq!(children(&editor), [original[0], group, original[2]]);
		assert_eq!(editor.editor.group_selection(&batch).unwrap_err(), SelectionError::StaleDocument);
		editor.handle_message(DocumentMessage::Undo).await;
		assert_eq!(children(&editor), original);
		assert_eq!(editor.editor.selection_snapshot().unwrap().revision, batch.revision);
		editor.handle_message(DocumentMessage::Redo).await;
		assert_eq!(children(&editor), [original[0], group, original[2]]);
		assert_eq!(editor.active_document().network_interface.display_name(&group.to_node(), &[]), batch.name);
	}

	#[tokio::test]
	async fn invalid_groups_leave_the_selection_and_document_intact() {
		let mut editor = EditorTestUtils::create();
		editor.new_document().await;
		editor.draw_rect(0., 0., 20., 20.).await;
		let first = editor.get_selected_layer().await.unwrap();
		editor.draw_rect(40., 0., 60., 20.).await;
		let other = editor.get_selected_layer().await.unwrap();
		let batch = request(&editor, &[other]);
		editor.editor.group_selection(&batch).unwrap();
		editor.eval_graph_until_finished().await.unwrap();
		let group = editor.get_selected_layer().await.unwrap();
		editor.handle_message(DocumentMessage::SelectAllLayers).await;
		let before = editor.editor.selection_snapshot().unwrap();
		for targets in [[first, other], [group, other]] {
			let batch = request(&editor, &targets);
			assert_eq!(editor.editor.group_selection(&batch).unwrap_err(), SelectionError::InvalidGroupLayers);
		}
		let mut batch = request(&editor, &[first, first]);
		assert_eq!(editor.editor.group_selection(&batch).unwrap_err(), SelectionError::InvalidTargets);
		batch.layer_ids.pop();
		batch.name = "  ".into();
		assert_eq!(editor.editor.group_selection(&batch).unwrap_err(), SelectionError::InvalidGroupName);
		let after = editor.editor.selection_snapshot().unwrap();
		assert_eq!(serde_json::to_value(before).unwrap(), serde_json::to_value(after).unwrap());
	}
}
