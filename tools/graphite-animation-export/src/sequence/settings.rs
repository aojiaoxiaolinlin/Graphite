//! Shared JSON sequence settings for the command line and MCP.
use super::{SequenceExportOptions, SequenceFormat, SequencePlan};
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Clip {
	clip: String,
	start_frame: Option<u32>,
	end_frame: Option<u32>,
	step: Option<u32>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Settings {
	clip: Option<String>,
	clips: Option<Vec<Clip>>,
	format: SequenceFormat,
	start_frame: Option<u32>,
	end_frame: Option<u32>,
	scale: Option<f32>,
	transparent_background: Option<bool>,
	width: Option<u32>,
	height: Option<u32>,
	fps: Option<u32>,
	fps_denominator: Option<u32>,
	step: Option<u32>,
}

impl TryFrom<Settings> for SequencePlan {
	type Error = String;

	fn try_from(settings: Settings) -> Result<Self, String> {
		let options = |name: &str, start: Option<u32>, end: Option<u32>, step: Option<u32>| -> Result<SequenceExportOptions, String> {
			let start = start.or(settings.start_frame).ok_or("Missing startFrame")?;
			let end = end.or(settings.end_frame).ok_or("Missing endFrame")?;
			let mut opts = SequenceExportOptions::new(name, settings.format, start, end);
			opts.scale = settings.scale.unwrap_or(opts.scale);
			opts.transparent_background = settings.transparent_background.unwrap_or(opts.transparent_background);
			opts.width = settings.width.unwrap_or(opts.width);
			opts.height = settings.height.unwrap_or(opts.height);
			opts.fps = settings.fps.unwrap_or(opts.fps);
			opts.fps_denominator = settings.fps_denominator.unwrap_or(1);
			opts.step = step.or(settings.step).unwrap_or(1);
			Ok(opts)
		};
		match (&settings.clip, &settings.clips) {
			(Some(name), None) => Ok(SequencePlan::Single(options(name, None, None, None)?)),
			(None, Some(entries)) => Ok(SequencePlan::Batch(
				entries.iter().map(|c| options(&c.clip, c.start_frame, c.end_frame, c.step)).collect::<Result<_, String>>()?,
			)),
			_ => Err("Specify either clip or clips.".into()),
		}
	}
}
