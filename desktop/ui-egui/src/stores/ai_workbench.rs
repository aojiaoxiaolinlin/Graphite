use egui::{ColorImage, Context, TextureHandle, TextureOptions};
use graphite_desktop_ui_types::{AiCandidate, AiCandidateStatus, AiWorkbenchAction, AiWorkbenchSnapshot};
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

	/// Borrow the candidate payloads while populating the separate texture cache.
	pub(crate) fn candidates<'a>(&'a mut self, ctx: &'a Context) -> impl Iterator<Item = (&'a AiCandidate, bool, Option<TextureHandle>)> {
		let revision = self.snapshot.active_revision.as_deref();
		let textures = &mut self.preview_textures;
		self.snapshot.candidates.iter().map(move |candidate| {
			let stale =
				candidate.status == AiCandidateStatus::Stale || (candidate.status == AiCandidateStatus::Pending && revision.is_some_and(|active| !active.is_empty() && active != candidate.revision));
			let texture = preview_texture(textures, ctx, candidate);
			(candidate, stale, texture)
		})
	}
}

fn preview_texture(textures: &mut HashMap<String, TextureHandle>, ctx: &Context, candidate: &AiCandidate) -> Option<TextureHandle> {
	if let Some(existing) = textures.get(&candidate.id) {
		return Some(existing.clone());
	}
	let decoded = image::load_from_memory(candidate.preview_png.as_deref()?).ok()?.to_rgba8();
	let size = [decoded.width() as usize, decoded.height() as usize];
	let color_image = ColorImage::from_rgba_unmultiplied(size, decoded.as_raw());
	let texture = ctx.load_texture(format!("ai-candidate-preview-{}", candidate.id), color_image, TextureOptions::LINEAR);
	textures.insert(candidate.id.clone(), texture.clone());
	Some(texture)
}
