use std::ops::Range;
use std::time::Duration;

use document_format::animation::{Tick, TimeError, Timebase};

use crate::messages::prelude::*;

use super::TimingInformation;
use super::contract::{CurveEditorMessage, RigGizmoDelta, RigGizmoHandle, RigGizmoMessage};
use super::panel::AnimationPanelState;
use super::view::{AnimationView, AnimationViewOptions, InstanceEdit, SymbolEditPath};
use crate::messages::portfolio::document::utility_types::misc::PTZ;
use document_format::animation::{ClipId, InstanceId};
use graph_craft::document::NodeId;

#[derive(PartialEq, Eq, Clone, Copy, Default, Debug, serde::Serialize, serde::Deserialize)]
pub enum AnimationTimeMode {
	#[default]
	TimeBased,
	FrameBased,
}

/// Snapshot of a document's playback position in raw document ticks.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct PlaybackPosition {
	/// Exact cumulative integer tick (used for frame jumps, `[start, end)` exposure checks, and `u64` marker queries).
	pub tick: u64,
	/// Sub-tick remainder in `[0.0, 1.0)` preserved during real-time playback for continuous `f64` curve sampling.
	pub sub_tick: f64,
}

impl PlaybackPosition {
	pub const ZERO: Self = Self { tick: 0, sub_tick: 0. };

	pub const fn exact(tick: u64) -> Self {
		Self { tick, sub_tick: 0. }
	}

	/// Continuous curve sampling coordinate in ticks, preserving sub-tick precision.
	pub fn sample_tick(self) -> f64 {
		self.tick as f64 + self.sub_tick
	}

	/// Half-open `[start, end)` exposure membership using raw integer ticks (never derived `Duration`).
	pub fn in_exposure(self, exposure: &Range<Tick>) -> bool {
		self.tick >= u64::from(exposure.start) && self.tick < u64::from(exposure.end)
	}

	/// Zero-based authoring frame index containing `self.tick`.
	pub fn frame(self, timebase: Timebase) -> u64 {
		self.tick / u64::from(timebase.ticks_per_frame())
	}

	/// Checked conversion to G2DA `u32` tick before asset export.
	pub fn to_g2da_tick(self) -> Result<Tick, TimeError> {
		Tick::try_from(self.tick).map_err(|_| TimeError::OutOfRange(self.tick))
	}

	/// Derive `Duration` only when bridging to the existing `TimingInformation` render interface.
	pub fn to_duration(self, timebase: Timebase) -> Duration {
		let ticks_per_second = u64::from(timebase.ticks_per_second());
		let whole_secs = self.tick / ticks_per_second;
		let rem_ticks = (self.tick % ticks_per_second) as f64 + self.sub_tick;
		let nanos = (rem_ticks * 1_000_000_000. / ticks_per_second as f64).round() as u64;
		let extra_secs = nanos / 1_000_000_000;
		let subsec_nanos = (nanos % 1_000_000_000) as u32;
		Duration::new(whole_secs.saturating_add(extra_secs), subsec_nanos)
	}
}

fn advance_position(anchor: PlaybackPosition, delta_ticks: f64) -> PlaybackPosition {
	if !delta_ticks.is_finite() || delta_ticks <= 0. {
		return anchor;
	}
	let total_sub = anchor.sub_tick + delta_ticks;
	let whole = total_sub.floor();
	let advance = if whole >= u64::MAX as f64 { u64::MAX } else { whole as u64 };
	let tick = anchor.tick.saturating_add(advance);
	let mut sub_tick = total_sub - whole;
	if sub_tick >= 1. {
		return PlaybackPosition {
			tick: tick.saturating_add(1),
			sub_tick: 0.,
		};
	}
	if sub_tick < 0. {
		sub_tick = 0.;
	}
	PlaybackPosition { tick, sub_tick }
}

#[derive(Default, Debug, Clone, Copy, PartialEq)]
enum AnimationState {
	#[default]
	Stopped,
	Playing {
		anchor_timestamp_ms: f64,
		anchor: PlaybackPosition,
	},
	Paused,
}

/// The animation playback of one document, so playing one document leaves the others as they were.
#[derive(Default, Debug, Clone, Copy, PartialEq)]
struct Playback {
	/// Used to re-send the UI on the next frame after playback starts
	live_preview_recently_zero: bool,
	play_once: bool,
	position: PlaybackPosition,
	animation_state: AnimationState,
}

impl Playback {
	fn position_at(&self, timestamp_ms: f64, timebase: Timebase, mode: AnimationTimeMode) -> PlaybackPosition {
		match (self.animation_state, mode) {
			(AnimationState::Playing { anchor_timestamp_ms, anchor }, AnimationTimeMode::TimeBased) => {
				let elapsed_ms = (timestamp_ms - anchor_timestamp_ms).max(0.);
				let delta_ticks = elapsed_ms * f64::from(timebase.ticks_per_second()) / 1000.;
				advance_position(anchor, delta_ticks)
			}
			_ => self.position,
		}
	}

	fn seek(&mut self, position: PlaybackPosition, timestamp_ms: f64) {
		self.position = position;
		if let AnimationState::Playing { .. } = self.animation_state {
			self.animation_state = AnimationState::Playing {
				anchor_timestamp_ms: timestamp_ms,
				anchor: position,
			};
		}
	}

	fn is_playing(&self) -> bool {
		matches!(self.animation_state, AnimationState::Playing { .. })
	}
}

fn format_timebase_error(error: TimeError) -> String {
	match error {
		TimeError::Inexact { ticks_per_second: _, p, q } => {
			format!("{error}. Choose a compatible ticksPerSecond where ticksPerSecond * {q} is divisible by {p}.")
		}
		other => other.to_string(),
	}
}

#[derive(ExtractField)]
pub struct AnimationMessageContext<'a> {
	pub portfolio: &'a PortfolioMessageHandler,
}

#[derive(Debug, Clone, PartialEq)]
struct ActiveRigDrag {
	document_id: DocumentId,
	gesture_id: Option<u64>,
	baseline_revision: String,
	baseline_animation: document_format::animation::Animation,
	instance_path: Vec<InstanceId>,
	clip_id: ClipId,
	tick: Tick,
	handle: RigGizmoHandle,
}

#[derive(Debug, Clone, PartialEq)]
struct SymbolBookmark {
	path: Option<SymbolEditPath>,
	clip: Option<ClipId>,
	ptz: PTZ,
	selection: Vec<NodeId>,
}

#[derive(Default, Debug, Clone, PartialEq, ExtractField)]
pub struct AnimationMessageHandler {
	timestamp: f64,
	animation_time_mode: AnimationTimeMode,
	/// The playback of each document that has been played, seeked, or restarted, while every other document is stopped at tick 0.
	playbacks: HashMap<DocumentId, Playback>,
	/// Documents whose timeline playhead is actively being scrubbed by the user.
	scrubbing: HashSet<DocumentId>,
	pub(crate) view_subscribed: bool,
	view_options: HashMap<DocumentId, AnimationViewOptions>,
	symbol_parents: HashMap<DocumentId, Vec<SymbolBookmark>>,
	last_view: Option<AnimationView>,
	last_panel: Option<AnimationPanelState>,
	/// Pre-preview `(document_id, committed_revision, baseline_animation)` held while dragging a curve handle/keyframe.
	curve_preview_baseline: Option<(DocumentId, String, document_format::animation::Animation)>,
	/// Active viewport rig/IK gizmo drag session (blocks concurrent MCP writes with `Busy` and holds baseline for preview/commit/cancel).
	rig_drag: Option<ActiveRigDrag>,
	/// View-only hovered rig/IK gizmo handle for viewport overlay emphasis.
	rig_gizmo_hover: Option<(DocumentId, Vec<InstanceId>, RigGizmoHandle)>,
}
impl AnimationMessageHandler {
	fn refresh_view(&mut self, portfolio: &PortfolioMessageHandler, responses: &mut VecDeque<Message>) {
		if !self.view_subscribed {
			return;
		}
		self.symbol_parents.retain(|id, _| portfolio.documents.contains_key(id));
		self.view_options.retain(|id, _| portfolio.documents.contains_key(id));
		self.scrubbing.retain(|id| portfolio.documents.contains_key(id));
		let Some(id) = portfolio.active_document_id.filter(|id| portfolio.documents.contains_key(id)) else {
			self.last_view = None;
			self.last_panel = None;
			self.scrubbing.clear();
			self.curve_preview_baseline = None;
			self.rig_drag = None;
			self.rig_gizmo_hover = None;
			return;
		};
		if self.last_view.as_ref().is_some_and(|prev| prev.document_id != id) {
			self.scrubbing.clear();
			self.curve_preview_baseline = None;
			self.rig_drag = None;
			self.rig_gizmo_hover = None;
		}
		let document = &portfolio.documents[&id];
		let animation = &document.animation;
		let document_revision = match (&self.curve_preview_baseline, &self.rig_drag) {
			(Some((preview_doc, baseline_rev, _)), _) if *preview_doc == id => baseline_rev.clone(),
			(_, Some(drag)) if drag.document_id == id => drag.baseline_revision.clone(),
			_ => document.current_hash().to_string(),
		};
		let tick = self.playback_position(Some(id), animation.timebase).tick;
		let options = self.view_options.get(&id).cloned().unwrap_or_default();
		let view = AnimationView::new(id, animation, tick, options);
		let active_clip = view.options.clip_id;
		let editing = view.options.editing.clone();
		if self.last_view.as_ref() != Some(&view) {
			self.last_view = Some(view.clone());
			responses.add(FrontendMessage::UpdateAnimationView { view: Box::new(view) });
			responses.add(OverlaysMessage::Draw);
		}
		let mut panel = AnimationPanelState::new(id, document_revision, animation, self.is_playing(Some(id)), active_clip, editing);
		panel.looping = !self.playback(Some(id)).play_once;
		for instance in &mut panel.instances {
			if let Some(layer) = instance.layer_id {
				let name = document.network_interface.display_name(&NodeId(layer), &[]);
				if name != instance.definition_name {
					instance.alias = name;
				}
			}
		}
		if self.last_panel.as_ref() != Some(&panel) {
			self.last_panel = Some(panel.clone());
			responses.add(FrontendMessage::UpdateAnimationPanel { state: Box::new(panel) });
		}
	}

