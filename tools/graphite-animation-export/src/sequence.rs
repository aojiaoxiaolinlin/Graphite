//! Offline PNG and SVG frame sequence export pipeline.
//!
//! Renders compiled G2DA assets using the same vector path emission and `resvg`
//! rasterization semantics as `animation-render`, supporting frame ranges,
//! resolution scaling, and transparent or opaque backgrounds.

use crate::Result;
use crate::project;
use animation_asset::{Asset, FillRule, Segment, Value};
use animation_player::{Frame, Player};
use document_format::animation::Animation;
use graphene_cli::OpenedDocument;
use resvg::{tiny_skia::Pixmap, usvg};
use serde::{Deserialize, Serialize};
use std::fmt::Write;
use std::fs;
use std::path::{Path, PathBuf};

fn one() -> u32 {
	1
}

pub const MAX_SCALE: f32 = 16.0;
pub const MIN_SCALE: f32 = 0.1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SequenceFormat {
	Png,
	Svg,
}

impl SequenceFormat {
	pub fn extension(self) -> &'static str {
		match self {
			Self::Png => "png",
			Self::Svg => "svg",
		}
	}
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SequenceExportOptions {
	pub clip: String,
	pub format: SequenceFormat,
	pub start_frame: u32,
	pub end_frame: u32,
	pub scale: f32,
	pub transparent_background: bool,
	pub width: u32,
	pub height: u32,
	pub x: i32,
	pub y: i32,
	/// Source frames per second, expressed as fps / fps_denominator.
	pub fps: u32,
	#[serde(default = "one")]
	pub fps_denominator: u32,
	/// Stride in source frames, anchored at start_frame. File names keep source indices.
	#[serde(default = "one")]
	pub step: u32,
	pub background_color: [u8; 4],
	pub looping: bool,
	#[serde(default)]
	pub parameters: Vec<(String, Value)>,
}

impl SequenceExportOptions {
	pub fn new(clip: impl Into<String>, format: SequenceFormat, start_frame: u32, end_frame: u32) -> Self {
		Self {
			clip: clip.into(),
			format,
			start_frame,
			end_frame,
			scale: 1.0,
			transparent_background: true,
			width: 512,
			height: 512,
			x: 0,
			y: 0,
			fps: 24,
			fps_denominator: 1,
			step: 1,
			background_color: [255, 255, 255, 255],
			looping: false,
			parameters: Vec::new(),
		}
	}

	pub fn output_dimensions(&self) -> std::result::Result<(u32, u32), String> {
		if !self.scale.is_finite() || self.scale < MIN_SCALE || self.scale > MAX_SCALE {
			return Err(format!("Invalid resolution scale {}: must be between {MIN_SCALE} and {MAX_SCALE}.", self.scale));
		}
		if self.width == 0 || self.height == 0 {
			return Err(format!("Invalid export dimensions {}x{}: width and height must be positive.", self.width, self.height));
		}
		let scaled_width = (f64::from(self.width) * f64::from(self.scale)).round();
		let scaled_height = (f64::from(self.height) * f64::from(self.scale)).round();
		if !scaled_width.is_finite() || !scaled_height.is_finite() || scaled_width < 1.0 || scaled_height < 1.0 || scaled_width > f64::from(u32::MAX) || scaled_height > f64::from(u32::MAX) {
			return Err("Scaled export dimensions are out of range.".into());
		}
		Ok((scaled_width as u32, scaled_height as u32))
	}

