//! Common transaction boundary for the desktop authoring tools.

use super::{Error, SelectionError, WriteOutcome, skin};
use crate::application::Editor;
use crate::messages::animation::contract::authoring::{AuthoringCommit, AuthoringEdit};
use crate::messages::portfolio::document::utility_types::network_interface::{NodeNetworkInterface, TransactionStatus};
use crate::messages::prelude::*;
use crate::selection::symbols::authoring as symbols;
use document_format::animation::Animation;

// Both dispatch contexts check the same live lock. Direct callers first have
// the opportunity to replay a cached request without comparing its old revision.
fn check_authoring_lock(handler: &AnimationMessageHandler, id: DocumentId, document: &DocumentMessageHandler, commit: &AuthoringCommit) -> Result<(), Error> {
	let lock = &commit.transaction;
	if !document.selection_network_path().is_empty() {
		return Err(SelectionError::NestedNetwork.into());
	}
	if document.network_interface.transaction_status() != TransactionStatus::Finished
		|| document.previewed_history_step().is_some()
		|| handler.is_scrubbing(Some(id))
		|| handler.is_rig_dragging(Some(id))
		|| handler.is_previewing_curve(id)
		|| handler.is_playing(Some(id))
	{
		return Err(SelectionError::Busy.into());
	}
	if lock.document_id != id.0.to_string() || lock.revision != document.current_hash().to_string() {
		return Err(SelectionError::StaleDocument.into());
	}
	if document.storage().is_none() {
		return Err(Error::Storage);
	}
	Ok(())
}

impl Editor {
	/// Direct editor clients also support replay with a request ID.
	pub fn commit_rig(&mut self, commit: &AuthoringCommit) -> Result<(Vec<FrontendMessage>, WriteOutcome), Error> {
		self.commit_authoring(commit, |edit, animation, network| super::rig::apply(edit, animation, network))
	}

	/// Direct and message-driven clients share source validation, palette order and locking.
	pub fn commit_skin(&mut self, commit: &AuthoringCommit) -> Result<(Vec<FrontendMessage>, WriteOutcome), Error> {
		self.commit_authoring(commit, |edit, animation, network| {
			if let Some(plan) = skin::edit::prepare(edit, animation, network)? {
				plan.apply(network);
			}
			Ok(())
		})
	}

	pub fn commit_symbol(&mut self, commit: &AuthoringCommit) -> Result<(Vec<FrontendMessage>, WriteOutcome), Error> {
		self.commit_authoring(commit, |edit, animation, network| {
			let AuthoringEdit::Symbol { operation } = edit else {
				return Err(SelectionError::InvalidParameter("Expected a symbol edit".into()).into());
			};
			symbols::prepare(operation, animation, network)?.apply(symbols::Graph::Direct(network));
			Ok(())
		})
	}

	pub fn commit_timeline(&mut self, commit: &AuthoringCommit) -> Result<(Vec<FrontendMessage>, WriteOutcome), Error> {
		self.commit_authoring(commit, |edit, animation, _| {
			let AuthoringEdit::Timeline { operation } = edit else {
				return Err(SelectionError::InvalidParameter("Expected a timeline edit".into()).into());
			};
			super::clips::apply(operation, animation)
		})
	}

