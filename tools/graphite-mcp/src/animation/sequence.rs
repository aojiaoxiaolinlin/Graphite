//! Shared MCP/IPC sequence requests. A job captures the active revision before leaving
//! the editor thread. The most recent background ticket belongs to the owning editor.
use super::{SceneSnapshot, SequenceControl, SequenceExportOptions, SequencePlan};
use crate::backend::to_value;
use crate::engine::{EngineError, EngineResult};
use graphite_animation_export::sequence::{SequenceState, export_project_plan, validate_output_dir};
use graphite_editor::application::Editor;
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::PathBuf;

pub fn is_sequence_tool(method: &str) -> bool {
	matches!(method, "export_sequence" | "sequence_status" | "cancel_sequence")
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Args {
	output_dir: PathBuf,
	#[serde(default)]
	background: bool,
	#[serde(flatten)]
	plan: SequencePlan,
}

pub struct SequenceExportJob {
	snapshot: SceneSnapshot,
	output_dir: PathBuf,
	plan: SequencePlan,
	pub control: SequenceControl,
}

impl SequenceExportJob {
	pub fn snapshot(editor: &Editor, output_dir: PathBuf, options: SequenceExportOptions) -> EngineResult<Self> {
		Self::prepare(editor, output_dir, SequencePlan::Single(options), SequenceControl::default())
	}

	pub fn prepare(editor: &Editor, output_dir: PathBuf, plan: SequencePlan, control: SequenceControl) -> EngineResult<Self> {
		plan.validate().map_err(EngineError::invalid_params)?;
		validate_output_dir(&output_dir).map_err(EngineError::invalid_params)?;
		Ok(Self {
			snapshot: SceneSnapshot::capture(editor)?,
			output_dir,
			plan,
			control,
		})
	}

	pub async fn run(mut self) -> EngineResult<Value> {
		let animation = std::mem::take(&mut self.snapshot.document.animation);
		let summary = export_project_plan(&animation, self.snapshot.document, &self.output_dir, &self.plan, &self.control)
			.await
			.map_err(|error| {
				let code = if self.control.snapshot().state == SequenceState::Cancelled { "Cancelled" } else { "ExportFailed" };
				EngineError::from_code(code, error.to_string())
			})?;
		let mut reply = match self.plan {
			SequencePlan::Batch(_) => to_value(&summary)?,
			SequencePlan::Single(_) => {
				let report = summary.single_report();
				json!({
					"outputDir": report.output_dir, "clip": report.clip, "format": report.format,
					"startFrame": report.start_frame, "endFrame": report.end_frame,
					"frameCount": report.frame_count, "width": report.width, "height": report.height, "files": report.files,
				})
			}
		};
		reply["documentId"] = self.snapshot.document_id.into();
		reply["revision"] = self.snapshot.revision.into();
		Ok(reply)
	}
}

pub enum SequenceAction {
	Reply(Value),
	Run(Box<SequenceExportJob>),
}

#[derive(Default)]
pub struct SequenceSession {
	id: u64,
	active: Option<SequenceControl>,
	worker: Option<std::thread::JoinHandle<()>>,
}

impl Drop for SequenceSession {
	fn drop(&mut self) {
		// On stdio EOF or application shutdown, let the worker release its staging
		// directory before the process exits. Status reads and cancellation never join.
		if let Some(control) = self.active.take() {
			control.cancel();
		}
		if let Some(worker) = self.worker.take() {
			let _ = worker.join();
		}
	}
}

impl SequenceSession {
	pub fn dispatch(&mut self, editor: &Editor, method: &str, args: Value) -> EngineResult<SequenceAction> {
		let invalid = |e: serde_json::Error| EngineError::invalid_params(format!("Invalid arguments for {method}: {e}"));
		if matches!(method, "sequence_status" | "cancel_sequence") {
			#[derive(Deserialize)]
			#[serde(rename_all = "camelCase", deny_unknown_fields)]
			struct Ticket {
				job_id: String,
			}
			let ticket: Ticket = serde_json::from_value(args).map_err(invalid)?;
			let control = self
				.active
				.as_ref()
				.filter(|_| ticket.job_id == self.id.to_string())
				.ok_or_else(|| EngineError::invalid_params("Unknown sequence job."))?;
			if method == "cancel_sequence" {
				control.cancel();
			}
			let progress = control.snapshot();
			let mut reply = to_value(&progress)?;
			reply["jobId"] = ticket.job_id.into();
			if let Some(report) = progress.report {
				reply["report"] = to_value(report.as_ref())?;
			}
			return Ok(SequenceAction::Reply(reply));
		}
		let args: Args = serde_json::from_value(args).map_err(invalid)?;
		if self.active.as_ref().is_some_and(|c| !c.snapshot().state.finished()) {
			return Err(EngineError::from_code("Busy", "A sequence export is still running."));
		}
		let plan = args.plan;
		let control = SequenceControl::default();
		let job = SequenceExportJob::prepare(editor, args.output_dir, plan, control.clone())?;
		if !args.background {
			return Ok(SequenceAction::Run(Box::new(job)));
		}
		let id = self.id + 1;
		let ticket = json!({"jobId":id.to_string(), "documentId":job.snapshot.document_id, "revision":job.snapshot.revision});
		// Stdio may block waiting for its next input line. Drive graph evaluation on the
		// worker's own runtime so neither polling nor a running UI is required.
		let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e| EngineError::runtime(e.to_string()))?;
		let worker = control.clone();
		let handle = std::thread::Builder::new()
			.name("sequence-export".into())
			.spawn(move || {
				if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| runtime.block_on(job.run()))).is_err() {
					worker.stop(Some("Sequence worker stopped unexpectedly.".into()));
				}
			})
			.map_err(|e| EngineError::runtime(e.to_string()))?;
		self.id = id;
		self.active = Some(control);
		self.worker = Some(handle);
		Ok(SequenceAction::Reply(ticket))
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn batch_settings_inherit_the_shared_range_and_reject_ambiguous_requests() {
		let args: Args = serde_json::from_value(json!({
			"outputDir":"frames", "format":"svg", "startFrame":2, "endFrame":18, "step":5, "fps":24000, "fpsDenominator":1001,
			"clips":[{"clip":"swing"},{"clip":"run","startFrame":6,"step":3}], "background":true
		}))
		.unwrap();
		assert!(args.background);
		assert_eq!(args.plan.validate().unwrap(), 9);
		let SequencePlan::Batch(batch) = args.plan else { panic!() };
		assert_eq!((batch[0].start_frame, batch[0].end_frame, batch[0].step), (2, 18, 5));
		assert_eq!((batch[1].start_frame, batch[1].end_frame, batch[1].step), (6, 18, 3));
		assert!(batch.iter().all(|o| (o.fps, o.fps_denominator) == (24000, 1001)));
		let legacy = json!({"outputDir":"frames", "clip":"scene","format":"png","startFrame":0,"endFrame":23});
		let single: Args = serde_json::from_value(legacy.clone()).unwrap();
		assert!(!single.background);
		assert!(matches!(single.plan, SequencePlan::Single(_)));
		for key in ["typo", "clips"] {
			let mut invalid = legacy.clone();
			invalid[key] = json!([{"clip":"run"}]);
			assert!(serde_json::from_value::<Args>(invalid).is_err(), "{key}");
		}
	}
}