	pub fn validate_basic(&self) -> std::result::Result<(u32, u32), String> {
		if self.clip.trim().is_empty() {
			return Err("Select an animation clip to export.".into());
		}
		if self.start_frame > self.end_frame {
			return Err(format!(
				"Invalid frame range: start frame ({}) must be less than or equal to end frame ({}).",
				self.start_frame, self.end_frame
			));
		}
		if self.step == 0 {
			return Err("Frame step must be at least one.".into());
		}
		if self.fps == 0 || self.fps_denominator == 0 {
			return Err("Invalid frame rate: FPS must be greater than zero.".into());
		}
		self.output_dimensions()
	}
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SequenceExportReport {
	pub output_dir: PathBuf,
	pub clip: String,
	pub format: SequenceFormat,
	pub start_frame: u32,
	pub end_frame: u32,
	pub frame_count: usize,
	pub width: u32,
	pub height: u32,
	pub files: Vec<PathBuf>,
}

fn paint(svg: &mut String, property: &str, [r, g, b, a]: [u8; 4]) -> std::fmt::Result {
	write!(svg, r##" {property}="#{r:02x}{g:02x}{b:02x}" {property}-opacity="{}""##, f64::from(a) / 255.)
}

pub fn render_frame_svg(frame: &Frame, options: &SequenceExportOptions, out_width: u32, out_height: u32) -> Result<String> {
	render_view(
		frame,
		[options.x.into(), options.y.into(), options.width.into(), options.height.into()],
		out_width,
		out_height,
		(!options.transparent_background).then_some(options.background_color),
	)
}

pub(crate) fn render_view(frame: &Frame, [x, y, width, height]: [f64; 4], out_width: u32, out_height: u32, background: Option<[u8; 4]>) -> Result<String> {
	let mut svg = format!(
		r#"<svg xmlns="http://www.w3.org/2000/svg" width="{out_width}" height="{out_height}" viewBox="{x} {y} {width} {height}">
"#
	);
	if let Some([r, g, b, a]) = background {
		writeln!(
			svg,
			r##"<rect x="{x}" y="{y}" width="{width}" height="{height}" fill="#{r:02x}{g:02x}{b:02x}" fill-opacity="{}"/>"##,
			f64::from(a) / 255.
		)?;
	}
	for slot in frame.poses().flat_map(|pose| pose.slots()) {
		let point = |index: u32| {
			let p = slot.points[index as usize];
			format!("{} {}", p.x, p.y)
		};
		for path in slot.paths {
			let rule = match path.fill_rule {
				FillRule::NonZero => "nonzero",
				FillRule::EvenOdd => "evenodd",
			};
			write!(svg, r#"<path fill-rule="{rule}""#)?;
			if let Some(fill) = path.fill {
				paint(&mut svg, "fill", fill)?;
			} else {
				svg.push_str(r#" fill="none""#);
			}
			if let Some(stroke) = &path.stroke {
				paint(&mut svg, "stroke", stroke.color)?;
				let width = stroke.width * slot.world.matrix2.determinant().abs().sqrt();
				write!(svg, r#" stroke-width="{width}""#)?;
			}
			svg.push_str(r#" d=""#);
			for contour in &path.contours {
				write!(svg, "M{}", point(contour.start))?;
				for &segment in &contour.segments {
					match segment {
						Segment::Line { to } => write!(svg, "L{}", point(to))?,
						Segment::Quadratic { control, to } => write!(svg, "Q{} {}", point(control), point(to))?,
						Segment::Cubic { control1, control2, to } => write!(svg, "C{} {} {}", point(control1), point(control2), point(to))?,
					}
				}
				if contour.closed {
					svg.push('Z');
				}
			}
			svg.push_str("\"/>\n");
		}
	}
	svg.push_str("</svg>\n");
	Ok(svg)
}

pub fn render_svg_to_png(svg: &str, width: u32, height: u32) -> Result<Vec<u8>> {
	Ok(rasterize(svg, width, height)?.encode_png()?)
}

pub(crate) fn rasterize(svg: &str, width: u32, height: u32) -> Result<Pixmap> {
	let tree = usvg::Tree::from_str(svg, &usvg::Options::default(), &usvg::Resolvers::default())?;
	let mut pixmap = Pixmap::new(width, height).ok_or("invalid raster dimensions")?;
	resvg::render(&tree, Default::default(), &mut pixmap.as_mut());
	Ok(pixmap)
}

pub fn validate_output_dir(output_dir: &Path) -> std::result::Result<(), String> {
	if output_dir.as_os_str().is_empty() {
		return Err("Select an output directory for the sequence.".into());
	}
	if output_dir.exists() && !output_dir.is_dir() {
		return Err(format!("Output path '{}' is not a directory.", output_dir.display()));
	}
	Ok(())
}

/// Export an inclusive frame range `[start_frame, end_frame]` from a compiled G2DA asset.
///
/// All frames are rendered into a staging directory inside `output_dir` and moved into place
/// only after every frame succeeds, so failures never leave partial sequences behind.
pub fn export_asset_sequence(asset: Asset, output_dir: &Path, options: &SequenceExportOptions) -> Result<SequenceExportReport> {
	let (out_width, out_height) = options.validate_basic().map_err(std::io::Error::other)?;
	validate_output_dir(output_dir).map_err(std::io::Error::other)?;

	let player = Player::compile(asset)?;
	let compiled = player.asset();
	let root = compiled
		.definitions
		.iter()
		.find(|d| d.id == compiled.root)
		.ok_or_else(|| format!("missing root definition '{}'", compiled.root))?;
	let clip = root.clips.iter().find(|c| c.name == options.clip).ok_or_else(|| format!("unknown root clip '{}'", options.clip))?;

	// Each product has at most three u32 factors. Divide once per absolute frame,
	// never accumulating a rounded step or rounding the first sample to a grid.
	let ticks = u128::from(compiled.ticks_per_second) * u128::from(options.fps_denominator);
	let fps = u128::from(options.fps);
	let duration = u128::from(clip.duration) * fps;
	if !options.looping {
		let max_frame = duration / ticks;
		if u128::from(options.end_frame) > max_frame {
			return Err(format!(
				"Invalid frame range: end frame ({}) exceeds clip '{}' length ({} frames at {}/{} fps).",
				options.end_frame, options.clip, max_frame, options.fps, options.fps_denominator
			)
			.into());
		}
	}

	let mut instance = player.instance();
	for (name, value) in &options.parameters {
		instance.set_parameter(name, *value)?;
	}

	fs::create_dir_all(output_dir).map_err(|err| format!("Output directory '{}' is not writable: {err}", output_dir.display()))?;
	let staging = tempfile::tempdir_in(output_dir).map_err(|err| format!("Output directory '{}' is not writable: {err}", output_dir.display()))?;

	let mut staged_names = Vec::new();
	let mut scratch = player.scratch();
	for frame_index in (options.start_frame..=options.end_frame).step_by(options.step as usize) {
		let mut elapsed = u128::from(frame_index) * ticks;
		if options.looping {
			elapsed %= duration;
		}
		let tick = (elapsed / fps) as f64 + (elapsed % fps) as f64 / f64::from(options.fps);
		let frame = instance.sample_into(&options.clip, tick, &mut scratch)?;
		let svg = render_frame_svg(frame, options, out_width, out_height)?;
		let file_name = format!("frame-{frame_index:06}.{}", options.format.extension());
		let staged_path = staging.path().join(&file_name);
		match options.format {
			SequenceFormat::Png => {
				let png_bytes = render_svg_to_png(&svg, out_width, out_height)?;
				fs::write(&staged_path, png_bytes)?;
			}
			SequenceFormat::Svg => {
				fs::write(&staged_path, svg)?;
			}
		}
		staged_names.push(file_name);
	}

	let mut files = Vec::with_capacity(staged_names.len());
	for file_name in staged_names {
		let src = staging.path().join(&file_name);
		let dst = output_dir.join(&file_name);
		fs::rename(&src, &dst)?;
		files.push(dst);
	}

	Ok(SequenceExportReport {
		output_dir: output_dir.to_path_buf(),
		clip: options.clip.clone(),
		format: options.format,
		start_frame: options.start_frame,
		end_frame: options.end_frame,
		frame_count: files.len(),
		width: out_width,
		height: out_height,
		files,
	})
}

/// Resolve an editor-visible clip name (such as `"swing"` from the timeline panel) against the
/// compiled G2DA root definition (`scene` / `<instanceId>/<clipId>`).
fn resolve_project_clip_name(animation: &Animation, asset: &Asset, requested: &str) -> String {
	let Some(root) = asset.definitions.iter().find(|d| d.id == asset.root) else {
		return requested.to_string();
	};
	if root.clips.iter().any(|c| c.name == requested) {
		return requested.to_string();
	}
	let matching_suffixes: Vec<String> = animation.clips.iter().filter(|(_, clip)| clip.name == requested).map(|(id, _)| format!("/{}", id.0)).collect();
	if !matching_suffixes.is_empty() {
		let matching_root_clips: Vec<&str> = root
			.clips
			.iter()
			.filter(|c| matching_suffixes.iter().any(|suffix| c.name.ends_with(suffix)))
			.map(|c| c.name.as_str())
			.collect();
		if matching_root_clips.len() == 1 {
			return matching_root_clips[0].to_string();
		}
		if matching_root_clips.len() > 1 && root.clips.iter().any(|c| c.name == "scene") {
			return "scene".to_string();
		}
	}
	requested.to_string()
}

/// Compile an editor project document to G2DA v1 (including post-quantization validation)
/// and export the requested PNG or SVG frame sequence.
pub async fn export_project_sequence(animation: &Animation, doc: OpenedDocument, output_dir: &Path, options: &SequenceExportOptions) -> Result<SequenceExportReport> {
	options.validate_basic().map_err(std::io::Error::other)?;
	validate_output_dir(output_dir).map_err(std::io::Error::other)?;

	let decoded = project::compiled_asset(animation, doc).await?;
	let mut resolved = options.clone();
	resolved.clip = resolve_project_clip_name(animation, &decoded, &options.clip);
	export_asset_sequence(decoded, output_dir, &resolved)
}
