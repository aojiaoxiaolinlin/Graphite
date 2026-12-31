use egui::{ColorImage, Context, TextureHandle, TextureOptions};
use graphite_desktop_ui_types::{AiCandidateStatus, AiWorkbenchAction, AiWorkbenchSnapshot};
use std::collections::HashMap;

#[derive(Default)]
pub(crate) struct AiWorkbenchStore {
	/// Whether the cross-workspace AI collaboration drawer is currently expanded.
	pub open: bool,
	/// Latest state pushed by the desktop host.
	pub snapshot: AiWorkbenchSnapshot,
	/// Outgoing actions queued by UI buttons and drained on each UI frame.
	pub pending_actions: Vec<AiWorkbenchAction>,
	/// Cached egui textures decoded from candidate `preview_png` bytes.
	preview_textures: HashMap<String, TextureHandle>,
}

impl AiWorkbenchStore {
	pub(crate) fn update_snapshot(&mut self, snapshot: AiWorkbenchSnapshot) {
		self.preview_textures.retain(|id, _| snapshot.candidates.iter().any(|candidate| candidate.id == *id));
		self.snapshot = snapshot;
	}

	pub(crate) fn pending_count(&self) -> usize {
		self.snapshot.pending_candidate_count()
	}

	pub(crate) fn toggle(&mut self) {
		self.open = !self.open;
	}

	pub(crate) fn queue_accept(&mut self, candidate_id: impl Into<String>) {
		self.pending_actions.push(AiWorkbenchAction::AcceptCandidate { candidate_id: candidate_id.into() });
	}

	pub(crate) fn queue_reject(&mut self, candidate_id: impl Into<String>) {
		self.pending_actions.push(AiWorkbenchAction::RejectCandidate { candidate_id: candidate_id.into() });
	}

	pub(crate) fn queue_clear_activities(&mut self) {
		self.pending_actions.push(AiWorkbenchAction::ClearActivities);
	}

	pub(crate) fn preview_texture(&mut self, ctx: &Context, candidate_id: &str) -> Option<TextureHandle> {
		if let Some(existing) = self.preview_textures.get(candidate_id) {
			return Some(existing.clone());
		}
		let png_bytes = self
			.snapshot
			.candidates
			.iter()
			.find(|candidate| candidate.id == candidate_id)
			.and_then(|candidate| candidate.preview_png.as_deref())?;
		let decoded = image::load_from_memory(png_bytes).ok()?.to_rgba8();
		let size = [decoded.width() as usize, decoded.height() as usize];
		let color_image = ColorImage::from_rgba_unmultiplied(size, decoded.as_raw());
		let texture = ctx.load_texture(format!("ai-candidate-preview-{candidate_id}"), color_image, TextureOptions::LINEAR);
		self.preview_textures.insert(candidate_id.to_string(), texture.clone());
		Some(texture)
	}

	/// Whether the candidate's target revision still matches the live document revision.
	pub(crate) fn candidate_is_stale(&self, candidate_id: &str) -> bool {
		let Some(candidate) = self.snapshot.candidates.iter().find(|candidate| candidate.id == candidate_id) else {
			return false;
		};
		if candidate.status == AiCandidateStatus::Stale {
			return true;
		}
		candidate.status == AiCandidateStatus::Pending
			&& self.snapshot.active_revision.as_deref().is_some_and(|active| !active.is_empty() && active != candidate.revision)
	}
}
