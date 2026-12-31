use super::TypesettingConfig;
use super::path_builder::PathBuilder;
use core::cell::RefCell;
use core_types::list::List;
use glam::DVec2;
use graphene_resource::{Resource, ResourceHash};
use parley::fontique::{Blob, FamilyId, FontInfo};
use parley::{AlignmentOptions, FontContext, GlyphRun, Layout, LayoutContext, LineHeight, OverflowWrap, PositionedLayoutItem, StyleProperty};
use std::collections::HashMap;
use vector_types::Vector;

thread_local! {
	static THREAD_TEXT: RefCell<TextContext> = RefCell::new(TextContext::default());
}

/// Why a styled string can't be converted to vector paths.
#[derive(Debug, thiserror::Error)]
pub enum TextToVectorError {
	#[error("The font is not a readable font file")]
	UnreadableFont,
	#[error("The font has a glyph that can't be drawn: {0}")]
	UndrawableGlyph(#[source] skrifa::outline::DrawError),
	#[error("The font has no vector outlines for some glyphs")]
	MissingOutline,
	#[error("The `{0}` attribute has the wrong type to use for text")]
	MistypedAttribute(&'static str),
}

/// Iterates the glyph runs of a laid-out text in reading order, computing each line's last-line alignment correction
/// (`x_offset` and per-space `space_extra`) and skipping runs clipped by `max_height`. Shared by the vector shaper and the
/// SVG/Vello text renderers so the alignment logic lives in one place.
pub fn for_each_styled_glyph_run(layout: &Layout<()>, text: &str, typesetting: TypesettingConfig, mut visit: impl FnMut(&GlyphRun<'_, ()>, f32, f32)) {
	let alignment_width = typesetting.max_width.map(|w| w as f32).unwrap_or_else(|| layout.full_width());
	let last_line_correction = typesetting.align.last_line_correction();

	for line in layout.lines() {
		let range = line.text_range();
		// Parley always includes a hard-break `\n` as the last byte of the preceding line's range, so the line is at the end of
		// a paragraph if it's the very last line of the buffer or its text ends with `\n`.
		let is_last_para_line = range.end == text.len() || text.get(range.clone()).is_some_and(|s| s.ends_with('\n'));

		let mut x_offset = 0.;
		let mut space_extra = 0.;

		if is_last_para_line && let Some(correction) = last_line_correction {
			let metrics = line.metrics();
			let content_advance = metrics.advance - metrics.hanging_advance;
			let free_space = alignment_width - content_advance;

			match correction {
				parley::Alignment::Center => x_offset = free_space * 0.5,
				parley::Alignment::Right => x_offset = free_space,
				parley::Alignment::Justify => {
					// Exclude trailing-whitespace clusters from the divisor so the redistribution stretches only the internal spaces.
					// Parley's `trailing_whitespace` is in advance units, not bytes, so we re-derive the byte boundary here to filter cluster ranges.
					let line_text = text.get(range.clone()).unwrap_or("");
					let trailing_len = line_text.len() - line_text.trim_end().len();
					let visible_end_index = range.end - trailing_len;

					let space_count: usize = line
						.runs()
						.map(|run| run.clusters().filter(|c| c.is_space_or_nbsp() && c.text_range().start < visible_end_index).count())
						.sum();
					if space_count > 0 {
						space_extra = free_space / space_count as f32;
					}
				}
				_ => {}
			}
		}

		for item in line.items() {
			if let PositionedLayoutItem::GlyphRun(glyph_run) = item
				&& typesetting.max_height.filter(|&max_height| glyph_run.baseline() > max_height as f32).is_none()
			{
				visit(&glyph_run, x_offset, space_extra);
			}
		}
	}
}

/// Unified thread-local text processing context that combines font and layout management
/// for efficient text rendering operations.
#[derive(Default)]
pub struct TextContext {
	font_context: FontContext,
	layout_context: LayoutContext<()>,
	font_info_cache: HashMap<ResourceHash, (FamilyId, FontInfo)>,
	cjk_fallback_family: Option<Option<String>>,
}

#[cfg(not(target_arch = "wasm32"))]
static SYSTEM_CJK_FONT_RESOURCE: std::sync::LazyLock<Option<Resource>> = std::sync::LazyLock::new(|| {
	let mut candidates: Vec<std::path::PathBuf> = Vec::new();
	if let Ok(custom) = std::env::var("GRAPHITE_CJK_FONT_PATH") {
		let trimmed = custom.trim();
		if !trimmed.is_empty() {
			candidates.push(std::path::PathBuf::from(trimmed));
		}
	}
	#[cfg(target_os = "linux")]
	{
		for path in [
			"/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
			"/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
			"/usr/share/fonts/google-noto-cjk/NotoSansCJK-Regular.ttc",
			"/usr/share/fonts/opentype/noto/NotoSansCJKsc-Regular.otf",
			"/usr/share/fonts/opentype/source-han-sans/SourceHanSansCN-Regular.otf",
			"/usr/share/fonts/truetype/wqy/wqy-microhei.ttc",
			"/usr/share/fonts/truetype/wqy/wqy-zenhei.ttc",
			"/usr/share/fonts/truetype/droid/DroidSansFallbackFull.ttf",
			"/mnt/c/Windows/Fonts/msyh.ttc",
			"/mnt/c/Windows/Fonts/simhei.ttf",
		] {
			candidates.push(std::path::PathBuf::from(path));
		}
	}
	#[cfg(target_os = "macos")]
	{
		for path in [
			"/System/Library/Fonts/PingFang.ttc",
			"/System/Library/Fonts/Hiragino Sans GB.ttc",
			"/System/Library/Fonts/STHeiti Medium.ttc",
		] {
			candidates.push(std::path::PathBuf::from(path));
		}
	}
	#[cfg(target_os = "windows")]
	{
		for path in [r"C:\Windows\Fonts\msyh.ttc", r"C:\Windows\Fonts\simhei.ttf", r"C:\Windows\Fonts\simsun.ttc"] {
			candidates.push(std::path::PathBuf::from(path));
		}
	}
	for path in candidates {
		if let Ok(bytes) = std::fs::read(&path)
			&& !bytes.is_empty()
		{
			return Some(Resource::new(bytes));
		}
	}
	None
});

impl TextContext {
	/// Access the thread-local TextContext instance for text processing operations
	pub fn with_thread_local<F, R>(f: F) -> R
	where
		F: FnOnce(&mut TextContext) -> R,
	{
		THREAD_TEXT.with_borrow_mut(f)
	}

	fn cjk_fallback_family(&mut self) -> Option<String> {
		if let Some(cached) = &self.cjk_fallback_family {
			return cached.clone();
		}
		#[cfg(not(target_arch = "wasm32"))]
		let family = SYSTEM_CJK_FONT_RESOURCE.as_ref().and_then(|resource| self.get_font_info(resource)).map(|(name, _)| name);
		#[cfg(target_arch = "wasm32")]
		let family = None;
		self.cjk_fallback_family = Some(family.clone());
		family
	}

	/// Get or cache font information for the given font resource.
	fn get_font_info(&mut self, font: &Resource) -> Option<(String, FontInfo)> {
		let hash = font.hash();
		if let Some((family_id, font_info)) = self.font_info_cache.get(&hash)
			&& let Some(family_name) = self.font_context.collection.family_name(*family_id)
		{
			return Some((family_name.to_string(), font_info.clone()));
		}

		let families = self.font_context.collection.register_fonts(Blob::new(font.into()), None);

		families.first().and_then(|(family_id, fonts_info)| {
			fonts_info.first().and_then(|font_info| {
				self.font_context.collection.family_name(*family_id).map(|family_name| {
					self.font_info_cache.insert(hash, (*family_id, font_info.clone()));
					(family_name.to_string(), font_info.clone())
				})
			})
		})
	}

	/// Create a text layout from the given font resource and typesetting configuration.
	pub fn layout_text(&mut self, text: &str, font: &Resource, typesetting: TypesettingConfig) -> Option<Layout<()>> {
		let (font_family, font_info) = self.get_font_info(font)?;
		let cjk_fallback = if text.is_ascii() { None } else { self.cjk_fallback_family() };

		const DISPLAY_SCALE: f32 = 1.;
		let mut builder = self.layout_context.ranged_builder(&mut self.font_context, text, DISPLAY_SCALE, false);

		builder.push_default(StyleProperty::FontSize(typesetting.font_size as f32));
		builder.push_default(StyleProperty::LetterSpacing(typesetting.letter_spacing as f32));
		if let Some(cjk_family) = cjk_fallback.filter(|cjk| cjk != &font_family) {
			builder.push_default(StyleProperty::FontFamily(parley::FontFamily::List(std::borrow::Cow::Owned(vec![
				parley::FontFamilyName::Named(std::borrow::Cow::Owned(font_family)),
				parley::FontFamilyName::Named(std::borrow::Cow::Owned(cjk_family)),
			]))));
		} else {
			builder.push_default(StyleProperty::FontFamily(parley::FontFamily::Single(parley::FontFamilyName::Named(std::borrow::Cow::Owned(
				font_family,
			)))));
		}
		builder.push_default(StyleProperty::FontWeight(font_info.weight()));
		builder.push_default(StyleProperty::FontStyle(font_info.style()));
		builder.push_default(StyleProperty::FontWidth(font_info.width()));
		builder.push_default(LineHeight::FontSizeRelative(typesetting.line_height_ratio as f32));
		builder.push_default(StyleProperty::OverflowWrap(OverflowWrap::BreakWord));

		let mut layout: Layout<()> = builder.build(text);

		layout.break_all_lines(typesetting.max_width.map(|mw| mw as f32));
		layout.align(typesetting.align.into(), AlignmentOptions::default());

		Some(layout)
	}

	/// Convert text to vector paths using the specified font and typesetting configuration
	pub fn to_path(&mut self, text: &str, font: &Resource, typesetting: TypesettingConfig, per_glyph_items: bool) -> Result<List<Vector>, TextToVectorError> {
		let layout = self.layout_text(text, font, typesetting).ok_or(TextToVectorError::UnreadableFont)?;

		let text_frame_size = DVec2::new(
			typesetting.max_width.unwrap_or_else(|| layout.full_width() as f64),
			typesetting.max_height.unwrap_or_else(|| layout.height() as f64),
		);

		// First glyph offset (pre-height-filter) so the empty placeholder item in `per_glyph_items`
		// mode keeps the same item 0's transform, preventing `local_transforms` from jumping mid-drag
		let first_glyph_offset = layout
			.lines()
			.flat_map(|line| line.items())
			.find_map(|item| match item {
				PositionedLayoutItem::GlyphRun(run) => run.glyphs().next().map(|glyph| DVec2::new((run.offset() + glyph.x) as f64, (run.baseline() - glyph.y) as f64)),
				_ => None,
			})
			.unwrap_or_default();

		let mut path_builder = PathBuilder::new(per_glyph_items, layout.scale() as f64, text_frame_size, first_glyph_offset);

		let mut drawn = Ok(());
		for_each_styled_glyph_run(&layout, text, typesetting, |glyph_run, x_offset, space_extra| {
			if drawn.is_ok() {
				drawn = path_builder.render_glyph_run(glyph_run, typesetting.letter_tilt, per_glyph_items, x_offset, space_extra);
			}
		});
		drawn?;

		Ok(path_builder.finalize())
	}

	/// Calculate the bounding box of text using the specified font and typesetting configuration
	pub fn bounding_box(&mut self, text: &str, font: &Resource, typesetting: TypesettingConfig, for_clipping_test: bool) -> DVec2 {
		let Some(layout) = self.layout_text(text, font, typesetting) else {
			return DVec2::ZERO;
		};

		let layout_width = layout.full_width() as f64;
		let layout_height = layout.height() as f64;

		if for_clipping_test {
			return DVec2::new(layout_width, layout_height);
		}

		let width = typesetting.max_width.unwrap_or(layout_width);
		let height = typesetting.max_height.unwrap_or(layout_height);

		DVec2::new(width, height)
	}

	/// Check if text lines are being clipped due to height constraints
	pub fn lines_clipping(&mut self, text: &str, font: &Resource, typesetting: TypesettingConfig) -> bool {
		let Some(max_height) = typesetting.max_height else { return false };
		let bounds = self.bounding_box(text, font, typesetting, true);
		max_height < bounds.y
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::FALLBACK_FONT_RESOURCE;

	#[test]
	fn cjk_canvas_text_resolves_glyph_outlines_with_system_fallback() {
		#[cfg(not(target_arch = "wasm32"))]
		if SYSTEM_CJK_FONT_RESOURCE.is_none() {
			return;
		}
		let mut context = TextContext::default();
		let text = "中文画布测试";
		let bounds = context.bounding_box(text, &FALLBACK_FONT_RESOURCE, TypesettingConfig::default(), false);
		assert!(bounds.x > 0. && bounds.y > 0., "expected positive bounds for CJK text, got {bounds:?}");

		let paths = context
			.to_path(text, &FALLBACK_FONT_RESOURCE, TypesettingConfig::default(), false)
			.expect("CJK canvas text should shape to vector paths");
		assert!(!paths.is_empty(), "expected non-empty vector outlines for CJK canvas text");
	}
}