	/// During dispatch only an immutable document is available. Run the same mutation
	/// against a private copy and enqueue a single GDD interaction, like the pose tool.
	pub(crate) fn queue_authoring_commit(
		handler: &AnimationMessageHandler,
		id: DocumentId,
		document: &DocumentMessageHandler,
		commit: &AuthoringCommit,
		responses: &mut VecDeque<Message>,
	) -> Result<(), Error> {
		commit.validate().map_err(SelectionError::InvalidParameter)?;
		if commit.transaction.request_id.is_some() {
			return Err(SelectionError::InvalidRequestId.into());
		}
		check_authoring_lock(handler, id, document, commit)?;
		let mut next = document.animation.clone();
		let action = match &commit.edit {
			AuthoringEdit::Symbol { operation } => {
				let plan = symbols::prepare(operation, &mut next, &document.network_interface)?;
				// New attachments acquire their owner when the prepared source group is wired.
				document.validate_attachment_layers(&document.animation)?;
				skin::validate_sources(&next, &document.network_interface)?;
				plan.queue(next, responses);
				return Ok(());
			}
			AuthoringEdit::Timeline { operation } => {
				super::clips::apply(operation, &mut next)?;
				"Edit Timeline"
			}
			AuthoringEdit::Skin { .. } => {
				if let Some(plan) = skin::edit::prepare(&commit.edit, &mut next, &document.network_interface)? {
					// The new group's node does not exist until the queued graph operation.
					// Validate all old owners and sources, and preflight the move in prepare.
					document.validate_attachment_layers(&document.animation)?;
					next.validate()?;
					skin::validate_sources(&next, &document.network_interface)?;
					plan.queue(next, responses);
					return Ok(());
				}
				"Edit Skin"
			}
			AuthoringEdit::Rig { .. } => {
				super::rig::apply(&commit.edit, &mut next, &document.network_interface)?;
				"Edit Rig"
			}
		};
		if let Some(delta) = super::prepare_animation_delta(document, &next)? {
			responses.add(DocumentMessage::CommitDocumentAttributes {
				deltas: vec![delta],
				action: action.into(),
			});
			responses.add(PortfolioMessage::SubmitActiveGraphRender);
		}
		Ok(())
	}

	/// Run one tool's mutation against the captured revision. The tool supplies the domain
	/// implementation and never dispatches messages or opens nested transactions. A symbol
	/// conversion may also edit the source graph. Stage both changes in one GDD interaction.
	/// Only commits enter here. Keep brush dabs and other previews in the originating tool.
	pub fn commit_authoring(
		&mut self,
		commit: &AuthoringCommit,
		apply: impl FnOnce(&AuthoringEdit, &mut Animation, &mut NodeNetworkInterface) -> Result<(), Error>,
	) -> Result<(Vec<FrontendMessage>, WriteOutcome), Error> {
		commit.validate().map_err(SelectionError::InvalidParameter)?;
		let lock = &commit.transaction;
		let (id, document) = self.selection_document()?;
		if self.animation_handler().is_previewing_curve(id) {
			return Err(SelectionError::Busy.into());
		}
		if let Some(key) = &lock.request_id
			&& let Some(record) = self.check_idempotent(&lock.document_id, key)?
		{
			return Ok((Vec::new(), self.write_outcome(record, true)?));
		}
		check_authoring_lock(self.animation_handler(), id, document, commit)?;
		let mut frontend = self.handle_message(DocumentMessage::StartTransaction);
		let document = self.dispatcher.message_handlers.portfolio_message_handler.document_mut(id).ok_or(SelectionError::NoDocument)?;
		let mut next = document.animation.clone();
		let result = apply(&commit.edit, &mut next, &mut document.network_interface).and_then(|()| {
			next.validate()?;
			document.validate_attachment_layers(&next)?;
			skin::validate_sources(&next, &document.network_interface)?;
			Ok(())
		});
		if let Err(error) = result {
			self.handle_message(DocumentMessage::AbortTransaction);
			return Err(error);
		}
		let graph_changed = document.network_interface.transaction_status() == TransactionStatus::Modified;
		let changed = next != document.animation;
		if changed {
			document.animation = next;
			document.network_interface.transaction_modified();
		}
		if changed || graph_changed {
			let action = match commit.edit {
				AuthoringEdit::Rig { .. } => "Edit Rig",
				AuthoringEdit::Skin { .. } => "Edit Skin",
				AuthoringEdit::Symbol { .. } => "Edit Symbol",
				AuthoringEdit::Timeline { .. } => "Edit Timeline",
			};
			frontend.extend(self.handle_message(DocumentMessage::NameInteraction { action: action.into() }));
		}
		frontend.extend(self.handle_message(DocumentMessage::EndTransaction));
		if graph_changed {
			frontend.extend(self.handle_message(DocumentMessage::DocumentStructureChanged));
			frontend.extend(self.handle_message(NodeGraphMessage::RunDocumentGraph));
			frontend.extend(self.handle_message(NodeGraphMessage::SendGraph));
		} else if changed {
			frontend.extend(self.handle_message(PortfolioMessage::SubmitActiveGraphRender));
		}
		if changed || graph_changed {
			frontend.extend(self.handle_message(AnimationMessage::RefreshView));
			frontend.extend(self.handle_message(OverlaysMessage::Draw));
		}
		if let Some(key) = &lock.request_id {
			self.idempotency.insert(id, key.clone(), Default::default());
		}
		Ok((frontend, self.write_outcome(Default::default(), false)?))
	}
}