	/// Save only actual ancestors. Jumping directly into a deep placement still
	/// permits walking up its path, with the original scene saved until exit.
	fn navigate_symbol(&mut self, portfolio: &PortfolioMessageHandler, document_id: DocumentId, next: Option<SymbolEditPath>, responses: &mut VecDeque<Message>) {
		let Some(doc) = portfolio.active_document().filter(|_| portfolio.active_document_id == Some(document_id)) else {
			return;
		};
		let view = self.view_options.entry(document_id).or_default();
		if next == view.editing || next.as_ref().is_some_and(|path| !path.valid(&doc.animation)) {
			return;
		}
		let parents = self.symbol_parents.entry(document_id).or_default();
		let mut restore = None;
		if let Some(index) = parents.iter().position(|bookmark| bookmark.path == next) {
			restore = Some(parents.remove(index));
			parents.truncate(index);
		} else if let Some(path) = &next {
			let ancestor = |entry: &SymbolEditPath| !entry.instance_path.is_empty() && (path.instance_path.is_empty() || path.instance_path.starts_with(&entry.instance_path));
			parents.retain(|bookmark| bookmark.path.as_ref().is_none_or(ancestor));
			if view.editing.as_ref().is_none_or(ancestor) {
				parents.push(SymbolBookmark {
					path: view.editing.clone(),
					clip: view.clip_id,
					ptz: doc.document_ptz,
					selection: doc.network_interface.selected_nodes().selected_nodes().copied().collect(),
				});
			}
		} else {
			parents.clear();
		}
		let layer = next.as_ref().and_then(|path| doc.animation.definitions[&path.definition_id].layer_id);
		// A definition can have several clips. Follow the placement's actual clip mapping.
		view.clip_id = if let Some(bookmark) = &restore {
			bookmark.clip
		} else {
			next.as_ref().and_then(|path| {
				let (root, children) = path.instance_path.split_first()?;
				let clip = doc.animation.instances.get(root)?.clip_id?;
				children.iter().try_fold(clip, |clip, child| {
					doc.animation
						.clips
						.get(&clip)?
						.timeline
						.children
						.iter()
						.find(|mapping| mapping.instance == *child)
						.map(|mapping| mapping.clip)
				})
			})
		};
		view.editing = next;
		self.view_subscribed = true;
		self.refresh_view(portfolio, responses);
		if let Some(bookmark) = restore {
			responses.add(DocumentMessage::RestoreSymbolView {
				ptz: bookmark.ptz,
				selection: bookmark.selection,
			});
		} else if let Some(layer) = layer {
			responses.add(NodeGraphMessage::SelectedNodesSet { nodes: vec![NodeId(layer)] });
		}
	}

	fn handle_curve_edit(&mut self, portfolio: &PortfolioMessageHandler, message: CurveEditorMessage, responses: &mut VecDeque<Message>) {
		if let Err(error) = message.validate() {
			responses.add(DialogMessage::DisplayDialogError {
				title: "Edit Animation Curve Failed".into(),
				description: error,
			});
			return;
		}
		let Some(active_id) = portfolio.active_document_id.filter(|id| portfolio.documents.contains_key(id)) else {
			return;
		};
		let document = &portfolio.documents[&active_id];

		match message {
			CurveEditorMessage::Preview(preview) => {
				if preview.document_id != active_id {
					return;
				}
				if self.curve_preview_baseline.as_ref().is_none_or(|(doc_id, _, _)| *doc_id != active_id) {
					self.curve_preview_baseline = Some((active_id, document.current_hash().to_string(), document.animation.clone()));
				}
				let Some((_, _, baseline)) = self.curve_preview_baseline.as_ref() else { return };
				let mut next = baseline.clone();
				if crate::selection::timeline::apply_curve_operations(&mut next, preview.clip_id, &preview.target, &[preview.operation]).is_ok()
					&& next.attribute_delta().is_ok()
				{
					responses.add(DocumentMessage::SetAnimationPreview { animation: Box::new(next) });
				}
			}
			CurveEditorMessage::CancelPreview { document_id } => {
				if self.curve_preview_baseline.as_ref().is_some_and(|(doc_id, _, _)| *doc_id == document_id)
					&& let Some((_, _, baseline)) = self.curve_preview_baseline.take()
				{
					responses.add(DocumentMessage::SetAnimationPreview { animation: Box::new(baseline) });
				}
			}
			CurveEditorMessage::Commit(commit) => {
				if commit.transaction.document_id != active_id.0.to_string() {
					return;
				}
				let (baseline_rev, baseline, had_preview) = match self.curve_preview_baseline.take() {
					Some((doc_id, rev, anim)) if doc_id == active_id => (rev, anim, true),
					_ => (document.current_hash().to_string(), document.animation.clone(), false),
				};
				if commit.transaction.revision != baseline_rev {
					if had_preview {
						responses.add(DocumentMessage::SetAnimationPreview { animation: Box::new(baseline) });
					}
					responses.add(DialogMessage::DisplayDialogError {
						title: "Edit Animation Curve Failed".into(),
						description: "StaleDocument: animation changed before curve commit".into(),
					});
					return;
				}
				let mut next = baseline.clone();
				if let Err(error) = crate::selection::timeline::apply_curve_operations(&mut next, commit.clip_id, &commit.target, &commit.operations) {
					if had_preview {
						responses.add(DocumentMessage::SetAnimationPreview { animation: Box::new(baseline) });
					}
					responses.add(DialogMessage::DisplayDialogError {
						title: "Edit Animation Curve Failed".into(),
						description: error.to_string(),
					});
					return;
				}
				match crate::selection::timeline::prepare_animation_delta_from(document, &baseline, &next) {
					Ok(Some(delta)) => {
						responses.add(DocumentMessage::CommitDocumentAttributes {
							deltas: vec![delta],
							action: "Edit Animation Curve".into(),
						});
						responses.add(PortfolioMessage::SubmitActiveGraphRender);
						responses.add(OverlaysMessage::Draw);
					}
					Ok(None) => {
						if had_preview && document.animation != baseline {
							responses.add(DocumentMessage::SetAnimationPreview { animation: Box::new(baseline) });
						}
					}
					Err(error) => {
						if had_preview {
							responses.add(DocumentMessage::SetAnimationPreview { animation: Box::new(baseline) });
						}
						responses.add(DialogMessage::DisplayDialogError {
							title: "Edit Animation Curve Failed".into(),
							description: error.to_string(),
						});
					}
				}
			}
		}
	}

