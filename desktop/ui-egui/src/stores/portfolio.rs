use crate::utility_functions::widgets::patch_layout;
use graph_craft::document::NodeId;
use graphite_editor::messages::animation::panel::AnimationPanelState;
use graphite_editor::messages::animation::view::AnimationView;
use graphite_editor::messages::frontend::FrontendMessage;
use graphite_editor::messages::frontend::utility_types::{DocumentInfo, JoinStage};
use graphite_editor::messages::layout::utility_types::layout_widget::{Layout, LayoutTarget, WidgetDiff};
use graphite_editor::messages::portfolio::document::utility_types::misc::DocumentId;
use graphite_editor::messages::portfolio::document::utility_types::nodes::{LayerPanelEntry, LayerStructureEntry};
use graphite_editor::messages::portfolio::ingest::utility_types::IngestAction;
use graphite_editor::messages::portfolio::utility_types::WorkspacePanelLayout;
use graphite_editor::messages::prelude::Message;
use graphite_wasm_wrapper::EditorCommand;
use std::collections::{HashMap, HashSet};

static DEMO_ARTWORK: &[(&str, &[u8])] = &[
	("changing-seasons.graphite", include_bytes!("../../../../demo-artwork/changing-seasons.graphite")),
	("isometric-fountain.graphite", include_bytes!("../../../../demo-artwork/isometric-fountain.graphite")),
	("marbled-mandelbrot.graphite", include_bytes!("../../../../demo-artwork/marbled-mandelbrot.graphite")),
	("painted-dreams.graphite", include_bytes!("../../../../demo-artwork/painted-dreams.graphite")),
	("parametric-dunescape.graphite", include_bytes!("../../../../demo-artwork/parametric-dunescape.graphite")),
	("procedural-string-lights.graphite", include_bytes!("../../../../demo-artwork/procedural-string-lights.graphite")),
	("red-dress.graphite", include_bytes!("../../../../demo-artwork/red-dress.graphite")),
	("valley-of-spires.graphite", include_bytes!("../../../../demo-artwork/valley-of-spires.graphite")),
];

/// Compile at most one snapshot at a time. Intermediate edits are coalesced
/// while the worker is busy. Scrubs and workspace switches reuse the player.
#[derive(Default)]
pub(crate) struct ScenePreview {
	key: Option<(DocumentId, String)>,
	pending: Option<std::sync::mpsc::Receiver<Result<animation_player::Player, String>>>,
	result: Option<Result<animation_player::Player, String>>,
	pub request: Option<crate::UiEvent>,
}

impl ScenePreview {
	pub fn player(&mut self, document_id: DocumentId, revision: &str) -> Option<Result<&animation_player::Player, &str>> {
		if let Some(pending) = &self.pending {
			let result = match pending.try_recv() {
				Ok(result) => result,
				Err(std::sync::mpsc::TryRecvError::Empty) => return None,
				Err(_) => Err("Scene preview stopped unexpectedly.".into()),
			};
			self.pending = None;
			self.result = Some(result);
		}
		if self.key.as_ref().is_none_or(|(doc, rev)| *doc != document_id || rev != revision) {
			let (reply, pending) = std::sync::mpsc::channel();
			self.key = Some((document_id, revision.into()));
			self.result = None;
			self.pending = Some(pending);
			self.request = Some(crate::UiEvent::PreviewScene {
				document_id,
				revision: revision.into(),
				reply,
			});
		}
		self.result.as_ref().map(|result| result.as_ref().map_err(String::as_str))
	}

	#[cfg(test)]
	pub(crate) fn set_settled_for_test(&mut self, document_id: DocumentId, revision: String) {
		self.key = Some((document_id, revision));
		self.pending = None;
		self.result = Some(Err("test-settled".into()));
	}
}

#[derive(Default)]
pub(crate) struct PortfolioStore {
	pub documents: Vec<DocumentInfo>,
	pub animation_views: HashMap<DocumentId, Box<AnimationView>>,
	pub animation_panels: HashMap<DocumentId, Box<AnimationPanelState>>,
	pub export_g2da: Option<DocumentId>,
	pub scene_preview: ScenePreview,
	pub export_sequence: Option<crate::SequenceExportRequest>,
	pub sequence_control: Option<crate::SequenceControl>,
	pub loading_documents: HashSet<DocumentId>,
	pub joining_documents: HashMap<DocumentId, JoinStage>,
	pub active_document_index: usize,
	pub requested_document_id: Option<DocumentId>,
	pub document_to_rename: Option<DocumentId>,
	pub requested_in_frame: Option<u64>,
	pub panel_layout: WorkspacePanelLayout,
	pub layer_cache: HashMap<NodeId, LayerPanelEntry>,
	pub layer_structure: Vec<LayerStructureEntry>,
	pub layer_structure_generation: u64,
	layers_with_details: HashSet<NodeId>,