#[cfg(test)]
pub(super) mod tests {
	use super::*;
	use crate::messages::animation::contract::authoring::{AttachmentRef, DefinitionId, Influence, SkinEdit, SymbolEdit, TimelineEdit, WeightPool, WeightRow};
	use crate::messages::animation::panel::AnimationPanelState;
	use crate::messages::animation::view::SymbolEditPath;
	use crate::selection::SymbolOperation;
	use crate::test_utils::EditorTestUtils;
	use document_format::animation::{ClipId, Marker};
	use serde_json::json;

	fn panel(messages: Vec<FrontendMessage>) -> AnimationPanelState {
		messages
			.into_iter()
			.rev()
			.find_map(|message| match message {
				FrontendMessage::UpdateAnimationPanel { state } => Some(*state),
				_ => None,
			})
			.expect("panel refresh")
	}

	pub(in crate::selection::timeline) async fn artwork() -> (EditorTestUtils, WriteOutcome) {
		let mut editor = EditorTestUtils::create();
		editor.new_document().await;
		let snapshot = editor.editor.read_timeline().unwrap();
		let batch = serde_json::from_value(json!({"documentId":snapshot.document_id,"revision":snapshot.revision,"operations":[
			{"op":"createShapes","shapes":[
				{"name":"sleeve","clientId":"art","fill":"#0077ff","geometry":{"type":"path","start":[6,0],"closed":true,"segments":[{"type":"line","to":[0,1]},{"type":"line","to":[0,-1]}]}},
				{"name":"hand","clientId":"hand","fill":"#cc2200","geometry":{"type":"path","start":[7,0],"closed":true,"segments":[{"type":"line","to":[0,2]},{"type":"line","to":[0,-2]}]}}
			]},
			{"op":"groupLayers","clientId":"group","name":"character","layerIds":["$art","$hand"]}
		]}))
		.unwrap();
		let (_, created) = editor.editor.apply_document_batch(&batch).unwrap();
		editor.eval_graph_until_finished().await.unwrap();
		(editor, created)
	}

