//! Offline PNG and SVG frame sequence export pipeline.
//!
//! Renders compiled G2DA assets using the same vector path emission and `resvg`
//! rasterization semantics as `animation-render`, supporting frame ranges,
//! resolution scaling, and transparent or opaque backgrounds.

mod progress;
mod publish;
mod settings;

use crate::Result;
use crate::procedural_bake::{BakeDiagnostic, DiagnosticSeverity};
use crate::project;
use animation_asset::{Asset, FillRule, Segment, Value};
use animation_player::{Frame, Player};
use document_format::animation::Animation;
use graphene_cli::OpenedDocument;
pub use progress::{SequenceControl, SequenceProgress, SequenceState};
use resvg::{tiny_skia::Pixmap, usvg};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fmt::Write;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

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
			.filter(|c| matching_suffixes.iter().any(|suffix| c.name.ends_with(suffix) || c.name == suffix[1..]))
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

/// Explicit mode keeps a one-item batch distinct from a legacy flat sequence.
#[derive(Clone, Debug, Deserialize)]
#[serde(try_from = "settings::Settings")]
pub enum SequencePlan {
	Single(SequenceExportOptions),
	Batch(Vec<SequenceExportOptions>),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipSummary {
	pub clip: String,
	pub resolved_clip: String,
	pub directory: String,
	pub format: SequenceFormat,
	pub start_frame: u32,
	pub end_frame: u32,
	pub step: u32,
	pub fps: u32,
	pub fps_denominator: u32,
	pub frame_count: u64,
	pub width: u32,
	pub height: u32,
	pub elapsed_ms: u64,
	pub warnings: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchReport {
	pub output_dir: PathBuf,
	pub frame_count: u64,
	pub elapsed_ms: u64,
	pub clips: Vec<ClipSummary>,
	/// Project-wide bake diagnostics apply to the shared source, not a specific frame.
	pub diagnostics: Vec<BakeDiagnostic>,
}

impl BatchReport {
	pub fn single_report(&self) -> SequenceExportReport {
		let clip = &self.clips[0];
		let files = (clip.start_frame..=clip.end_frame)
			.step_by(clip.step as usize)
			.map(|frame| self.output_dir.join(frame_name(frame, clip.format)))
			.collect::<Vec<_>>();
		SequenceExportReport {
			output_dir: self.output_dir.clone(),
			clip: clip.resolved_clip.clone(),
			format: clip.format,
			start_frame: clip.start_frame,
			end_frame: clip.end_frame,
			frame_count: files.len(),
			width: clip.width,
			height: clip.height,
			files,
		}
	}
}

fn frame_name(frame: u32, format: SequenceFormat) -> String {
	format!("frame-{frame:06}.{}", format.extension())
}

/// Escape separators and dots (including "..") and avoid Windows device names.
fn directory(clip: &str) -> String {
	let mut name = String::new();
	for byte in clip.bytes() {
		if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_') {
			name.push(byte as char);
		} else {
			write!(name, "%{byte:02X}").unwrap();
		}
	}
	let upper = name.to_ascii_uppercase();
	if matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL") || (upper.len() == 4 && (upper.starts_with("COM") || upper.starts_with("LPT"))) {
		name.insert(0, '_');
	}
	name
}

impl SequencePlan {
	fn entries(&self) -> &[SequenceExportOptions] {
		match self {
			Self::Single(options) => std::slice::from_ref(options),
			Self::Batch(entries) => entries,
		}
	}

	pub fn validate(&self) -> std::result::Result<u64, String> {
		if self.entries().is_empty() {
			return Err("Select at least one clip.".into());
		}
		let mut names = HashSet::new();
		let mut total = 0;
		for options in self.entries() {
			options.validate_basic()?;
			if matches!(self, Self::Batch(_)) {
				let name = directory(&options.clip);
				if name.len() > 255 || !names.insert(name.to_ascii_lowercase()) {
					return Err(format!("Duplicate or too long clip directory '{name}'."));
				}
			}
			total += u64::from((options.end_frame - options.start_frame) / options.step) + 1;
		}
		Ok(total)
	}

	fn start(&self, output_dir: &Path, control: &SequenceControl) -> Result<()> {
		let total = self.validate()?;
		validate_output_dir(output_dir)?;
		let first = &self.entries()[0];
		control.begin(total, &first.clip, first.start_frame)
	}
}

