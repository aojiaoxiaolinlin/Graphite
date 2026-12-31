use super::{Inspector, Message, Parameters, Ui, WorkbenchIcon, controls, heading, preview::Pose, tokens};
use crate::{SequenceExportFormat, SequenceExportRequest};
use egui::DragValue;
use graphite_editor::messages::animation::panel::{Parameter, ParameterValue, Timebase};

#[derive(Clone)]
struct Settings {
	format: Option<SequenceExportFormat>,
	start: u32,
	end: u32,
	step: u32,
	width: u32,
	height: u32,
	transparent: bool,
	scene: bool,
}

impl Settings {
	fn new(last: u32) -> Self {
		Self {
			format: None,
			start: 0,
			end: last,
			step: 1,
			width: 512,
			height: 512,
			transparent: true,
			scene: false,
		}
	}

	/// The desktop writer accepts consecutive samples at an integer output rate.
	/// Map only exact source grids. Never truncate rational rates or shift the first pose.
	fn samples(&self, timebase: Timebase, duration: u32) -> Result<(u32, u32, u32), &'static str> {
		if self.start > self.end {
			return Err("timeline.seq_invalid_range");
		}
		if self.end > duration.saturating_sub(1) / timebase.ticks_per_frame() {
			return Err("timeline.seq_range_exceeds");
		}
		let rate = timebase.fps();
		let divisor = rate.q.checked_mul(self.step).filter(|&n| n != 0 && rate.p.is_multiple_of(n)).ok_or("export.bad_rate")?;
		if !self.start.is_multiple_of(self.step) {
			return Err("export.bad_start");
		}
		Ok((self.start / self.step, self.end / self.step, rate.p / divisor))
	}
}

#[derive(Clone, Default)]
struct Preview {
	params: Parameters,
	skin: Option<String>,
}

pub(super) enum Request {
	Asset,
	Sequence(SequenceExportRequest),
}

fn runtime(ui: &mut Ui, inspector: &Inspector) {
	let tr = |key| inspector.tr(key);
	let clip = inspector.clip;
	let id = inspector.id.with("runtime");
	let mut preview = ui.data(|data| data.get_temp::<Preview>(id)).unwrap_or_default();
	let params = inspector.parameters();
	preview.params.retain(|name, value| clip.rig.parameters.get(name).is_some_and(|p| p.accepts(*value)));
	preview.skin = preview.skin.filter(|skin| clip.rig.skins.contains_key(skin));
	controls::group(ui, tokens::SURFACE_HEADER, |ui| {
		ui.horizontal_wrapped(|ui| {
			heading(ui, WorkbenchIcon::Play, tr("export.preview"));
			if controls::compact_button(ui, tr("export.reset"), false).clicked() {
				preview = Preview::default();
			}
		});
		for (name, parameter) in &clip.rig.parameters {
			ui.push_id(name, |ui| {
				let mut value = preview.params.get(name).copied().unwrap_or(params[name]);
				let changed = match (&mut value, parameter) {
					(ParameterValue::Scalar(v), Parameter::Scalar { range, .. }) => {
						ui.horizontal_wrapped(|ui| {
							ui.add_sized([ui.available_width().min(64.), tokens::ROW_HEIGHT], egui::Label::new(name).truncate()).on_hover_text(name);
							if let Some([start, end]) = range {
								ui.spacing_mut().slider_width = (ui.available_width() - 80.).clamp(48., 140.);
								let response = ui.add(egui::Slider::new(v, *start..=*end).show_value(false).max_decimals(3)).accessible_name(name);
								let number = ui.add(DragValue::new(v).range(*start..=*end).speed(0.01)).accessible_name(name);
								response.changed() || number.changed()
							} else {
								ui.add(DragValue::new(v).speed(0.05)).accessible_name(name).changed()
							}
						})
						.inner
					}
					(ParameterValue::Bool(v), _) => ui.checkbox(v, name).changed(),
					_ => false,
				};
				if changed {
					preview.params.insert(name.clone(), value);
				}
			});
		}
		if !clip.rig.skins.is_empty() {
			ui.horizontal_wrapped(|ui| {
				ui.label(tr("export.skin"));
				if controls::compact_button(ui, tr("export.base"), preview.skin.is_none()).clicked() {
					preview.skin = None;
				}
				for skin in clip.rig.skins.keys() {
					if controls::compact_button(ui, skin, preview.skin.as_ref() == Some(skin)).clicked() {
						preview.skin = Some(skin.clone());
					}
				}
			});
		}
		let mut live = params;
		live.extend(preview.params.clone());
		let mut pose = Pose::sample(clip, &live, inspector.view.tick, preview.skin.as_deref());
		pose.solve(clip, &live, None);
		pose.paint(ui, clip, "", true, false);
		for (name, value) in pose.outputs {
			ui.horizontal_wrapped(|ui| {
				ui.label(name);
				controls::readout(ui, &format!("{value:.3}"), "-0.000", tokens::FONT_MD, tokens::ACCENT_PRIMARY);
			});
		}
		for (slot, attachment) in pose.slots {
			ui.label(format!("{} → {}", slot.slot, attachment.unwrap_or(tr("timeline.hidden"))));
		}
		if !clip.rig.parameters.is_empty() || !clip.rig.skins.is_empty() {
			ui.colored_label(tokens::TEXT_MUTED, tr("export.preview_hint"));
		}
	});
	ui.data_mut(|data| data.insert_temp(id, preview));
}

