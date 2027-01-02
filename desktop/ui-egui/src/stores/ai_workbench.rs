use egui::{ColorImage, Context, TextureHandle, TextureOptions};
use graphite_desktop_ui_types::{AiCandidate, AiCandidateStatus, AiWorkbenchAction, AiWorkbenchSnapshot};
use resvg::tiny_skia::{Pixmap, Transform};
use std::collections::HashMap;

#[derive(Default)]
pub(crate) struct AiWorkbenchStore {
	/// Whether the cross-workspace AI collaboration drawer is currently expanded.
	pub open: bool,
	/// Latest state pushed by the desktop host.
	pub snapshot: AiWorkbenchSnapshot,
	/// Outgoing actions queued by UI buttons and drained on each UI frame.
	pub pending_actions: Vec<AiWorkbenchAction>,
	/// User-pasted or typed SVG markup for quick import into the active document.
	pub svg_input: String,
	/// Optional root group name for quick SVG import.
	pub svg_name: String,
	/// Cached egui textures decoded from candidate `preview_png` bytes or rasterized from `svg_source`.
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

	pub(crate) fn queue_start_mcp_ipc(&mut self) {
		self.pending_actions.push(AiWorkbenchAction::StartMcpIpc);
	}

	pub(crate) fn queue_stop_mcp_ipc(&mut self) {
		self.pending_actions.push(AiWorkbenchAction::StopMcpIpc);
	}

	pub(crate) fn queue_copy_mcp_config(&mut self) {
		self.pending_actions.push(AiWorkbenchAction::CopyMcpConfig);
	}

	pub(crate) fn queue_import_svg(&mut self, svg: impl Into<String>, name: Option<String>) {
		self.pending_actions.push(AiWorkbenchAction::ImportSvg { svg: svg.into(), name });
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
			let stale = !candidate.is_svg_draft()
				&& (candidate.status == AiCandidateStatus::Stale
					|| (candidate.status == AiCandidateStatus::Pending && revision.is_some_and(|active| !active.is_empty() && active != candidate.revision)));
			let texture = preview_texture(textures, ctx, candidate);
			(candidate, stale, texture)
		})
	}
}

fn rasterize_svg_thumbnail(svg: &str, max_width: u32, max_height: u32) -> Option<ColorImage> {
	let resolvers = usvg::Resolvers {
		// Disallow external `image_href` string resolution (e.g. local file paths) in AI SVG previews,
		// matching `editor`'s `parse_imported_svg_raw`.
		image_href: usvg::ImageHrefResolver {
			resolve_string: Box::new(|_, _, _| None),
			..Default::default()
		},
		..Default::default()
	};
	let tree = usvg::Tree::from_str(svg, &usvg::Options::default(), &resolvers).ok()?;
	let size = tree.size();
	let src_w = size.width().max(1.);
	let src_h = size.height().max(1.);
	let pad = 6.0_f32;
	let avail_w = (max_width as f32 - pad * 2.).max(1.);
	let avail_h = (max_height as f32 - pad * 2.).max(1.);
	let scale = (avail_w / src_w).min(avail_h / src_h);
	let tx = (max_width as f32 - src_w * scale) * 0.5;
	let ty = (max_height as f32 - src_h * scale) * 0.5;
	let mut pixmap = Pixmap::new(max_width, max_height)?;
	let transform = Transform::from_scale(scale, scale).post_translate(tx, ty);
	resvg::render(&tree, transform, &mut pixmap.as_mut());
	let rgba = pixmap.take_demultiplied();
	Some(ColorImage::from_rgba_unmultiplied([max_width as usize, max_height as usize], &rgba))
}

fn preview_texture(textures: &mut HashMap<String, TextureHandle>, ctx: &Context, candidate: &AiCandidate) -> Option<TextureHandle> {
	if let Some(existing) = textures.get(&candidate.id) {
		return Some(existing.clone());
	}
	let color_image = if let Some(png_bytes) = candidate.preview_png.as_deref() {
		let decoded = image::load_from_memory(png_bytes).ok()?.to_rgba8();
		let size = [decoded.width() as usize, decoded.height() as usize];
		ColorImage::from_rgba_unmultiplied(size, decoded.as_raw())
	} else if let Some(svg) = candidate.svg_source.as_deref() {
		rasterize_svg_thumbnail(svg, 220, 132)?
	} else {
		return None;
	};
	let texture = ctx.load_texture(format!("ai-candidate-preview-{}", candidate.id), color_image, TextureOptions::LINEAR);
	textures.insert(candidate.id.clone(), texture.clone());
	Some(texture)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn rasterize_svg_thumbnail_ignores_external_image_href() {
		// Create a real local 2x2 red PNG in a temp file so we can prove even an existing
		// local path is NOT read/rendered by `rasterize_svg_thumbnail`.
		let dir = tempfile::tempdir().expect("tempdir");
		let secret_png = dir.path().join("secret.png");
		let mut img = image::RgbaImage::new(2, 2);
		for p in img.pixels_mut() {
			*p = image::Rgba([255, 0, 0, 255]);
		}
		img.save(&secret_png).expect("save secret png");
		let secret_href = secret_png.to_string_lossy().replace('\\', "/");

		let svg = format!(
			r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100">
				<image href="C:/nonexistent/secret.png" x="0" y="0" width="100" height="100"/>
				<image href="{secret_href}" x="0" y="0" width="100" height="100"/>
				<path d="M 20 20 L 80 20 L 80 80 L 20 80 Z" fill="#1e88e5"/>
			</svg>"##
		);

		let rendered = rasterize_svg_thumbnail(&svg, 64, 64).expect("should rasterize vector path safely");
		assert_eq!(rendered.size, [64, 64]);

		// Center pixel should come from the blue vector path (#1e88e5), and no pixel should be pure red from secret.png.
		let center = rendered[(32, 32)];
		assert!(center.b() > 200 && center.r() < 80 && center.a() == 255, "unexpected center pixel: {center:?}");
		assert!(
			!rendered.pixels.iter().any(|p| p.r() > 200 && p.g() < 40 && p.b() < 40 && p.a() > 200),
			"external local image_href must not be loaded or rendered"
		);
	}
}