/// Render one snapshot and stage every clip under the same temporary directory.
fn render(mut asset: Asset, animation: Option<&Animation>, diagnostics: Vec<BakeDiagnostic>, output_dir: &Path, plan: &SequencePlan, control: &SequenceControl) -> Result<BatchReport> {
	control.check()?;
	if let (SequencePlan::Batch(entries), Some(animation)) = (plan, animation)
		&& asset.root == "scene"
	{
		for options in entries {
			let resolved = resolve_project_clip_name(animation, &asset, &options.clip);
			let root = asset.definitions.iter_mut().find(|d| d.id == asset.root).ok_or("missing scene root")?;
			if root.clips.iter().any(|c| c.name == resolved) {
				continue;
			}
			let mut candidates = animation.clips.iter().filter(|(id, c)| id.0.to_string() == options.clip || c.name == options.clip);
			if let Some((&id, clip)) = candidates.next() {
				if candidates.next().is_some() {
					return Err(format!("Ambiguous clip '{}'. Specify its clip ID.", options.clip).into());
				}
				project::add_local_clip(root, id, clip);
			}
		}
	}
	let player = Player::compile(asset)?;
	let compiled = player.asset();
	let root = compiled
		.definitions
		.iter()
		.find(|d| d.id == compiled.root)
		.ok_or_else(|| format!("missing root definition '{}'", compiled.root))?;
	let batch = matches!(plan, SequencePlan::Batch(_));
	let mut clips = Vec::new();
	let mut files = Vec::new();
	fs::create_dir_all(output_dir).map_err(|err| format!("Output directory '{}' is not writable: {err}", output_dir.display()))?;
	let staging = tempfile::tempdir_in(output_dir).map_err(|err| format!("Output directory '{}' is not writable: {err}", output_dir.display()))?;
	let mut scratch = player.scratch();
	for options in plan.entries() {
		control.check()?;
		let started = Instant::now();
		let (width, height) = options.output_dimensions()?;
		let resolved_clip = animation.map_or_else(|| options.clip.clone(), |a| resolve_project_clip_name(a, compiled, &options.clip));
		let clip = root.clips.iter().find(|c| c.name == resolved_clip).ok_or_else(|| format!("unknown root clip '{}'", options.clip))?;
		// Divide once per absolute source frame, without rounding the initial sample or accumulating error.
		let ticks = u128::from(compiled.ticks_per_second) * u128::from(options.fps_denominator);
		let fps = u128::from(options.fps);
		let duration = u128::from(clip.duration) * fps;
		let max_frame = duration / ticks;
		if !options.looping && u128::from(options.end_frame) > max_frame {
			return Err(format!(
				"Invalid frame range: end frame ({}) exceeds clip '{}' length ({} frames at {}/{} fps).",
				options.end_frame, options.clip, max_frame, options.fps, options.fps_denominator
			)
			.into());
		}
		let mut instance = player.instance();
		for (name, value) in &options.parameters {
			instance.set_parameter(name, *value)?;
		}
		let dir = if batch { directory(&options.clip) } else { String::new() };
		if batch {
			fs::create_dir(staging.path().join(&dir))?;
		}
		let offset = files.len();
		for frame_index in (options.start_frame..=options.end_frame).step_by(options.step as usize) {
			control.sampling(&options.clip, frame_index)?;
			let mut elapsed = u128::from(frame_index) * ticks;
			if options.looping {
				elapsed %= duration;
			}
			let tick = (elapsed / fps) as f64 + (elapsed % fps) as f64 / f64::from(options.fps);
			let frame = instance.sample_into(&resolved_clip, tick, &mut scratch)?;
			let svg = render_frame_svg(frame, options, width, height)?;
			control.check()?;
			let bytes = match options.format {
				SequenceFormat::Png => render_svg_to_png(&svg, width, height)?,
				SequenceFormat::Svg => svg.into_bytes(),
			};
			control.check()?;
			let path = Path::new(&dir).join(frame_name(frame_index, options.format));
			fs::write(staging.path().join(&path), bytes)?;
			files.push(path);
			control.staged();
		}
		let mut warnings: Vec<_> = diagnostics.iter().filter(|d| d.severity != DiagnosticSeverity::Info).map(|d| d.message.clone()).collect();
		if resolved_clip == "scene" && options.clip != "scene" {
			warnings.push("Several placements matched. Exported the whole scene.".into());
		}
		clips.push(ClipSummary {
			clip: options.clip.clone(),
			resolved_clip,
			directory: dir,
			format: options.format,
			start_frame: options.start_frame,
			end_frame: options.end_frame,
			step: options.step,
			fps: options.fps,
			fps_denominator: options.fps_denominator,
			frame_count: (files.len() - offset) as u64,
			width,
			height,
			elapsed_ms: started.elapsed().as_millis() as u64,
			warnings,
		});
	}
	control.check()?;
	let report = BatchReport {
		output_dir: output_dir.to_owned(),
		frame_count: files.len() as u64,
		elapsed_ms: control.snapshot().elapsed_ms,
		clips,
		diagnostics,
	};
	if batch {
		fs::write(staging.path().join("manifest.json"), serde_json::to_vec_pretty(&report)?)?;
		files.push("manifest.json".into());
	}
	control.publishing()?;
	publish::publish(output_dir, staging, &files)?;
	Ok(report)
}

pub fn export_asset_plan(asset: Asset, output_dir: &Path, plan: &SequencePlan, control: &SequenceControl) -> Result<BatchReport> {
	export_baked_plan(asset, None, Vec::new(), output_dir, plan, control)
}

/// Export an already quantized asset with its original bake diagnostics.
pub fn export_baked_plan(asset: Asset, animation: Option<&Animation>, diagnostics: Vec<BakeDiagnostic>, output_dir: &Path, plan: &SequencePlan, control: &SequenceControl) -> Result<BatchReport> {
	let result = plan.start(output_dir, control).and_then(|()| render(asset, animation, diagnostics, output_dir, plan, control));
	control.finish(result)
}

pub async fn export_project_plan(animation: &Animation, doc: OpenedDocument, output_dir: &Path, plan: &SequencePlan, control: &SequenceControl) -> Result<BatchReport> {
	let result = async {
		plan.start(output_dir, control)?;
		let (decoded, report) = project::compiled_with_report(animation, doc).await?;
		render(decoded, Some(animation), report.diagnostics.diagnostics, output_dir, plan, control)
	}
	.await;
	control.finish(result)
}

pub fn export_asset_sequence(asset: Asset, output_dir: &Path, options: &SequenceExportOptions) -> Result<SequenceExportReport> {
	Ok(export_asset_plan(asset, output_dir, &SequencePlan::Single(options.clone()), &SequenceControl::default())?.single_report())
}

pub async fn export_project_sequence(animation: &Animation, doc: OpenedDocument, output_dir: &Path, options: &SequenceExportOptions) -> Result<SequenceExportReport> {
	Ok(export_project_plan(animation, doc, output_dir, &SequencePlan::Single(options.clone()), &SequenceControl::default())
		.await?
		.single_report())
}
