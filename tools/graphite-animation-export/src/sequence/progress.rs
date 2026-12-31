use super::BatchReport;
use crate::Result;
use serde::Serialize;
use std::sync::{Arc, Mutex};
use std::time::Instant;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum SequenceState {
	#[default]
	Pending,
	Rendering,
	Cancelling,
	Publishing,
	Cancelled,
	Complete,
	Failed,
}

impl SequenceState {
	pub fn finished(self) -> bool {
		matches!(self, Self::Complete | Self::Cancelled | Self::Failed)
	}
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SequenceProgress {
	pub state: SequenceState,
	pub completed: u64,
	pub total: u64,
	pub clip: String,
	pub source_frame: u32,
	pub elapsed_ms: u64,
	pub error: Option<String>,
	#[serde(skip)]
	pub report: Option<Arc<BatchReport>>,
	#[serde(skip)]
	started: Option<Instant>,
}

/// One handle per export. Only the latest sample is retained even if the UI is asleep.
/// The optional observer runs on the worker after each staged frame, outside the lock.
#[derive(Clone, Default)]
pub struct SequenceControl {
	progress: Arc<Mutex<SequenceProgress>>,
	observer: Option<Arc<dyn Fn(&SequenceProgress) + Send + Sync>>,
}

impl std::fmt::Debug for SequenceControl {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		self.snapshot().fmt(f)
	}
}

impl SequenceControl {
	pub fn observe(self, observer: impl Fn(&SequenceProgress) + Send + Sync + 'static) -> Self {
		Self {
			observer: Some(Arc::new(observer)),
			..self
		}
	}

	pub fn snapshot(&self) -> SequenceProgress {
		let mut sample = self.progress.lock().unwrap().clone();
		if let Some(started) = sample.started {
			sample.elapsed_ms = started.elapsed().as_millis() as u64;
		}
		sample
	}

	/// Cancellation and entering the commit phase are mutually exclusive.
	pub fn cancel(&self) {
		let mut progress = self.progress.lock().unwrap();
		if matches!(progress.state, SequenceState::Pending | SequenceState::Rendering) {
			progress.state = SequenceState::Cancelling;
		}
	}

	pub(super) fn check(&self) -> Result<()> {
		if self.progress.lock().unwrap().state == SequenceState::Cancelling {
			return Err("Sequence export cancelled.".into());
		}
		Ok(())
	}

	pub(super) fn begin(&self, total: u64, clip: &str, frame: u32) -> Result<()> {
		let mut progress = self.progress.lock().unwrap();
		if progress.state != SequenceState::Pending {
			return Err("Sequence export cancelled or already started.".into());
		}
		progress.state = SequenceState::Rendering;
		progress.started = Some(Instant::now());
		progress.total = total;
		progress.clip = clip.into();
		progress.source_frame = frame;
		Ok(())
	}

	pub(super) fn sampling(&self, clip: &str, frame: u32) -> Result<()> {
		let mut progress = self.progress.lock().unwrap();
		if progress.state != SequenceState::Rendering {
			return Err("Sequence export cancelled.".into());
		}
		clip.clone_into(&mut progress.clip);
		progress.source_frame = frame;
		Ok(())
	}

	pub(super) fn staged(&self) {
		self.progress.lock().unwrap().completed += 1;
		if let Some(observer) = &self.observer {
			observer(&self.snapshot());
		}
	}

	pub(super) fn publishing(&self) -> Result<()> {
		let mut progress = self.progress.lock().unwrap();
		if progress.state != SequenceState::Rendering {
			return Err("Sequence export cancelled.".into());
		}
		progress.state = SequenceState::Publishing;
		Ok(())
	}

	/// Also used for a dismissed picker or an error before the render worker started.
	pub fn stop(&self, error: Option<String>) {
		let mut progress = self.progress.lock().unwrap();
		if progress.state.finished() {
			return;
		}
		progress.elapsed_ms = progress.started.take().map_or(0, |t| t.elapsed().as_millis() as u64);
		if progress.state == SequenceState::Cancelling || error.is_none() {
			progress.state = SequenceState::Cancelled;
		} else {
			progress.state = SequenceState::Failed;
			progress.error = error;
		}
	}

	pub(super) fn finish(&self, result: Result<BatchReport>) -> Result<BatchReport> {
		match &result {
			Ok(report) => {
				let summary = Arc::new(report.clone());
				let mut progress = self.progress.lock().unwrap();
				progress.elapsed_ms = progress.started.take().map_or(report.elapsed_ms, |t| t.elapsed().as_millis() as u64);
				progress.report = Some(summary);
				progress.state = SequenceState::Complete;
			}
			Err(error) => self.stop(Some(error.to_string())),
		}
		result
	}
}