	#[tokio::test]
	async fn source_group_and_first_placement_are_one_graph_and_animation_step() {
		let (mut editor, created) = artwork().await;
		let before = panel(editor.dispatch(AnimationMessage::SubscribeView));
		let group = created.refs["group"].parse().unwrap();
		let commit = AuthoringCommit {
			transaction: before.authoring_header().unwrap(),
			edit: AuthoringEdit::Symbol {
				operation: SymbolEdit::ConvertToSymbol {
					layer_ids: vec![group],
					name: "共享角色".into(),
					origin: [0., 0.],
				},
			},
		};
		let (messages, _) = editor
			.editor
			.commit_authoring(&commit, |edit, animation, network| {
				let AuthoringEdit::Symbol {
					operation: SymbolEdit::ConvertToSymbol { layer_ids, name, origin },
				} = edit
				else {
					panic!()
				};
				let mut messages = Vec::new();
				let source = SymbolOperation::CreateDefinition {
					layer_id: layer_ids[0].to_string(),
					origin: *origin,
				}
				.apply(animation, network, false, &mut messages)?;
				SymbolOperation::PlaceInstance {
					definition_id: source.refs["definitionId"].clone(),
					parent_id: None,
					name: Some(name.clone()),
					transform: Default::default(),
					opacity: None,
				}
				.apply(animation, network, false, &mut messages)?;
				assert!(messages.is_empty());
				Ok(())
			})
			.unwrap();
		let after = panel(messages);
		assert_eq!(after.definitions.len(), 1);
		assert_eq!(after.definitions[0].instance_count, 1);
		assert_eq!(after.instances[0].definition_id, after.definitions[0].definition_id);
		let visible = |editor: &EditorTestUtils| editor.active_document().network_interface.is_visible(&graph_craft::document::NodeId(group), &[]);
		assert!(!visible(&editor));
		editor.handle_message(DocumentMessage::Undo).await;
		assert!(visible(&editor));
		assert_eq!(editor.editor.read_timeline().unwrap().revision, before.document_revision);
		editor.handle_message(DocumentMessage::Redo).await;
		assert!(!visible(&editor));
		assert_eq!(editor.editor.read_timeline().unwrap().revision, after.document_revision);
	}

	#[tokio::test]
	async fn brush_rows_share_one_history_step_and_replay_does_not_reapply_them() {
		let (mut editor, created) = artwork().await;
		let layer = created.refs["art"].parse::<u64>().unwrap();
		let definition = serde_json::from_value(json!({"documentId":created.document_id,"revision":created.revision,
			"operation":{"op":"createDefinition","layerId":created.refs["group"]}}))
		.unwrap();
		let (_, symbol) = editor.editor.edit_symbol(&definition).unwrap();
		editor.eval_graph_until_finished().await.unwrap();
		let definition_id = DefinitionId(symbol.refs["definitionId"].parse().unwrap());
		let rig = json!({
			"joints":[{"id":"hand","parent":"arm"},{"id":"arm"}],
			"slots":[{"id":"cloth","joint":"arm","attachments":{"sleeve":layer,"hidden":null},"deformations":{"sleeve":{"pointCount":3,"skin":{
				"inverseBind":[[1,0,0,1,0,0],[1,0,0,1,0,0]],
				"weights":[[{"joint":0,"weight":1}],[{"joint":0,"weight":1}],[{"joint":0,"weight":1}]]
			}}}}]
		});
		let request = serde_json::from_value(json!({"documentId":symbol.document_id,"revision":symbol.revision,
			"operations":[{"op":"setRig","definitionId":definition_id,"rig":rig}]}))
		.unwrap();
		editor.editor.edit_timeline(&request).unwrap();
		let document_id = editor.editor.active_document().unwrap().0;
		let before = panel(editor.dispatch(AnimationMessage::EnterSymbolEdit {
			document_id,
			path: SymbolEditPath { definition_id, instance_path: vec![] },
		}));
		assert!(before.active_clip.is_none());
		let (owner, rig) = before.authoring_rig().unwrap();
		assert_eq!(owner, definition_id);
		assert_eq!(rig.joints[0].id, "arm");
		assert_eq!(rig.meshes[0].joints[0].0, "hand");
		assert_eq!(rig.slots[0].attachments["sleeve"], Some(layer));
		assert_eq!(rig.slots[0].attachments["hidden"], None);
		assert_eq!(rig.meshes[0].sample_pool, Some(WeightPool::ControlPoint));
		let mut transaction = before.authoring_header().unwrap();
		transaction.request_id = Some("brush-1".into());
		let commit = AuthoringCommit {
			transaction,
			edit: AuthoringEdit::Skin {
				definition_id,
				binding: AttachmentRef {
					slot: "cloth".into(),
					attachment: "sleeve".into(),
				},
				operation: SkinEdit::SetWeights {
					pool: WeightPool::ControlPoint,
					rows: [0, 2]
						.map(|index| WeightRow {
							index,
							influences: vec![Influence { joint: 1, weight: 1. }],
						})
						.into(),
				},
			},
		};
		let original = editor.active_document().animation.clone();
		let (messages, outcome) = editor.editor.commit_skin(&commit).unwrap();
		let after = panel(messages);
		assert_eq!(outcome.revision, after.document_revision);
		assert_ne!(outcome.revision, before.document_revision);
		assert_eq!(after.authoring_rig().unwrap().1.meshes[0].sample.iter().map(|(_, row)| row[0].joint).collect::<Vec<_>>(), [1, 0, 1]);
		let (replay, outcome) = editor.editor.commit_authoring(&commit, |_, _, _| panic!("duplicate")).unwrap();
		assert!(replay.is_empty() && outcome.replayed);
		let edited = editor.active_document().animation.clone();
		editor.handle_message(DocumentMessage::Undo).await;
		assert_eq!(editor.active_document().animation, original);
		editor.handle_message(DocumentMessage::Redo).await;
		assert_eq!(editor.active_document().animation, edited);
	}