	fn handle_rig_gizmo(&mut self, portfolio: &PortfolioMessageHandler, message: RigGizmoMessage, responses: &mut VecDeque<Message>) {
		if let Err(error) = message.validate() {
			responses.add(DialogMessage::DisplayDialogError {
				title: "Rig Gizmo Edit Failed".into(),
				description: error,
			});
			return;
		}
		let Some(active_id) = portfolio.active_document_id.filter(|id| portfolio.documents.contains_key(id)) else {
			return;
		};
		let document = &portfolio.documents[&active_id];

		match message {
			RigGizmoMessage::BeginDrag {
				document_id,
				instance_path,
				clip_id,
				tick,
				handle,
			} => {
				if document_id != active_id {
					return;
				}
				self.rig_drag = Some(ActiveRigDrag {
					document_id,
					gesture_id: None,
					baseline_revision: document.current_hash().to_string(),
					baseline_animation: document.animation.clone(),
					instance_path,
					clip_id,
					tick,
					handle,
				});
				responses.add(OverlaysMessage::Draw);
			}
			RigGizmoMessage::UpdatePreview(preview) => {
				if preview.document_id != active_id {
					return;
				}
				let handle = match &preview.delta {
					RigGizmoDelta::JointRotation { joint_id, .. } => RigGizmoHandle::JointRotation { joint_id: joint_id.clone() },
					RigGizmoDelta::TwoBoneIkTarget { tip_joint_id, .. } => RigGizmoHandle::TwoBoneIkTarget { tip_joint_id: tip_joint_id.clone() },
				};
				if self.rig_drag.as_ref().is_none_or(|drag| drag.document_id != active_id) {
					self.rig_drag = Some(ActiveRigDrag {
						document_id: active_id,
						gesture_id: None,
						baseline_revision: document.current_hash().to_string(),
						baseline_animation: document.animation.clone(),
						instance_path: preview.instance_path.clone(),
						clip_id: preview.clip_id,
						tick: preview.tick,
						handle,
					});
				}
				let Some(drag) = self.rig_drag.as_ref() else { return };
				let mut next = drag.baseline_animation.clone();
				if crate::selection::timeline::apply_rig_gizmo_delta(
					&mut next,
					&document.network_interface,
					&preview.instance_path,
					preview.clip_id,
					preview.tick,
					&preview.delta,
					true,
				)
				.is_ok() && next.attribute_delta().is_ok()
				{
					responses.add(DocumentMessage::SetAnimationPreview { animation: Box::new(next) });
				}
			}
			RigGizmoMessage::CancelDrag { document_id } => {
				if self.rig_drag.as_ref().is_some_and(|drag| drag.document_id == document_id)
					&& let Some(drag) = self.rig_drag.take()
				{
					responses.add(DocumentMessage::SetAnimationPreview {
						animation: Box::new(drag.baseline_animation),
					});
					responses.add(OverlaysMessage::Draw);
				}
			}
			RigGizmoMessage::Commit(commit) => {
				if commit.transaction.document_id != active_id.0.to_string() {
					return;
				}
				let (baseline_rev, baseline, had_preview) = match self.rig_drag.take() {
					Some(drag) if drag.document_id == active_id => (drag.baseline_revision, drag.baseline_animation, true),
					_ => (document.current_hash().to_string(), document.animation.clone(), false),
				};
				if commit.transaction.revision != baseline_rev {
					if had_preview {
						responses.add(DocumentMessage::SetAnimationPreview { animation: Box::new(baseline) });
					}
					responses.add(DialogMessage::DisplayDialogError {
						title: "Rig Gizmo Edit Failed".into(),
						description: "StaleDocument: animation changed before rig gizmo commit".into(),
					});
					return;
				}
				let mut next = baseline.clone();
				if let Err(error) = crate::selection::timeline::apply_rig_gizmo_delta(
					&mut next,
					&document.network_interface,
					&commit.instance_path,
					commit.clip_id,
					commit.tick,
					&commit.delta,
					commit.record_keyframe,
				) {
					if had_preview {
						responses.add(DocumentMessage::SetAnimationPreview { animation: Box::new(baseline) });
					}
					responses.add(DialogMessage::DisplayDialogError {
						title: "Rig Gizmo Edit Failed".into(),
						description: error.to_string(),
					});
					return;
				}
				match crate::selection::timeline::prepare_animation_delta_from(document, &baseline, &next) {
					Ok(Some(delta)) => {
						responses.add(DocumentMessage::CommitDocumentAttributes {
							deltas: vec![delta],
							action: "Pose Rig Gizmo".into(),
						});
						responses.add(PortfolioMessage::SubmitActiveGraphRender);
						responses.add(OverlaysMessage::Draw);
					}
					Ok(None) => {
						if had_preview && document.animation != baseline {
							responses.add(DocumentMessage::SetAnimationPreview { animation: Box::new(baseline) });
						}
						responses.add(OverlaysMessage::Draw);
					}
					Err(error) => {
						if had_preview {
							responses.add(DocumentMessage::SetAnimationPreview { animation: Box::new(baseline) });
						}
						responses.add(DialogMessage::DisplayDialogError {
							title: "Rig Gizmo Edit Failed".into(),
							description: error.to_string(),
						});
					}
				}
			}
		}
	}

	fn commit_animation_edit(
		&self,
		portfolio: &PortfolioMessageHandler,
		responses: &mut VecDeque<Message>,
		action: &str,
		mutate: impl FnOnce(&mut document_format::animation::Animation) -> Result<(), crate::selection::timeline::Error>,
	) {
		let Some(document) = portfolio.active_document() else { return };
		let mut next = document.animation.clone();
		if let Err(error) = mutate(&mut next) {
			responses.add(DialogMessage::DisplayDialogError {
				title: format!("{action} Failed"),
				description: error.to_string(),
			});
			return;
		}
		match crate::selection::timeline::prepare_animation_delta(document, &next) {
			Ok(Some(delta)) => {
				responses.add(DocumentMessage::CommitDocumentAttributes {
					deltas: vec![delta],
					action: action.to_string(),
				});
				responses.add(PortfolioMessage::SubmitActiveGraphRender);
			}
			Ok(None) => {}
			Err(error) => {
				responses.add(DialogMessage::DisplayDialogError {
					title: format!("{action} Failed"),
					description: error.to_string(),
				});
			}
		}
	}

	fn redraw_at_new_time(portfolio: &PortfolioMessageHandler, responses: &mut VecDeque<Message>) {
		let reusable = portfolio
			.active_document_id
			.zip(portfolio.active_document())
			.is_some_and(|(id, document)| portfolio.executor.can_reuse_artwork_at_new_time(id, document));
		if !reusable {
			responses.add(PortfolioMessage::SubmitActiveGraphRender);
		}
		responses.add(OverlaysMessage::Draw);
	}

	fn push_playhead(&mut self, portfolio: &PortfolioMessageHandler, responses: &mut VecDeque<Message>) {
		let Some(view) = &mut self.last_view else { return };
		let id = view.document_id;
		if portfolio.active_document_id != Some(id) {
			return;
		}
		let playback = self.playbacks.get(&id).copied().unwrap_or_default();
		let tick = playback.position_at(self.timestamp, view.timebase, self.animation_time_mode).tick;
		if view.tick != tick {
			view.tick = tick;
			responses.add(FrontendMessage::UpdateAnimationPlayhead { document_id: id, tick });
		}
	}

	pub fn playback_position(&self, document_id: Option<DocumentId>, timebase: Timebase) -> PlaybackPosition {
		self.playback(document_id).position_at(self.timestamp, timebase, self.animation_time_mode)
	}

	pub(crate) fn timing_information(&self, document_id: Option<DocumentId>, timebase: Timebase) -> TimingInformation {
		let position = self.playback_position(document_id, timebase);
		TimingInformation {
			time: self.timestamp,
			animation_time: position.to_duration(timebase),
		}
	}

	pub fn is_playing(&self, document_id: Option<DocumentId>) -> bool {
		self.playback(document_id).is_playing()
	}

	pub fn is_scrubbing(&self, document_id: Option<DocumentId>) -> bool {
		document_id.is_some_and(|id| self.scrubbing.contains(&id))
	}

	pub fn is_rig_dragging(&self, document_id: Option<DocumentId>) -> bool {
		document_id.is_some_and(|id| self.rig_drag.as_ref().is_some_and(|drag| drag.document_id == id))
	}

	pub(crate) fn is_previewing_curve(&self, document_id: DocumentId) -> bool {
		self.curve_preview_baseline.as_ref().is_some_and(|(id, _, _)| *id == document_id)
	}

	pub(crate) fn rig_gizmo_active(&self, document_id: DocumentId) -> Option<(&[InstanceId], &RigGizmoHandle)> {
		self.rig_drag
			.as_ref()
			.filter(|drag| drag.document_id == document_id)
			.map(|drag| (drag.instance_path.as_slice(), &drag.handle))
	}