	pub welcome_screen_buttons_layout: Layout,
	pub inspector_layout: Layout,
	pub data_panel_layout: Layout,
	pub data_panel_context_layout: Layout,
	pub data_panel_path_layout: Layout,
	pub collaboration_panel_layout: Layout,
	pub layers_panel_control_bar_left_layout: Layout,
	pub layers_panel_bottom_bar_left_layout: Layout,
	pub layers_panel_bottom_bar_right_layout: Layout,
}

impl PortfolioStore {
	pub(crate) fn apply(&mut self, message: FrontendMessage) -> Option<FrontendMessage> {
		match message {
			FrontendMessage::UpdateOpenDocumentsList { open_documents, loading_documents } => {
				let active_document_id = self.documents.get(self.active_document_index).map(|document| document.id);
				self.documents = open_documents;
				if self.scene_preview.key.as_ref().is_some_and(|(id, _)| !self.documents.iter().any(|doc| doc.id == *id)) {
					self.scene_preview = ScenePreview::default();
				}
				self.animation_views.retain(|id, _| self.documents.iter().any(|document| document.id == *id));
				self.animation_panels.retain(|id, _| self.documents.iter().any(|document| document.id == *id));
				self.loading_documents = loading_documents.into_iter().collect();

				let clamped = self.active_document_index.min(self.documents.len().saturating_sub(1));
				self.active_document_index = self.documents.iter().position(|document| Some(document.id) == active_document_id).unwrap_or(clamped);
			}
			FrontendMessage::UpdateAnimationView { view } => {
				self.animation_views.insert(view.document_id, view);
			}
			FrontendMessage::UpdateAnimationPanel { state } => {
				// A definition can be bound or unbound without changing the layer tree.
				if self.animation_panels.get(&state.document_id).is_none_or(|old| old.definitions != state.definitions) {
					self.layer_structure_generation += 1;
				}
				self.animation_panels.insert(state.document_id, state);
			}
			FrontendMessage::UpdateAnimationPlayhead { document_id, tick } => {
				if let Some(view) = self.animation_views.get_mut(&document_id) {
					view.tick = tick;
				}
			}
			FrontendMessage::UpdateJoiningDocuments { joining_documents } => {
				self.joining_documents = joining_documents.into_iter().map(|joining| (joining.document_id, joining.stage)).collect();
			}
			FrontendMessage::UpdateActiveDocument { document_id } => {
				self.active_document_index = self.documents.iter().position(|document| document.id == document_id).unwrap_or(0);
				self.requested_document_id = None;
				self.requested_in_frame = None;
			}
			FrontendMessage::TriggerDocumentTabRename { document_id } => self.document_to_rename = Some(document_id),
			FrontendMessage::UpdateWorkspacePanelLayout { panel_layout } => self.panel_layout = panel_layout,
			FrontendMessage::UpdateDocumentLayerStructure { layer_structure } if self.layer_structure != layer_structure => {
				self.layer_structure = layer_structure;
				self.layer_structure_generation += 1;
			}
			FrontendMessage::UpdateDocumentLayerDetails { data } if self.layers_with_details.contains(&data.id) => {
				self.layer_cache.insert(data.id, data);
			}
			FrontendMessage::UpdateDocumentLayerStructure { .. } | FrontendMessage::UpdateDocumentLayerDetails { .. } => {}
			message => return Some(message),
		}
		None
	}

	pub(crate) fn retain_layer_details(&mut self, layers: HashSet<NodeId>, other_document: bool) {
		self.layer_cache.retain(|id, _| !other_document && layers.contains(id));
		self.layers_with_details = layers;
	}

	pub(crate) fn apply_layout(&mut self, target: LayoutTarget, diff: Vec<WidgetDiff>) -> Result<(), Vec<WidgetDiff>> {
		let layout = match target {
			LayoutTarget::WelcomeScreenButtons => &mut self.welcome_screen_buttons_layout,
			LayoutTarget::Inspector => &mut self.inspector_layout,
			LayoutTarget::DataPanel => &mut self.data_panel_layout,
			LayoutTarget::DataPanelContext => &mut self.data_panel_context_layout,
			LayoutTarget::DataPanelPath => &mut self.data_panel_path_layout,
			LayoutTarget::CollaborationPanel => &mut self.collaboration_panel_layout,
			LayoutTarget::LayersPanelControlLeftBar => &mut self.layers_panel_control_bar_left_layout,
			LayoutTarget::LayersPanelBottomLeftBar => &mut self.layers_panel_bottom_bar_left_layout,
			LayoutTarget::LayersPanelBottomRightBar => &mut self.layers_panel_bottom_bar_right_layout,
			_ => return Err(diff),
		};
		patch_layout(layout, diff);
		Ok(())
	}
}