	#[tokio::test]
	async fn busy_stale_failed_and_unchanged_edits_never_commit() {
		let mut editor = EditorTestUtils::create();
		editor.dispatch(PortfolioMessage::OpenLegacyDocumentFile {
			document_name: None,
			document_path: None,
			document_serialized_content: include_str!("../../messages/portfolio/document/storage_tests/fixtures/swing.graphite").into(),
		});
		let before = panel(editor.dispatch(AnimationMessage::SubscribeView));
		let mut commit = AuthoringCommit {
			transaction: before.authoring_header().unwrap(),
			edit: AuthoringEdit::Timeline {
				operation: TimelineEdit::CreateMarker {
					clip_id: ClipId(101),
					marker: Marker { name: "起点".into(), time: 0 },
				},
			},
		};
		editor.dispatch(AnimationMessage::SetScrubbing { scrubbing: true });
		assert_eq!(editor.editor.commit_authoring(&commit, |_, _, _| panic!()).unwrap_err().code(), "Busy");
		editor.dispatch(AnimationMessage::SetScrubbing { scrubbing: false });
		commit.transaction.revision.push('!');
		assert_eq!(editor.editor.commit_authoring(&commit, |_, _, _| panic!()).unwrap_err().code(), "StaleDocument");
		commit.transaction = before.authoring_header().unwrap();
		assert!(
			editor
				.editor
				.commit_authoring(&commit, |_, next, _| {
					next.definitions.clear();
					Ok(())
				})
				.is_err()
		);
		assert_eq!(editor.active_document().network_interface.transaction_status(), TransactionStatus::Finished);
		let (_, unchanged) = editor.editor.commit_authoring(&commit, |_, _, _| Ok(())).unwrap();
		assert_eq!(unchanged.revision, before.document_revision);
		assert!(!editor.active_document().can_undo());
		let (messages, _) = editor
			.editor
			.commit_authoring(&commit, |edit, next, _| {
				let AuthoringEdit::Timeline {
					operation: TimelineEdit::CreateMarker { clip_id, marker },
				} = edit
				else {
					panic!()
				};
				next.clips.get_mut(clip_id).unwrap().timeline.markers.push(marker.clone());
				Ok(())
			})
			.unwrap();
		let after = panel(messages);
		assert_eq!(after.clips[0].marker_count, 2);
		assert_eq!(after.active_clip.unwrap().markers[0].source_index, Some(1));
		assert!(
			!editor
				.dispatch(AnimationMessage::SetTick { tick: 12000 })
				.iter()
				.any(|m| matches!(m, FrontendMessage::UpdateAnimationPanel { .. }))
		);
		editor.handle_message(DocumentMessage::Undo).await;
		assert_eq!(editor.editor.read_timeline().unwrap().revision, before.document_revision);
	}
}