	pub(crate) fn rig_gizmo_hovered(&self, document_id: DocumentId) -> Option<(&[InstanceId], &RigGizmoHandle)> {
		self.rig_gizmo_hover
			.as_ref()
			.filter(|(doc_id, _, _)| *doc_id == document_id)
			.map(|(_, path, handle)| (path.as_slice(), handle))
	}

	pub fn animation_time_mode(&self) -> AnimationTimeMode {
		self.animation_time_mode
	}

	pub fn view_options(&self, document_id: DocumentId) -> AnimationViewOptions {
		self.view_options.get(&document_id).cloned().unwrap_or_default()
	}

	fn playback(&self, document_id: Option<DocumentId>) -> Playback {
		document_id.and_then(|document_id| self.playbacks.get(&document_id)).copied().unwrap_or_default()
	}

	fn preview_duration(&self, portfolio: &PortfolioMessageHandler) -> Option<u64> {
		let id = portfolio.active_document_id?;
		let animation = &portfolio.documents.get(&id)?.animation;
		let clip = match self.last_view.as_ref().filter(|view| view.document_id == id) {
			Some(view) => view.options.clip_id?,
			None => AnimationView::resolve_clip(animation, &self.view_options(id))?,
		};
		Some(u64::from(animation.clips.get(&clip)?.duration.get()))
	}

	fn document_timebase(portfolio: &PortfolioMessageHandler, document_id: Option<DocumentId>) -> Timebase {
		document_id
			.and_then(|id| portfolio.documents.get(&id))
			.map(|document| document.animation.timebase)
			.unwrap_or_default()
	}

	/// The active document's playback, made if it has none yet, or `None` while the document is still loading behind the last one's controls.
	fn active_playback_mut(&mut self, portfolio: &PortfolioMessageHandler) -> Option<&mut Playback> {
		let document_id = portfolio.active_document_id.filter(|id| portfolio.documents.contains_key(id))?;

		// Forget the playback of documents that have since closed
		let open_documents: HashSet<_> = portfolio.document_ids().collect();
		self.playbacks.retain(|id, _| open_documents.contains(id));

		Some(self.playbacks.entry(document_id).or_default())
	}

	fn apply_timebase(&mut self, portfolio: &PortfolioMessageHandler, ticks_per_second: u32, p: u32, q: u32, responses: &mut VecDeque<Message>) {
		let Some(document_id) = portfolio.active_document_id.filter(|id| portfolio.documents.contains_key(id)) else {
			return;
		};
		let old_timebase = portfolio.documents[&document_id].animation.timebase;
		let new_timebase = match Timebase::new(ticks_per_second, p, q) {
			Ok(timebase) => timebase,
			Err(error) => {
				responses.add(DialogMessage::DisplayDialogError {
					title: "Invalid Animation Timebase".into(),
					description: format_timebase_error(error),
				});
				return;
			}
		};

		let timestamp = self.timestamp;
		let mode = self.animation_time_mode;
		if let Some(playback) = self.playbacks.get_mut(&document_id)
			&& playback.is_playing()
		{
			let current = playback.position_at(timestamp, old_timebase, mode);
			playback.seek(current, timestamp);
		}

		responses.add(DocumentMessage::SetAnimationTimebase { timebase: new_timebase });
	}
}

