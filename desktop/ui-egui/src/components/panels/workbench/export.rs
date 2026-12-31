use super::{Inspector, Message, Ui, WorkbenchIcon, controls, heading, preview::Pose, tokens};
use crate::{ClipRange, SequenceExportFormat, SequenceExportRequest};
use egui::DragValue;
use graphite_editor::messages::animation::panel::Timebase;
use std::collections::BTreeMap;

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
	batch: bool,
	individual: bool,
	ranges: BTreeMap<String, (u32, u32)>,
}

#[derive(Debug, PartialEq)]
struct Samples {
	count: u32,
	files: String,
	fps: String,
	tick_step: u64,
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
			batch: false,
			individual: false,
			ranges: BTreeMap::new(),
		}
	}

	fn samples(&self, timebase: Timebase, duration: u32) -> Result<Samples, &'static str> {
		self.samples_for(self.start, self.end, timebase, duration)
	}

	fn samples_for(&self, start: u32, end: u32, timebase: Timebase, duration: u32) -> Result<Samples, &'static str> {
		if start > end || self.step == 0 {
			return Err("timeline.seq_invalid_range");
		}
		if end > duration.saturating_sub(1) / timebase.ticks_per_frame() {
			return Err("timeline.seq_range_exceeds");
		}
		let count = (end - start) / self.step + 1;
		let mut files = (start..=end).step_by(self.step as usize).take(4).map(|n| format!("{n:06}")).collect::<Vec<_>>();
		if count > 4 {
			if count > 5 {
				files.push("…".into());
			}
			files.push(format!("{:06}", start + (count - 1) * self.step));
		}
		// Reduce the effective rate without multiplying the frame rate's u32 denominator.
		let tick_step = u64::from(timebase.ticks_per_frame()) * u64::from(self.step);
		let rate = u64::from(timebase.ticks_per_second());
		let (mut gcd, mut rem) = (rate, tick_step);
		while rem != 0 {
			(gcd, rem) = (rem, gcd % rem);
		}
		let fps = if gcd == tick_step {
			(rate / gcd).to_string()
		} else {
			format!("{}/{}", rate / gcd, tick_step / gcd)
		};
		Ok(Samples {
			count,
			files: files.join(" · "),
			fps,
			tick_step,
		})
	}
}

pub(super) enum Request {
	Asset,
	Sequence(SequenceExportRequest),
}

fn runtime(ui: &mut Ui, inspector: &Inspector, whole_scene: bool) {
	let clip = inspector.clip;
	let preview = super::scene::controls(ui, inspector, false);
	controls::group(ui, tokens::SURFACE_HEADER, |ui| {
		let mut live = inspector.parameters();
		live.extend(preview.params.clone());
		let mut pose = Pose::sample(clip, &live, inspector.view.tick, preview.skin.as_deref());
		if !super::scene::paint(ui, inspector, preview, whole_scene, None) {
			pose.solve(clip, &live, None);
			pose.paint(ui, clip, "", true, false);
			for (slot, attachment) in &pose.slots {
				ui.label(format!("{} → {}", slot.slot, attachment.unwrap_or(inspector.tr("timeline.hidden"))));
			}
		}
		for (name, value) in pose.outputs {
			ui.horizontal_wrapped(|ui| {
				ui.label(name);
				controls::readout(ui, &format!("{value:.3}"), "-0.000", tokens::FONT_MD, tokens::ACCENT_PRIMARY);
			});
		}
	});
}