pub(crate) fn handle_message(message: FrontendMessage, commands: &mut Vec<Message>) -> Option<FrontendMessage> {
	match message {
		FrontendMessage::TriggerFetchAndOpenDocument { filename, .. } => {
			let Some((_, data)) = DEMO_ARTWORK.iter().find(|(name, _)| *name == filename) else {
				commands.push(
					EditorCommand::ErrorDialog {
						title: "Failed to open document".to_string(),
						description: format!("The demo artwork \"{filename}\" isn't part of this build."),
					}
					.into(),
				);
				return None;
			};
			commands.push(
				EditorCommand::IngestPicked {
					name: filename,
					mime_type: String::new(),
					data: data.to_vec(),
					action: IngestAction::OpenUnique,
				}
				.into(),
			);
		}
		message => return Some(message),
	}
	None
}

#[cfg(test)]
mod tests {
	use super::*;
	use graphite_editor::messages::frontend::utility_types::JoiningDocument;

	fn document(id: u64) -> DocumentInfo {
		DocumentInfo {
			id: DocumentId(id),
			name: String::new(),
			path: None,
			is_saved: true,
			session: None,
			session_token: None,
		}
	}

	fn listed(portfolio: &mut PortfolioStore, ids: &[u64]) -> usize {
		let open_documents = ids.iter().copied().map(document).collect();
		portfolio.apply(FrontendMessage::UpdateOpenDocumentsList {
			open_documents,
			loading_documents: Vec::new(),
		});
		portfolio.active_document_index
	}

	#[test]
	fn animation_messages_update_only_the_addressed_tab_and_keep_its_visible_rows() {
		use graphite_editor::messages::animation::view::{AnimationViewOptions, TrackSummary};
		let mut store = PortfolioStore::default();
		listed(&mut store, &[1, 2]);
		let round_trip = |message: FrontendMessage| serde_json::from_value(serde_json::to_value(message).unwrap()).unwrap();
		for id in [1, 2] {
			let view = AnimationView {
				document_id: DocumentId(id),
				timebase: Default::default(),
				tick: 0,
				options: AnimationViewOptions {
					first_track: 1,
					track_count: 1,
					..Default::default()
				},
				total_tracks: 20,
				tracks: vec![TrackSummary::Markers { count: 3 }],
			};
			assert!(store.apply(round_trip(FrontendMessage::UpdateAnimationView { view: Box::new(view) })).is_none());
		}
		let rows = store.animation_views[&DocumentId(2)].tracks.as_ptr();
		store.apply(FrontendMessage::UpdateActiveDocument { document_id: DocumentId(2) });
		store.apply(round_trip(FrontendMessage::UpdateAnimationPlayhead {
			document_id: DocumentId(2),
			tick: u64::MAX,
		}));
		let view = &store.animation_views[&DocumentId(2)];
		assert_eq!(view.tracks.as_ptr(), rows);
		assert_eq!(view.tick, u64::MAX);
		assert_eq!(store.animation_views[&DocumentId(1)].tick, 0);
		listed(&mut store, &[1]);
		assert!(!store.animation_views.contains_key(&DocumentId(2)));
	}

	#[test]
	fn animation_panel_state_tracks_tabs_independently_and_cleans_up_on_close() {
		let mut store = PortfolioStore::default();
		listed(&mut store, &[1, 2]);
		let round_trip = |message: FrontendMessage| serde_json::from_value(serde_json::to_value(message).unwrap()).unwrap();
		for id in [1, 2] {
			let state = AnimationPanelState {
				document_id: DocumentId(id),
				document_revision: String::new(),
				playing: id == 2,
				looping: true,
				timebase: Default::default(),
				active_clip: None,
				unclipped_rig: None,
				rig_canvas: None,
				skin_canvas: None,
				clips: Vec::new(),
				definitions: Vec::new(),
				instances: Vec::new(),
				editing: None,
			};
			assert!(store.apply(round_trip(FrontendMessage::UpdateAnimationPanel { state: Box::new(state) })).is_none());
		}
		assert!(!store.animation_panels[&DocumentId(1)].playing);
		assert!(store.animation_panels[&DocumentId(2)].playing);
		listed(&mut store, &[1]);
		assert!(store.animation_panels.contains_key(&DocumentId(1)));
		assert!(!store.animation_panels.contains_key(&DocumentId(2)));
	}

