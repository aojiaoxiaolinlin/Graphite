//! Modeless so the artist can switch workspaces, keep editing and cancel from any tab.
use crate::components::editor::{self, Cx};
use crate::i18n::tr_key;
use crate::theme::{controls, tokens};
use egui::{Context, ProgressBar, ScrollArea, Window};
use graphite_animation_export::sequence::SequenceState;
use std::time::Duration;

pub(super) fn show(ctx: &Context, cx: &mut Cx) {
	if cx.stores.portfolio.export_sequence.is_some() {
		ctx.request_repaint();
	}
	let Some(control) = &cx.stores.portfolio.sequence_control else { return };
	let sample = control.snapshot();
	let tr = |key| tr_key(ctx, key);
	let status = match sample.state {
		SequenceState::Pending => {
			ctx.request_repaint_after(Duration::from_millis(100));
			return;
		}
		SequenceState::Rendering => "export.rendering",
		SequenceState::Cancelling => "export.cancelling",
		SequenceState::Cancelled => "export.cancelled",
		SequenceState::Publishing => "export.publishing",
		SequenceState::Complete => "export.complete",
		SequenceState::Failed => "export.failed",
	};
	let mut dismiss = false;
	let window = Window::new(tr("export.progress"))
		.id(egui::Id::unique("sequence-progress"))
		.default_width(320.)
		.collapsible(false)
		.resizable(false)
		.show(ctx, |ui| {
			controls::style_controls(ui);
			ui.set_max_width(330.);
			ui.strong(tr(status));
			if sample.total != 0 {
				let fraction = sample.completed as f32 / sample.total as f32;
				ui.add(ProgressBar::new(fraction).text(format!("{} / {} {}", sample.completed, sample.total, tr("export.frames"))));
				ui.label(format!(
					"{} · {} {} · {} {:.2} s",
					sample.clip,
					tr("export.source"),
					sample.source_frame,
					tr("export.elapsed"),
					sample.elapsed_ms as f64 / 1000.
				));
			}
			if let Some(error) = &sample.error {
				ui.colored_label(tokens::ERROR, error);
			}
			if let Some(report) = &sample.report {
				ScrollArea::vertical().max_height(180.).show(ui, |ui| {
					for clip in &report.clips {
						ui.separator();
						ui.label(format!(
							"{} · {} {} · {}×{} px · {} ms",
							clip.clip,
							clip.frame_count,
							tr("export.frames"),
							clip.width,
							clip.height,
							clip.elapsed_ms
						));
						if !clip.warnings.is_empty() {
							ui.collapsing(format!("{} ({}) · {}", tr("export.warnings"), clip.warnings.len(), clip.clip), |ui| {
								for warning in &clip.warnings {
									ui.label(warning);
								}
							});
						}
					}
					let path = if report.clips[0].directory.is_empty() {
						report.output_dir.clone()
					} else {
						report.output_dir.join("manifest.json")
					};
					ui.label(path.display().to_string());
				});
			}
			if sample.state.finished() {
				dismiss = ui.button(tr("window.close")).clicked();
			} else {
				ctx.request_repaint_after(Duration::from_millis(50));
				if ui.add_enabled(sample.state == SequenceState::Rendering, egui::Button::new(tr("timeline.seq_cancel"))).clicked() {
					control.cancel();
				}
			}
		});
	if let Some(window) = window {
		editor::frame(ctx, |frame| {
			frame.floating_menus.push(window.response.rect);
			frame.kept_presses.push(window.response.rect);
			frame.kept_wheel.push(window.response.rect);
		});
	}
	if dismiss {
		cx.stores.portfolio.sequence_control = None;
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::components::editor::Editor;
	use crate::{i18n, theme};
	use egui_kittest::{Harness, kittest::Queryable};
	use graphite_animation_export::sequence::{SequenceControl, SequenceExportOptions, SequenceFormat, SequencePlan, export_asset_plan};
	use std::sync::{Mutex, mpsc};

	fn asset() -> animation_asset::Asset {
		serde_json::from_value(serde_json::json!({
			"version":1, "ticksPerSecond":24000, "root":"actor",
			"definitions":[{"id":"actor", "clips":[{"name":"swing","duration":24000}]}]
		}))
		.unwrap()
	}

	#[test]
	fn cancel_a_real_worker_after_one_frame_and_restart_in_both_locales() {
		for &locale in i18n::Locale::ALL {
			let tr = |key| i18n::translate(locale, key);
			let dir = tempfile::tempdir().unwrap();
			let plan = SequencePlan::Batch(vec![SequenceExportOptions::new("swing", SequenceFormat::Svg, 7, 9)]);
			let (ready, wait) = mpsc::channel();
			let (resume, paused) = mpsc::channel();
			let paused = Mutex::new(paused);
			let control = SequenceControl::default().observe(move |sample| {
				if sample.completed == 1 {
					ready.send(()).unwrap();
					paused.lock().unwrap().recv_timeout(Duration::from_secs(10)).unwrap();
				}
			});
			let mut editor = Editor::default();
			editor.stores.portfolio.sequence_control = Some(control.clone());
			let mut h = Harness::builder()
				.with_size(egui::vec2(600., 400.))
				.with_context_setup(move |ctx| {
					ctx.set_fonts(theme::font_definitions());
					theme::register(ctx);
					i18n::set_context_locale(ctx, locale);
				})
				.build_ui_state(
					|ui, editor: &mut Editor| {
						show(
							ui.ctx(),
							&mut Cx {
								stores: &mut editor.stores,
								commands: &mut editor.commands,
							},
						);
					},
					editor,
				);
			std::thread::scope(|scope| {
				let worker = scope.spawn(|| export_asset_plan(asset(), dir.path(), &plan, &control).is_err());
				wait.recv_timeout(Duration::from_secs(10)).unwrap();
				h.run_steps(4);
				h.get_by_label(tr("export.rendering"));
				h.get_by_label(tr("timeline.seq_cancel")).click();
				h.run_steps(4);
				h.get_by_label(tr("export.cancelling"));
				resume.send(()).unwrap();
				assert!(worker.join().unwrap());
			});
			h.run_steps(3);
			h.get_by_label(tr("export.cancelled"));
			assert_eq!(control.snapshot().completed, 1);
			assert!(!h.state().stores.portfolio.exporting());
			assert_eq!(dir.path().read_dir().unwrap().count(), 0);
			let retry = SequenceControl::default();
			h.state_mut().stores.portfolio.sequence_control = Some(retry.clone());
			export_asset_plan(asset(), dir.path(), &plan, &retry).unwrap();
			h.run_steps(4);
			h.get_by_label(tr("export.complete"));
			assert!(dir.path().join("manifest.json").exists());
			h.get_by_label(tr("window.close")).click();
			h.run_steps(4);
			assert!(h.state().stores.portfolio.sequence_control.is_none());
		}
	}
}