pub(super) fn show(ui: &mut Ui, inspector: &Inspector, commands: &mut Vec<Message>, exporting: bool) -> Option<Request> {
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
	let mut entries = Vec::new();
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
			let switched = ui.checkbox(&mut settings.batch, tr("export.batch")).changed();
			let changed = !settings.batch && !roots.is_empty() && ui.checkbox(&mut settings.scene, tr("export.scene")).changed();
			if settings.batch {
				ui.checkbox(&mut settings.individual, tr("export.individual"));
				// Each root placement has its own transform and overrides. Keep its ID even
				// when several placements share the same editor clip.
				let mut choices = Vec::new();
				for entry in &inspector.panel.clips {
					if !roots.iter().any(|i| i.clip_id == Some(entry.clip_id)) {
						choices.push((entry.clip_id.0.to_string(), format!("{} #{} · {}", entry.name, entry.clip_id.0, tr("export.local")), entry.duration));
					} else {
						for root in roots.iter().filter(|i| i.clip_id == Some(entry.clip_id)) {
							choices.push((format!("{}/{}", root.instance_id.0, entry.clip_id.0), format!("{} #{}", entry.name, root.instance_id.0), entry.duration));
						}
					}
				}
				for (name, label, length) in choices {
					let mut selected = settings.ranges.contains_key(&name);
					ui.checkbox(&mut selected, &label);
					if !selected {
						settings.ranges.remove(&name);
						continue;
					}
					let last = last_frame(length);
					let range = settings.ranges.entry(name.clone()).or_insert((0, last));
					if settings.individual {
						ui.push_id(&name, |ui| {
							ui.horizontal_wrapped(|ui| {
								for (key, value) in [("export.start", &mut range.0), ("export.end", &mut range.1)] {
									ui.label(tr(key));
									ui.add(DragValue::new(value).range(0..=last)).accessible_name(format!("{label} · {}", tr(key)));
								}
							});
						});
					}
					entries.push((name, *range, length));
				}
				duration = entries.iter().map(|(_, _, length)| *length).min().unwrap_or(clip.duration);
			} else if settings.scene {
				duration = roots
					.iter()
					.map(|i| inspector.panel.clips.iter().find(|c| Some(c.clip_id) == i.clip_id).map_or(timebase.ticks_per_frame(), |c| c.duration))
					.max()
					.unwrap_or(1);
			}
			let last = last_frame(duration);
			if changed || switched {
				settings.end = last;
			}
			ui.horizontal_wrapped(|ui| {
				for (label, value) in [("export.start", &mut settings.start), ("export.end", &mut settings.end), ("export.step", &mut settings.step)] {
					if settings.batch && settings.individual && label != "export.step" {
						continue;
					}
					ui.label(tr(label));
					let range = if label == "export.step" { 1..=u32::MAX } else { 0..=last };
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

	runtime(ui, inspector, (!settings.batch && settings.scene) || settings.format.is_none());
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
			Some(_) if settings.batch && entries.is_empty() => Err("export.select"),
			Some(_) if !settings.batch && !roots.is_empty() && !settings.scene && root.is_none() => Err("export.root"),
			Some(format) => (|| {
				let clip_name = if settings.scene {
					"scene".to_owned()
				} else if let Some(instance) = root {
					format!("{}/{}", instance.instance_id.0, clip.clip_id.0)
				} else {
					clip.clip_id.0.to_string()
				};
				let mut batch = Vec::new();
				if settings.batch {
					let mut total = 0_u64;
					for (name, range, length) in entries {
						let (start, end) = if settings.individual { range } else { (settings.start, settings.end) };
						let samples = settings.samples_for(start, end, timebase, length)?;
						ui.monospace(format!("{name} · {} {} · {} fps", samples.count, tr("export.frames"), samples.fps));
						total += u64::from(samples.count);
						batch.push(ClipRange { clip: name, start, end });
					}
					ui.monospace(format!("{total} {} · manifest.json", tr("export.frames")));
				} else {
					let samples = settings.samples(timebase, duration)?;
					ui.monospace(format!("{}  {}", tr("export.files"), samples.files));
					ui.monospace(format!("{} {} · {} fps · Δ {} tick", samples.count, tr("export.frames"), samples.fps, samples.tick_step));
				}
				ui.monospace(format!("{}×{} px", settings.width, settings.height));
				Ok(Request::Sequence(SequenceExportRequest {
					document_id,
					clip_name,
					format,
					batch,
					start_frame: settings.start,
					end_frame: settings.end,
					step: settings.step,
					scale: 1.,
					transparent_background: settings.transparent,
					fps: timebase.fps().p,
					fps_denominator: timebase.fps().q,
					width: settings.width,
					height: settings.height,
				}))
			})(),
		};
		if let Err(error) = &result {
			ui.colored_label(tokens::ERROR, tr(error));
		} else {
			ui.colored_label(tokens::SUCCESS, tr("export.ready"));
		}
		let action = if settings.format.is_some() { "timeline.seq_choose_folder" } else { "action.export_g2da" };
		if ui
			.add_enabled_ui(result.is_ok() && (!exporting || settings.format.is_none()), |ui| controls::compact_button(ui, tr(action), false))
			.inner
			.clicked()
		{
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
	fn exact_samples_follow_the_source_grid_even_when_the_end_is_not_sampled() {
		let mut settings = Settings::new(23);
		let ntsc = Timebase::new(24_000, 24_000, 1001).unwrap();
		let samples = settings.samples(ntsc, 24_024).unwrap();
		assert_eq!((samples.count, samples.fps.as_str(), samples.tick_step), (24, "24000/1001", 1001));
		settings.step = 5;
		settings.start = 4;
		let rate = Timebase::default();
		assert_eq!(
			settings.samples(rate, 24_000).unwrap(),
			Samples {
				count: 4,
				files: "000004 · 000009 · 000014 · 000019".into(),
				fps: "24/5".into(),
				tick_step: 5000
			}
		);
		assert_eq!(settings.samples(ntsc, 24_024).unwrap().fps, "4800/1001");
		settings.step = u32::MAX;
		assert_eq!(settings.samples(ntsc, 24_024).unwrap().files, "000004");
		settings.step = 3;
		settings.start = 6;
		assert_eq!(settings.samples(rate, 24_000).unwrap().fps, "8");
		settings.end = 24;
		assert_eq!(settings.samples(rate, 24_000), Err("timeline.seq_range_exceeds"));
		settings.end = 0;
		assert_eq!(settings.samples(rate, 24_000), Err("timeline.seq_invalid_range"));
	}
}