pub(super) fn show(ui: &mut Ui, inspector: &Inspector, commands: &mut Vec<Message>) -> Option<Request> {
	let tr = |key| inspector.tr(key);
	let clip = inspector.clip;
	let document_id = inspector.panel.document_id;
	let timebase = inspector.panel.timebase;
	let last_frame = |duration: u32| duration.saturating_sub(1) / timebase.ticks_per_frame();
	let mut duration = clip.duration;
	let id = inspector.id.with("export");
	let mut settings = ui.data(|data| data.get_temp::<Settings>(id)).unwrap_or_else(|| Settings::new(last_frame(clip.duration)));
	let roots = inspector.panel.instances.iter().filter(|i| i.parent_definition_id.is_none()).collect::<Vec<_>>();
	if roots.is_empty() {
		settings.scene = false;
	}
	let mut request = None;
	controls::group(ui, tokens::SURFACE_PANEL, |ui| {
		super::clip_picker(ui, inspector.panel, inspector.view, commands);
		let rate = timebase.fps();
		let fps = if rate.q == 1 { rate.p.to_string() } else { format!("{}/{}", rate.p, rate.q) };
		ui.monospace(format!("{fps} fps · {} tick/s", timebase.ticks_per_second()));
		heading(ui, WorkbenchIcon::Keyframe, tr("timeline.seq_format"));
		ui.horizontal_wrapped(|ui| {
			for (format, label) in [
				(None, "G2DA v1"),
				(Some(SequenceExportFormat::Png), tr("timeline.seq_format_png")),
				(Some(SequenceExportFormat::Svg), tr("timeline.seq_format_svg")),
			] {
				if controls::compact_button(ui, label, settings.format == format).clicked() {
					settings.format = format;
				}
			}
		});
		if settings.format.is_some() {
			let changed = !roots.is_empty() && ui.checkbox(&mut settings.scene, tr("export.scene")).changed();
			if settings.scene {
				// The exporter builds the scene clip from the longest root placement.
				duration = roots
					.iter()
					.map(|i| inspector.panel.clips.iter().find(|c| Some(c.clip_id) == i.clip_id).map_or(timebase.ticks_per_frame(), |c| c.duration))
					.max()
					.unwrap_or(1);
			}
			let last = last_frame(duration);
			if changed {
				settings.end = last;
			}
			ui.horizontal_wrapped(|ui| {
				for (label, value) in [("export.start", &mut settings.start), ("export.end", &mut settings.end), ("export.step", &mut settings.step)] {
					ui.label(tr(label));
					let range = if label == "export.step" { 1..=last.max(1) } else { 0..=last };
					ui.add(DragValue::new(value).range(range)).accessible_name(tr(label));
				}
			});
			ui.horizontal_wrapped(|ui| {
				ui.label(tr("timeline.seq_dimensions"));
				ui.add(DragValue::new(&mut settings.width).range(1..=16384)).accessible_name(tr("export.width"));
				ui.label("×");
				ui.add(DragValue::new(&mut settings.height).range(1..=16384)).accessible_name(tr("export.height"));
			});
			ui.checkbox(&mut settings.transparent, tr("timeline.seq_transparent"));
		}
	});

	runtime(ui, inspector);
	controls::group(ui, tokens::SURFACE_PANEL, |ui| {
		heading(ui, WorkbenchIcon::Override, tr("export.diagnostics"));
		// Match the root and clip names emitted by the project exporter. With no scene
		// placements, a single definition is itself the root of the exported asset.
		let root = roots.iter().find(|i| i.clip_id == Some(clip.clip_id) && inspector.path == [i.instance_id]);
		let result = match settings.format {
			_ if roots.is_empty() && inspector.panel.definitions.len() != 1 => Err("export.no_placement"),
			None => {
				ui.label(tr("export.asset_scope"));
				ui.monospace(format!(
					"{} {} · {} {}",
					inspector.panel.definitions.len(),
					tr("symbols.definitions"),
					inspector.panel.clips.len(),
					tr("symbols.clips")
				));
				Ok(Request::Asset)
			}
			Some(_) if !roots.is_empty() && !settings.scene && root.is_none() => Err("export.root"),
			Some(format) => settings.samples(timebase, duration).map(|(start_frame, end_frame, fps)| {
				let clip_name = if settings.scene {
					"scene".to_owned()
				} else if let Some(instance) = root {
					format!("{}/{}", instance.instance_id.0, clip.clip_id.0)
				} else {
					clip.clip_id.0.to_string()
				};
				if settings.step > 1 {
					ui.monospace(format!("{}  {start_frame:06} – {end_frame:06}", tr("export.files")));
				}
				ui.monospace(format!("{} {} · {fps} fps · {}×{}", end_frame - start_frame + 1, tr("export.frames"), settings.width, settings.height));
				Request::Sequence(SequenceExportRequest {
					document_id,
					clip_name,
					format,
					start_frame,
					end_frame,
					scale: 1.,
					transparent_background: settings.transparent,
					fps,
					width: settings.width,
					height: settings.height,
				})
			}),
		};
		if let Err(error) = &result {
			ui.colored_label(tokens::ERROR, tr(error));
		} else {
			ui.colored_label(tokens::SUCCESS, tr("export.ready"));
		}
		let action = if settings.format.is_some() { "timeline.seq_choose_folder" } else { "action.export_g2da" };
		if ui.add_enabled_ui(result.is_ok(), |ui| controls::compact_button(ui, tr(action), false)).inner.clicked() {
			request = result.ok();
		}
	});
	ui.data_mut(|data| data.insert_temp(id, settings));
	request
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn exact_samples_reject_fractional_rates_and_out_of_range_frames() {
		let mut settings = Settings::new(23);
		assert_eq!(settings.samples(Timebase::new(24_000, 24_000, 1001).unwrap(), 24_024), Err("export.bad_rate"));
		let rate = Timebase::new(24_000, 24, 1).unwrap();
		settings.step = 5;
		assert_eq!(settings.samples(rate, 24_000), Err("export.bad_rate"));
		settings.step = 3;
		settings.start = 6;
		assert_eq!(settings.samples(rate, 24_000), Ok((2, 7, 8)));
		settings.end = 24;
		assert_eq!(settings.samples(rate, 24_000), Err("timeline.seq_range_exceeds"));
		settings.end = 0;
		assert_eq!(settings.samples(rate, 24_000), Err("timeline.seq_invalid_range"));
	}
}