#[message_handler_data]
impl MessageHandler<AnimationMessage, AnimationMessageContext<'_>> for AnimationMessageHandler {
	fn process_message(&mut self, message: AnimationMessage, responses: &mut VecDeque<Message>, context: AnimationMessageContext) {
		let AnimationMessageContext { portfolio } = context;
		let timestamp = self.timestamp;

		match message {
			AnimationMessage::SubscribeView => {
				self.view_subscribed = true;
				self.last_view = None;
				self.last_panel = None;
				self.refresh_view(portfolio, responses);
			}
			AnimationMessage::SetView { document_id, options } => {
				if portfolio.active_document_id == Some(document_id) && (0.0..=1.).contains(&options.onion_skin.opacity) {
					self.view_subscribed = true;
					if self.view_options.get(&document_id).and_then(|view| view.editing.as_ref()) != options.editing.as_ref() {
						self.symbol_parents.remove(&document_id);
					}
					self.view_options.insert(document_id, options);
					self.refresh_view(portfolio, responses);
					responses.add(OverlaysMessage::Draw);
				}
			}
			AnimationMessage::RefreshView => self.refresh_view(portfolio, responses),
			AnimationMessage::EnterSymbolEdit { document_id, path } => self.navigate_symbol(portfolio, document_id, Some(path), responses),
			AnimationMessage::ExitSymbolEdit { document_id } => self.navigate_symbol(portfolio, document_id, None, responses),
			AnimationMessage::ReturnToParent { document_id } => {
				let Some(document) = portfolio.documents.get(&document_id) else { return };
				let Some(current) = self.view_options.get(&document_id).and_then(|view| view.editing.as_ref()) else {
					return;
				};
				let mut path = current.instance_path.clone();
				path.pop();
				let parent = if current.instance_path.is_empty() {
					self.symbol_parents
						.get(&document_id)
						.and_then(|stack| stack.last()?.path.clone())
						.filter(|path| path.valid(&document.animation))
				} else {
					path.last().and_then(|id| document.animation.instances.get(id)).map(|instance| SymbolEditPath {
						definition_id: instance.definition_id,
						instance_path: path,
					})
				};
				self.navigate_symbol(portfolio, document_id, parent, responses);
			}
			AnimationMessage::EditInstance { document_id, revision, path, edit } => {
				let Some(document) = portfolio.active_document().filter(|_| portfolio.active_document_id == Some(document_id)) else {
					return;
				};
				let Some((&root, relative)) = path.instance_path.split_first() else { return };
				if !path.valid(&document.animation) || document.current_hash().to_string() != revision || self.rig_drag.is_some() || self.curve_preview_baseline.is_some() {
					return;
				}
				let instance = &document.animation.instances[&root];
				if relative.is_empty() && instance.layer_id.is_some() {
					let opacity = match edit {
						InstanceEdit::Opacity(value) if instance.opacity != Some(value) && (0.0..=1.0).contains(&value) => Some(value),
						InstanceEdit::Restore if instance.opacity.is_some() || !instance.overrides.parameters.is_empty() => None,
						_ => return,
					};
					responses.add(DocumentMessage::StartTransaction);
					responses.add(DocumentMessage::SetSymbolOpacity { instance: root, opacity });
					responses.add(DocumentMessage::NameInteraction {
						action: "Edit Instance Override".into(),
					});
					responses.add(DocumentMessage::EndTransaction);
					responses.add(DocumentMessage::DocumentStructureChanged);
					responses.add(AnimationMessage::RefreshView);
					responses.add(NodeGraphMessage::RunDocumentGraph);
					return;
				}
				self.commit_animation_edit(portfolio, responses, "Edit Instance Override", |animation| {
					let Some(instance) = animation.instances.get_mut(&root) else { return Ok(()) };
					if relative.is_empty() {
						match edit {
							InstanceEdit::Opacity(value) if (0.0..=1.0).contains(&value) => instance.opacity = Some(value),
							InstanceEdit::Restore => {
								instance.opacity = None;
								instance.overrides.parameters.clear();
							}
							_ => {}
						}
					} else if !matches!(edit, InstanceEdit::Opacity(_)) {
						let offsets = &mut instance.overrides.offsets;
						if let InstanceEdit::Offset(offset) = edit {
							if let Some(binding) = offsets.iter_mut().find(|binding| binding.path == relative) {
								binding.offset = offset;
							} else {
								offsets.push(document_format::animation::OffsetOverride { path: relative.to_vec(), offset });
							}
						} else {
							offsets.retain(|binding| binding.path != relative);
						}
					}
					Ok(())
				});
			}
			AnimationMessage::RedrawFrame { clip_id, slot, tick, attachment } => {
				self.commit_animation_edit(portfolio, responses, "Redraw Frame", |animation| {
					crate::selection::timeline::apply_redraw_frame(animation, clip_id, &slot, tick, &attachment, true)
				});
			}
			AnimationMessage::SetExposure { clip_id, slot, start, end, attachment } => {
				self.commit_animation_edit(portfolio, responses, "Edit Exposure", |animation| {
					crate::selection::timeline::apply_set_exposure(animation, clip_id, &slot, start, end, attachment)
				});
			}
			AnimationMessage::RemoveExposure { clip_id, slot, start, end } => {
				self.commit_animation_edit(portfolio, responses, "Remove Exposure", |animation| {
					crate::selection::timeline::apply_remove_exposure(animation, clip_id, &slot, start, end)
				});
			}
			AnimationMessage::CurveEdit { message } => {
				self.handle_curve_edit(portfolio, message, responses);
			}
			AnimationMessage::QuickBind {
				transaction,
				definition_id,
				layer_ids,
				name,
			} => {
				let Some(id) = portfolio.active_document_id else { return };
				let Some(doc) = portfolio.document(id) else { return };
				match super::guided::bind(self, id, doc, transaction, definition_id, layer_ids, name) {
					Ok(plan) => responses.extend(plan),
					Err(error) => responses.add(DialogMessage::DisplayDialogError {
						title: "Quick Bind to Rig".into(),
						description: error.to_string(),
					}),
				}
			}
			AnimationMessage::CommitRig { commit } | AnimationMessage::CommitAuthoring { commit } => {
				use super::contract::authoring::{AuthoringEdit, TimelineEdit};
				let Some(id) = portfolio.active_document_id else { return };
				let Some(doc) = portfolio.document(id) else { return };
				if let Err(error) = crate::application::Editor::queue_authoring_commit(self, id, doc, &commit, responses) {
					responses.add(DialogMessage::DisplayDialogError {
						title: match commit.edit {
							AuthoringEdit::Symbol { .. } => "Edit Symbol",
							AuthoringEdit::Timeline { .. } => "Edit Timeline",
							_ => "Edit Rig",
						}
						.into(),
						description: format!("{}: {error}", error.code()),
					});
					self.refresh_view(portfolio, responses);
				} else if let AuthoringEdit::Timeline {
					operation: TimelineEdit::CreateClip { clip_id, definition_id, .. },
				} = commit.edit
				{
					let options = self.view_options.entry(id).or_default();
					if options.editing.as_ref().is_none_or(|edit| edit.definition_id == definition_id) {
						options.clip_id = Some(clip_id);
					}
				}
			}
			AnimationMessage::RequestRigCanvas { document_id, key, center, path, skin } => {
				let Some(doc) = portfolio.active_document().filter(|_| portfolio.active_document_id == Some(document_id)) else {
					return;
				};
				let Some(mut panel) = self.last_panel.clone().filter(|p| p.document_id == document_id) else {
					return;
				};
				let mut transform = doc.navigation_handler.calculate_offset_transform(center.into(), &doc.document_ptz);
				if let Some(super::panel::SkinRequest::Weights(binding)) = &skin
					&& let Some((owner, _)) = panel.authoring_rig()
					&& let Some(def) = doc.animation.definitions.get(&owner)
				{
					panel.skin_canvas = crate::selection::timeline::weight_canvas(def, &doc.network_interface, binding).map(Into::into);
				}
				if let [root] = path.as_slice()
					&& let Some(instance) = doc.animation.instances.get(root).filter(|i| i.clip_id.is_none())
				{
					let origin = glam::DVec2::from(doc.animation.definitions[&instance.definition_id].origin);
					let local = instance.transform;
					transform *=
						glam::DAffine2::from_scale_angle_translation(local.scale.into(), local.rotation, glam::DVec2::from(local.translation) + origin) * glam::DAffine2::from_translation(-origin);
				} else if let Some((&root, descendants)) = path.split_first() {
					let position = self.playback_position(Some(document_id), doc.animation.timebase);
					let request = crate::selection::timeline::SampleTimeline {
						instance_id: root,
						tick: Some(position.tick),
						looping: false,
						parameters: Default::default(),
						clocks: Default::default(),
						rigs: Default::default(),
					};
					let Ok(poses) = crate::selection::timeline::evaluate_timeline(&doc.animation, &doc.network_interface, &request, position) else {
						return;
					};
					let Some(pose) = poses.iter().find(|p| p.path == descendants) else { return };
					if skin == Some(super::panel::SkinRequest::Pose) {
						// Posed points are already in document space.
						panel.skin_canvas = Some(crate::selection::timeline::pose_canvas(pose).into());
					} else {
						transform *= pose.world;
					}
				}
				if transform.is_finite() && transform.inverse().is_finite() {
					panel.rig_canvas = Some((key, transform.to_cols_array()));
					responses.add(FrontendMessage::UpdateAnimationPanel { state: Box::new(panel) });
				}
			}
			AnimationMessage::BeginPoseGesture {
				document_id,
				gesture_id,
				instance_path,
				clip_id,
				tick,
				handle,
			} => {
				if portfolio.active_document_id != Some(document_id)
					|| self.is_playing(Some(document_id))
					|| self.is_scrubbing(Some(document_id))
					|| self.is_previewing_curve(document_id)
				{
					return;
				}
				let Some(doc) = portfolio.document(document_id) else { return };
				self.rig_drag = Some(ActiveRigDrag {
					document_id,
					gesture_id: Some(gesture_id),
					baseline_revision: doc.current_hash().to_string(),
					baseline_animation: doc.animation.clone(),
					instance_path,
					clip_id,
					tick,
					handle,
				});
			}
			AnimationMessage::EndPoseGesture {
				document_id,
				gesture_id,
				commit,
				create_clip,
				clip_name,
			} => {
				let matches_active = self
					.rig_drag
					.as_ref()
					.is_some_and(|drag| drag.document_id == document_id && drag.gesture_id == Some(gesture_id));
				if !matches_active {
					return;
				}
				let _drag = self.rig_drag.take();
				let Some(commit) = commit else { return };
				if portfolio.active_document_id != Some(document_id) {
					return;
				}
				let Some(doc) = portfolio.document(document_id) else { return };
				if !commit.record_keyframe || commit.transaction.document_id != document_id.0.to_string() {
					return;
				}
				let active = AnimationView::resolve_clip(&doc.animation, &self.view_options(document_id));
				if active != (!create_clip).then_some(commit.clip_id) || self.is_playing(Some(document_id)) || self.is_scrubbing(Some(document_id)) || self.is_previewing_curve(document_id) {
					return;
				}
				self.commit_animation_edit(portfolio, responses, "Auto-Key", |animation| super::guided::key(doc, animation, &commit, create_clip, clip_name));
			}
			AnimationMessage::CancelPoseGesture { document_id, gesture_id } => {
				if self
					.rig_drag
					.as_ref()
					.is_some_and(|drag| drag.document_id == document_id && drag.gesture_id == Some(gesture_id))
				{
					self.rig_drag = None;
				}
			}
			AnimationMessage::AutoKey { commit, create_clip, clip_name } => {
				let Some(id) = portfolio.active_document_id else { return };
				let Some(doc) = portfolio.document(id) else { return };
				if !commit.record_keyframe || commit.transaction.document_id != id.0.to_string() {
					return;
				}
				let active = AnimationView::resolve_clip(&doc.animation, &self.view_options(id));
				if active != (!create_clip).then_some(commit.clip_id) || self.is_playing(Some(id)) || self.is_scrubbing(Some(id)) || self.is_rig_dragging(Some(id)) || self.is_previewing_curve(id) {
					return;
				}
				self.commit_animation_edit(portfolio, responses, "Auto-Key", |animation| super::guided::key(doc, animation, &commit, create_clip, clip_name));
			}
			AnimationMessage::RigGizmo { message } => {
				self.handle_rig_gizmo(portfolio, message, responses);
			}
			AnimationMessage::SetRigGizmoHover { document_id, target } => {
				if portfolio.active_document_id != Some(document_id) {
					return;
				}
				let next = target.map(|(path, handle)| (document_id, path, handle));
				if self.rig_gizmo_hover != next {
					self.rig_gizmo_hover = next;
					responses.add(OverlaysMessage::Draw);
				}
			}
			AnimationMessage::ToggleLivePreview => match self.playback(portfolio.active_document_id).animation_state {
				AnimationState::Stopped => responses.add(AnimationMessage::EnableLivePreview),
				AnimationState::Playing { .. } => responses.add(AnimationMessage::DisableLivePreview),
				AnimationState::Paused => responses.add(AnimationMessage::EnableLivePreview),
			},
			AnimationMessage::SetLooping { looping } => {
				if let Some(playback) = self.active_playback_mut(portfolio) {
					playback.play_once = !looping;
				}
				self.refresh_view(portfolio, responses);
			}
			AnimationMessage::EnableLivePreview => {
				let timebase = Self::document_timebase(portfolio, portfolio.active_document_id);
				let mode = self.animation_time_mode;
				let duration = self.preview_duration(portfolio);
				if let Some(playback) = self.active_playback_mut(portfolio) {
					let mut current = playback.position_at(timestamp, timebase, mode);
					if duration.is_some_and(|end| current.tick >= end) {
						current = PlaybackPosition::ZERO;
					}
					playback.position = current;
					playback.animation_state = AnimationState::Playing {
						anchor_timestamp_ms: timestamp,
						anchor: current,
					};
				}

				// Update the restart and pause/play buttons
				responses.add(PortfolioMessage::UpdateDocumentWidgets);
				self.refresh_view(portfolio, responses);
			}
			AnimationMessage::DisableLivePreview => {
				let timebase = Self::document_timebase(portfolio, portfolio.active_document_id);
				let mode = self.animation_time_mode;
				if let Some(playback) = self.active_playback_mut(portfolio)
					&& playback.is_playing()
				{
					playback.position = playback.position_at(timestamp, timebase, mode);
					playback.animation_state = AnimationState::Paused;
				}

				// Update the restart and pause/play buttons
				responses.add(PortfolioMessage::UpdateDocumentWidgets);
				self.refresh_view(portfolio, responses);
			}
			AnimationMessage::SetTimebase { ticks_per_second, fps } => {
				self.apply_timebase(portfolio, ticks_per_second, fps.p, fps.q, responses);
			}
			AnimationMessage::SetFrameRate { fps } => {
				let Some(document) = portfolio.active_document() else { return };
				let ticks_per_second = document.animation.timebase.ticks_per_second();
				self.apply_timebase(portfolio, ticks_per_second, fps.p, fps.q, responses);
			}
			AnimationMessage::SetTick { tick } => {
				if let Some(playback) = self.active_playback_mut(portfolio) {
					playback.seek(PlaybackPosition::exact(tick), timestamp);
				}

				Self::redraw_at_new_time(portfolio, responses);
				// Update the restart and pause/play buttons
				responses.add(PortfolioMessage::UpdateDocumentWidgets);
			}
			AnimationMessage::SetScrubbing { scrubbing } => {
				self.scrubbing.retain(|id| portfolio.documents.contains_key(id));
				if scrubbing {
					if let Some(document_id) = portfolio.active_document_id.filter(|id| portfolio.documents.contains_key(id)) {
						self.scrubbing.insert(document_id);
					}
				} else {
					self.scrubbing.clear();
				}
			}
			AnimationMessage::SetFrame { frame } => {
				let Some(document) = portfolio.active_document() else { return };
				match document.animation.timebase.frame_to_tick(frame) {
					Ok(tick) => {
						if let Some(playback) = self.active_playback_mut(portfolio) {
							playback.seek(PlaybackPosition::exact(u64::from(tick)), timestamp);
						}
						Self::redraw_at_new_time(portfolio, responses);
						responses.add(PortfolioMessage::UpdateDocumentWidgets);
					}
					Err(error) => {
						responses.add(DialogMessage::DisplayDialogError {
							title: "Invalid Animation Frame".into(),
							description: error.to_string(),
						});
					}
				}
			}
			AnimationMessage::SetFrameIndex { frame } => {
				let timebase = Self::document_timebase(portfolio, portfolio.active_document_id);
				let position = if !frame.is_finite() || frame <= 0. {
					PlaybackPosition::ZERO
				} else if frame.fract() == 0. && frame <= u64::MAX as f64 {
					let tick = (frame as u64).saturating_mul(u64::from(timebase.ticks_per_frame()));
					PlaybackPosition::exact(tick)
				} else {
					advance_position(PlaybackPosition::ZERO, frame * f64::from(timebase.ticks_per_frame()))
				};
				if let Some(playback) = self.active_playback_mut(portfolio) {
					playback.seek(position, timestamp);
				}

				Self::redraw_at_new_time(portfolio, responses);
				// Update the restart and pause/play buttons
				responses.add(PortfolioMessage::UpdateDocumentWidgets);
			}
			AnimationMessage::SetTime { time } => {
				if !time.is_finite() {
					return;
				}
				self.timestamp = time;
				responses.add(AnimationMessage::UpdateTime);
				// Publish only the position after applying the clip boundary.
				return;
			}
			AnimationMessage::IncrementFrameCounter => {
				let timebase = Self::document_timebase(portfolio, portfolio.active_document_id);
				let mode = self.animation_time_mode;
				let active_playback = portfolio.active_document_id.and_then(|document_id| self.playbacks.get_mut(&document_id));
				if let Some(playback) = active_playback
					&& playback.is_playing()
				{
					if mode == AnimationTimeMode::FrameBased {
						let next = PlaybackPosition::exact(playback.position.tick.saturating_add(u64::from(timebase.ticks_per_frame())));
						playback.seek(next, timestamp);
					}
					responses.add(AnimationMessage::UpdateTime);
				}
				return;
			}
			AnimationMessage::UpdateTime => {
				let duration = self.preview_duration(portfolio);
				let timebase = Self::document_timebase(portfolio, portfolio.active_document_id);
				let active_playback = portfolio.active_document_id.and_then(|document_id| self.playbacks.get_mut(&document_id));
				if let Some(playback) = active_playback
					&& playback.is_playing()
				{
					let mut position = playback.position_at(timestamp, timebase, self.animation_time_mode);
					if let Some(end) = duration.filter(|&end| position.tick >= end) {
						if playback.play_once {
							let step = u64::from(timebase.ticks_per_frame());
							playback.position = PlaybackPosition::exact((end - 1) / step * step);
							playback.animation_state = AnimationState::Paused;
						} else {
							// Preserve overshoot (even across multiple cycles) and the sub-tick phase.
							position.tick %= end;
							playback.seek(position, timestamp);
						}
					}
					Self::redraw_at_new_time(portfolio, responses);
					if playback.live_preview_recently_zero || !playback.is_playing() {
						// Update the restart and pause/play buttons
						responses.add(PortfolioMessage::UpdateDocumentWidgets);
						playback.live_preview_recently_zero = false;
					}
					if !playback.is_playing() {
						self.refresh_view(portfolio, responses);
					}
				}
			}
			AnimationMessage::RestartAnimation => {
				if let Some(playback) = self.active_playback_mut(portfolio) {
					playback.position = PlaybackPosition::ZERO;
					playback.animation_state = match playback.animation_state {
						AnimationState::Playing { .. } => AnimationState::Playing {
							anchor_timestamp_ms: timestamp,
							anchor: PlaybackPosition::ZERO,
						},
						_ => AnimationState::Stopped,
					};
					playback.live_preview_recently_zero = true;
				}

				Self::redraw_at_new_time(portfolio, responses);
				// Update the restart and pause/play buttons
				responses.add(PortfolioMessage::UpdateDocumentWidgets);
			}
			AnimationMessage::SetAnimationTimeMode { animation_time_mode } => {
				if self.animation_time_mode != animation_time_mode {
					let old_mode = self.animation_time_mode;
					for (&document_id, playback) in &mut self.playbacks {
						if playback.is_playing() {
							let timebase = portfolio.documents.get(&document_id).map(|doc| doc.animation.timebase).unwrap_or_default();
							let current = playback.position_at(timestamp, timebase, old_mode);
							playback.seek(current, timestamp);
						}
					}
					self.animation_time_mode = animation_time_mode;
				}
			}
		}
		self.push_playhead(portfolio, responses);
	}

	advertise_actions!(AnimationMessageDiscriminant;
		ToggleLivePreview,
		SetFrameIndex,
		RestartAnimation,
	);
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::test_utils::test_prelude::*;
	use document_format::animation::FrameRate;

	fn active_doc_id(editor: &EditorTestUtils) -> DocumentId {
		editor
			.editor
			.dispatcher
			.message_handlers
			.portfolio_message_handler
			.active_document_id()
			.expect("active document should exist")
	}

	fn playback_pos(editor: &EditorTestUtils, document_id: DocumentId) -> PlaybackPosition {
		let timebase = editor.editor.dispatcher.message_handlers.portfolio_message_handler.documents[&document_id].animation.timebase;
		editor
			.editor
			.dispatcher
			.message_handlers
			.animation_message_handler
			.playback_position(Some(document_id), timebase)
	}

	fn active_timing(editor: &EditorTestUtils) -> TimingInformation {
		let portfolio = &editor.editor.dispatcher.message_handlers.portfolio_message_handler;
		let timebase = portfolio.active_document().map(|doc| doc.animation.timebase).unwrap_or_default();
		editor
			.editor
			.dispatcher
			.message_handlers
			.animation_message_handler
			.timing_information(portfolio.active_document_id, timebase)
	}

	fn save_active_document(editor: &mut EditorTestUtils) -> Vec<u8> {
		editor
			.dispatch(DocumentMessage::SaveDocumentAs)
			.into_iter()
			.find_map(|message| match message {
				FrontendMessage::TriggerSaveDocument { content, .. } => Some(content.to_vec()),
				_ => None,
			})
			.expect("SaveDocumentAs should produce a .graphite archive")
	}

	#[tokio::test]
	async fn preview_wraps_at_the_exclusive_end_or_pauses_on_the_last_frame() {
		let mut editor = EditorTestUtils::create();
		editor.dispatch(PortfolioMessage::OpenLegacyDocumentFile {
			document_name: None,
			document_path: None,
			document_serialized_content: include_str!("../portfolio/document/storage_tests/fixtures/swing.graphite").into(),
		});
		let id = active_doc_id(&editor);
		let initial = editor.dispatch(AnimationMessage::SubscribeView);
		assert!(initial.iter().any(|m| matches!(m, FrontendMessage::UpdateAnimationPanel { state } if state.looping)));
		editor.dispatch(AnimationMessage::SetTime { time: 0. });
		editor.dispatch(AnimationMessage::EnableLivePreview);
		let updates = editor.dispatch(AnimationMessage::SetTime { time: 1000. });
		assert_eq!(playback_pos(&editor, id), PlaybackPosition::ZERO);
		assert!(!updates.iter().any(|m| matches!(m, FrontendMessage::UpdateAnimationPlayhead { tick, .. } if *tick >= 24_000)));
		editor.dispatch(AnimationMessage::SetTime { time: 3100.03125 });
		assert_eq!(playback_pos(&editor, id).sample_tick(), 2400.75);
		editor.dispatch(AnimationMessage::SetLooping { looping: false });
		let updates = editor.dispatch(AnimationMessage::SetTime { time: 4001. });
		assert!(updates.iter().any(|m| matches!(m, FrontendMessage::UpdateAnimationPanel { state } if !state.playing && !state.looping)));
		editor.dispatch(AnimationMessage::SetTime { time: 5000. });
		assert_eq!(playback_pos(&editor, id), PlaybackPosition::exact(23_000));

		editor.dispatch(AnimationMessage::SetAnimationTimeMode { animation_time_mode: AnimationTimeMode::FrameBased });
		editor.dispatch(AnimationMessage::SetLooping { looping: true });
		editor.dispatch(AnimationMessage::EnableLivePreview);
		editor.dispatch(AnimationMessage::IncrementFrameCounter);
		assert_eq!(playback_pos(&editor, id), PlaybackPosition::ZERO);
	}

	#[tokio::test]
	async fn animation_view_round_trip_bounds_rows_and_scrubs_by_tick_across_tabs() {
		use crate::messages::animation::view::{OnionSkin, SymbolEditPath, TrackSummary};
		use document_format::animation::{ClipId, DefinitionId, InstanceId};
		let mut editor = EditorTestUtils::create();
		let opening = editor.dispatch(PortfolioMessage::OpenLegacyDocumentFile {
			document_name: None,
			document_path: None,
			document_serialized_content: include_str!("../portfolio/document/storage_tests/fixtures/swing.graphite").into(),
		});
		assert!(!opening.iter().any(|message| matches!(message, FrontendMessage::UpdateAnimationView { .. })));
		let document_id = active_doc_id(&editor);
		let options = AnimationViewOptions {
			clip_id: Some(ClipId(101)),
			first_track: 2,
			track_count: 1,
			onion_skin: OnionSkin {
				enabled: true,
				before: 2,
				after: 1,
				opacity: 0.5,
			},
			editing: Some(SymbolEditPath {
				definition_id: DefinitionId(1),
				instance_path: vec![InstanceId(10)],
			}),
		};
		let request = AnimationMessage::SetView {
			document_id,
			options: options.clone(),
		};
		let decoded: AnimationMessage = serde_json::from_value(serde_json::to_value(&request).unwrap()).unwrap();
		assert_eq!(decoded, request);
		let view_from = |messages: Vec<FrontendMessage>| {
			messages
				.into_iter()
				.find_map(|message| match message {
					FrontendMessage::UpdateAnimationView { view } => Some(*view),
					_ => None,
				})
				.unwrap()
		};
		let mut view = view_from(editor.dispatch(decoded));
		assert_eq!(view.options, options);
		assert_eq!(view.total_tracks, 5);
		assert_eq!(view.tracks, [TrackSummary::Slot { slot: "armArt".into(), exposures: 1 }]);
		assert_eq!(view.onion_samples().collect::<Vec<_>>(), [(1, 1000)]);
		let json = serde_json::to_string(&view).unwrap();
		assert!(!json.contains("samplers") && !json.contains("network") && !json.contains("flame"));
		assert_eq!(serde_json::from_str::<AnimationView>(&json).unwrap(), view);
		for tick in [12000, 13000, 11000] {
			let messages = editor.dispatch(AnimationMessage::SetTick { tick });
			let deltas: Vec<_> = messages
				.into_iter()
				.filter(|m| matches!(m, FrontendMessage::UpdateAnimationView { .. } | FrontendMessage::UpdateAnimationPlayhead { .. }))
				.collect();
			assert_eq!(deltas, [FrontendMessage::UpdateAnimationPlayhead { document_id, tick }]);
			view.tick = tick;
		}
		assert_eq!(view.onion_samples().collect::<Vec<_>>(), [(-2, 9000), (-1, 10000), (1, 12000)]);
		editor.new_document().await;
		let other = view_from(editor.dispatch(AnimationMessage::SetFrameRate { fps: FrameRate { p: 24000, q: 1001 } }));
		assert_eq!(other.timebase.ticks_per_frame(), 1001);
		assert_eq!(other.tick, 0);
		assert!(other.tracks.is_empty() && !other.options.onion_skin.enabled);
		assert!(editor.dispatch(request).is_empty());
		assert_eq!(view_from(editor.dispatch(PortfolioMessage::SelectDocument { document_id })), view);
	}

	#[tokio::test]
	async fn exact_frame_ticks_for_24fps_and_ntsc_24000_1001() {
		let mut editor = EditorTestUtils::create();
		editor.new_document().await;

		let doc_24 = active_doc_id(&editor);
		let tb_24 = editor.active_document().animation.timebase;
		assert_eq!(tb_24.ticks_per_second(), 24_000);
		assert_eq!(tb_24.fps(), FrameRate { p: 24, q: 1 });
		assert_eq!(tb_24.ticks_per_frame(), 1_000);

		editor.dispatch(AnimationMessage::SetFrame { frame: 12 });
		assert_eq!(playback_pos(&editor, doc_24), PlaybackPosition::exact(12_000));
		assert_eq!(active_timing(&editor).animation_time, Duration::from_millis(500));

		editor.dispatch(AnimationMessage::SetFrame { frame: 20 });
		assert_eq!(playback_pos(&editor, doc_24), PlaybackPosition::exact(20_000));
		assert_eq!(playback_pos(&editor, doc_24).frame(tb_24), 20);

		// FrameBased mode steps by exact ticks_per_frame without fps=0 division-by-zero or whole-second truncation
		editor.dispatch(AnimationMessage::RestartAnimation);
		editor.dispatch(AnimationMessage::SetAnimationTimeMode {
			animation_time_mode: AnimationTimeMode::FrameBased,
		});
		editor.dispatch(AnimationMessage::EnableLivePreview);
		editor.dispatch(AnimationMessage::IncrementFrameCounter);
		assert_eq!(playback_pos(&editor, doc_24), PlaybackPosition::exact(1_000));
		assert_eq!(active_timing(&editor).animation_time, Duration::from_nanos(41_666_667));

		// Switch active document to 24000/1001 fps at 24,000 ticks/s -> 1,001 ticks/frame
		editor.dispatch(AnimationMessage::SetTimebase {
			ticks_per_second: 24_000,
			fps: FrameRate { p: 24_000, q: 1001 },
		});
		let tb_ntsc = editor.active_document().animation.timebase;
		assert_eq!(tb_ntsc.ticks_per_frame(), 1_001);

		editor.dispatch(AnimationMessage::SetFrame { frame: 20 });
		assert_eq!(playback_pos(&editor, doc_24), PlaybackPosition::exact(20_020));
		assert_eq!(playback_pos(&editor, doc_24).frame(tb_ntsc), 20);
		assert_eq!(playback_pos(&editor, doc_24).to_g2da_tick(), Ok(20_020));

		// Inexact frame rate is rejected without mutating the document timebase
		editor.dispatch(AnimationMessage::SetFrameRate { fps: FrameRate { p: 29, q: 1 } });
		assert_eq!(editor.active_document().animation.timebase, tb_ntsc);
		assert_eq!(PlaybackPosition::exact(u64::from(u32::MAX) + 1).to_g2da_tick(), Err(TimeError::OutOfRange(u64::from(u32::MAX) + 1)));
	}

	#[tokio::test]
	async fn multi_document_timebase_playback_isolation_and_round_trip() {
		let mut editor = EditorTestUtils::create();

		// Document A: 24,000 ticks/s, 24 fps (1,000 ticks/frame)
		editor.new_document().await;
		let doc_a = active_doc_id(&editor);
		editor.dispatch(AnimationMessage::SetTimebase {
			ticks_per_second: 24_000,
			fps: FrameRate { p: 24, q: 1 },
		});

		// Document B: 24,000 ticks/s, 24000/1001 fps (1,001 ticks/frame)
		editor.new_document().await;
		let doc_b = active_doc_id(&editor);
		editor.dispatch(AnimationMessage::SetTimebase {
			ticks_per_second: 24_000,
			fps: FrameRate { p: 24_000, q: 1001 },
		});

		// Play Doc A from t=0 to t=500ms (tick 12,000 = frame 12), then pause
		editor.dispatch(PortfolioMessage::SelectDocument { document_id: doc_a });
		editor.dispatch(AnimationMessage::SetTime { time: 0. });
		editor.dispatch(AnimationMessage::EnableLivePreview);
		editor.dispatch(AnimationMessage::SetTime { time: 500. });
		assert_eq!(playback_pos(&editor, doc_a), PlaybackPosition::exact(12_000));
		editor.dispatch(AnimationMessage::DisableLivePreview);

		// Switch to Doc B, scrub to frame 20 (20,020 ticks), play for 100ms (+2,400 ticks), then pause
		editor.dispatch(PortfolioMessage::SelectDocument { document_id: doc_b });
		assert_eq!(editor.active_document().animation.timebase.ticks_per_frame(), 1_001);
		editor.dispatch(AnimationMessage::SetFrame { frame: 20 });
		assert_eq!(playback_pos(&editor, doc_b), PlaybackPosition::exact(20_020));
		editor.dispatch(AnimationMessage::EnableLivePreview);
		editor.dispatch(AnimationMessage::SetTime { time: 600. });
		assert_eq!(playback_pos(&editor, doc_b), PlaybackPosition::exact(22_420));
		editor.dispatch(AnimationMessage::DisableLivePreview);

		// Switch back to Doc A: fps, paused state, and position are completely unaffected by Doc B
		editor.dispatch(PortfolioMessage::SelectDocument { document_id: doc_a });
		assert_eq!(editor.active_document().animation.timebase.ticks_per_frame(), 1_000);
		assert!(!editor.editor.dispatcher.message_handlers.animation_message_handler.is_playing(Some(doc_a)));
		assert_eq!(playback_pos(&editor, doc_a), PlaybackPosition::exact(12_000));

		// Resume Doc A at t=1000ms (origin resets so 400ms spent paused does NOT jump playback)
		editor.dispatch(AnimationMessage::SetTime { time: 1_000. });
		editor.dispatch(AnimationMessage::EnableLivePreview);
		assert_eq!(playback_pos(&editor, doc_a), PlaybackPosition::exact(12_000));
		// Advance by 1/32 ms (exact 0.75 tick), pause, resume later, advance another 1/32 ms -> +1.5 ticks total (sub-tick remainder preserved)
		editor.dispatch(AnimationMessage::SetTime { time: 1_000. + 0.03125 });
		let mid = playback_pos(&editor, doc_a);
		assert_eq!(mid.tick, 12_000);
		assert!((mid.sub_tick - 0.75).abs() < 1e-12);
		assert!((mid.sample_tick() - 12_000.75).abs() < 1e-12);
		editor.dispatch(AnimationMessage::DisableLivePreview);

		editor.dispatch(AnimationMessage::SetTime { time: 2_000. });
		editor.dispatch(AnimationMessage::EnableLivePreview);
		editor.dispatch(AnimationMessage::SetTime { time: 2_000. + 0.03125 });
		let resumed = playback_pos(&editor, doc_a);
		assert_eq!(resumed.tick, 12_001);
		assert!((resumed.sub_tick - 0.5).abs() < 1e-12);
		editor.dispatch(AnimationMessage::DisableLivePreview);

		// Doc B still holds its exact paused position and timebase
		editor.dispatch(PortfolioMessage::SelectDocument { document_id: doc_b });
		assert_eq!(playback_pos(&editor, doc_b), PlaybackPosition::exact(22_420));

		// Save both documents and reopen them to verify timebase persistence
		let saved_b = save_active_document(&mut editor);
		editor.dispatch(PortfolioMessage::SelectDocument { document_id: doc_a });
		let saved_a = save_active_document(&mut editor);

		let mut reopened_a = EditorTestUtils::create();
		reopened_a.dispatch(PortfolioMessage::OpenDocumentFile {
			document_name: None,
			document_path: None,
			content: saved_a,
			fresh_identity: true,
		});
		let tb_a = reopened_a.active_document().animation.timebase;
		assert_eq!(tb_a, Timebase::new(24_000, 24, 1).unwrap());
		assert_eq!(tb_a.frame_to_tick(12), Ok(12_000));
		assert_eq!(tb_a.frame_to_tick(20), Ok(20_000));

		let mut reopened_b = EditorTestUtils::create();
		reopened_b.dispatch(PortfolioMessage::OpenDocumentFile {
			document_name: None,
			document_path: None,
			content: saved_b,
			fresh_identity: true,
		});
		let tb_b = reopened_b.active_document().animation.timebase;
		assert_eq!(tb_b, Timebase::new(24_000, 24_000, 1001).unwrap());
		assert_eq!(tb_b.frame_to_tick(20), Ok(20_020));
	}

	#[tokio::test]
	async fn exposure_boundaries_12000_to_14000_consistent_across_playback_jump_and_reverse() {
		let mut editor = EditorTestUtils::create();
		editor.new_document().await;
		let doc = active_doc_id(&editor);
		let tb = editor.active_document().animation.timebase;
		let exposure = tb.exposure(12..14).unwrap();
		assert_eq!(exposure, 12_000..14_000);

		let probe_ticks = [11_999u64, 12_000, 13_999, 14_000];
		let expected = [false, true, true, false];

		// 1. Continuous real-time playback through the exact boundary ticks
		editor.dispatch(AnimationMessage::SetTime { time: 0. });
		editor.dispatch(AnimationMessage::EnableLivePreview);
		let mut continuous_hits = Vec::new();
		for &tick in &probe_ticks {
			editor.dispatch(AnimationMessage::SetTime { time: tick as f64 / 24. });
			let pos = playback_pos(&editor, doc);
			assert_eq!(pos.tick, tick);
			continuous_hits.push(pos.in_exposure(&exposure));
		}
		assert_eq!(continuous_hits, expected);

		// Sub-tick positions just before boundaries stay in their containing integer tick
		editor.dispatch(AnimationMessage::SetTime { time: 11_999.75 / 24. });
		assert!(!playback_pos(&editor, doc).in_exposure(&exposure));
		editor.dispatch(AnimationMessage::SetTime { time: 13_999.75 / 24. });
		assert!(playback_pos(&editor, doc).in_exposure(&exposure));
		editor.dispatch(AnimationMessage::DisableLivePreview);

		// 2. Direct integer tick jumps
		let mut jump_hits = Vec::new();
		for &tick in &probe_ticks {
			editor.dispatch(AnimationMessage::SetTick { tick });
			let pos = playback_pos(&editor, doc);
			assert_eq!(pos, PlaybackPosition::exact(tick));
			jump_hits.push(pos.in_exposure(&exposure));
		}
		assert_eq!(jump_hits, expected);

		// 3. Reverse positioning across the same boundaries
		let mut reverse_hits = Vec::new();
		for &tick in probe_ticks.iter().rev() {
			editor.dispatch(AnimationMessage::SetTick { tick });
			let pos = playback_pos(&editor, doc);
			assert_eq!(pos, PlaybackPosition::exact(tick));
			reverse_hits.push(pos.in_exposure(&exposure));
		}
		reverse_hits.reverse();
		assert_eq!(reverse_hits, expected);
	}
}