	#[test]
	fn authoring_fields_are_optional_and_playhead_updates_keep_the_binding_snapshot() {
		let state = crate::components::panels::timeline::swing_panel();
		let id = state.document_id;
		let mut legacy = serde_json::to_value(&state).unwrap();
		legacy.as_object_mut().unwrap().remove("documentRevision");
		legacy["activeClip"]["rig"].as_object_mut().unwrap().remove("slots");
		legacy["activeClip"]["markers"][0].as_object_mut().unwrap().remove("sourceIndex");
		for clip in legacy["clips"].as_array_mut().unwrap() {
			clip.as_object_mut().unwrap().remove("markerCount");
			clip.as_object_mut().unwrap().remove("exposureCount");
		}
		let legacy: AnimationPanelState = serde_json::from_value(legacy).unwrap();
		assert!(legacy.authoring_header().is_none());
		assert_eq!(legacy.active_clip.unwrap().markers[0].source_index, None);

		let mut store = PortfolioStore::default();
		let state: Box<AnimationPanelState> = serde_json::from_value(serde_json::to_value(state).unwrap()).unwrap();
		let rig = state.active_clip.as_ref().unwrap().rig.clone();
		store.apply(FrontendMessage::UpdateAnimationPanel { state });
		store.apply(FrontendMessage::UpdateAnimationPlayhead { document_id: id, tick: 12_000 });
		let panel = &store.animation_panels[&id];
		assert_eq!(panel.authoring_header().unwrap().revision, "rev-1");
		assert_eq!(panel.authoring_rig().unwrap().1.slots[0].attachments["sleeve"], None);
		let clip = panel.active_clip.as_ref().unwrap();
		assert!(std::sync::Arc::ptr_eq(&rig, &clip.rig));
		assert_eq!(panel.clips[0].exposure_count, clip.slots[0].exposures.len());
		assert_eq!(panel.clips[0].marker_count, clip.markers.len());
		assert_eq!(clip.markers[0].source_index, Some(0));
	}

	#[test]
	fn the_editor_naming_the_active_document_ends_the_request() {
		let mut portfolio = PortfolioStore {
			documents: vec![document(1), document(2)],
			requested_document_id: Some(DocumentId(2)),
			requested_in_frame: Some(0),
			..Default::default()
		};
		portfolio.apply(FrontendMessage::UpdateActiveDocument { document_id: DocumentId(2) });
		assert_eq!((portfolio.requested_document_id, portfolio.requested_in_frame), (None, None));
	}

	#[test]
	fn the_active_tab_follows_its_document_to_its_new_place_in_the_list() {
		let mut portfolio = PortfolioStore {
			documents: vec![document(1), document(2), document(3)],
			active_document_index: 1,
			..Default::default()
		};
		assert_eq!(listed(&mut portfolio, &[2, 3]), 0, "the one before it closed");
		assert_eq!(listed(&mut portfolio, &[3, 2]), 1, "moved behind another");
	}

	#[test]
	fn the_active_tab_stays_within_the_list_when_its_document_is_gone() {
		let mut portfolio = PortfolioStore {
			documents: vec![document(1), document(2), document(3)],
			active_document_index: 2,
			..Default::default()
		};
		assert_eq!(listed(&mut portfolio, &[1, 2]), 1, "the last one closed");
		assert_eq!(listed(&mut portfolio, &[]), 0, "all closed");
	}

	#[test]
	fn a_document_stops_loading_or_joining_once_it_is_no_longer_listed_as_such() {
		let mut portfolio = PortfolioStore::default();
		let mut update = |loading_documents: Vec<DocumentId>, joining_documents: Vec<JoiningDocument>| {
			portfolio.apply(FrontendMessage::UpdateOpenDocumentsList {
				open_documents: vec![document(1), document(2)],
				loading_documents,
			});
			portfolio.apply(FrontendMessage::UpdateJoiningDocuments { joining_documents });
			(portfolio.loading_documents.contains(&DocumentId(1)), portfolio.joining_documents.get(&DocumentId(2)).copied())
		};
		let building = JoiningDocument {
			document_id: DocumentId(2),
			stage: JoinStage::Building,
		};
		assert_eq!(update(vec![DocumentId(1)], vec![building]), (true, Some(JoinStage::Building)));
		assert_eq!(update(Vec::new(), Vec::new()), (false, None));
	}
}

impl PortfolioStore {
	pub fn exporting(&self) -> bool {
		self.sequence_control.as_ref().is_some_and(|c| !c.snapshot().state.finished())
	}

	pub fn take_sequence(&mut self) -> Option<crate::UiEvent> {
		let request = self.export_sequence.take()?;
		if self.exporting() {
			return None;
		}
		let control = crate::SequenceControl::default();
		self.sequence_control = Some(control.clone());
		Some(crate::UiEvent::ExportSequence(request, control))
	}
}
