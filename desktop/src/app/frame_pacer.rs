use crate::frame_clock::FrameTick;
use std::time::Instant;
use wgpu::PresentMode;

#[derive(Default)]
pub(super) struct FramePacer {
	phase: FramePhase,
	present_mode: PresentMode,
	redraws_paced: bool,
	frame_starts_runtime: bool,
	runtime_running: bool,
	runtime_frame_undrawn: bool,
	runtime_update_requested: bool,
}

#[derive(Default)]
enum FramePhase {
	#[default]
	Idle,
	Gathering {
		deadline: Instant,
	},
	Drawing,
}

impl FramePacer {
	pub(super) fn set_present_mode(&mut self, present_mode: PresentMode) {
		self.present_mode = present_mode;
	}

	pub(super) fn set_redraws_paced(&mut self, redraws_paced: bool) {
		self.redraws_paced = redraws_paced;
	}

	pub(super) fn begin_frame(&mut self, tick: FrameTick) {
		let draw_pending = matches!(self.phase, FramePhase::Drawing);
		self.frame_starts_runtime = !self.runtime_running && !self.runtime_frame_undrawn && !draw_pending;
		self.runtime_update_requested = true;
		if !self.draws_on_arrival() {
			self.phase = FramePhase::Gathering {
				deadline: tick.time + tick.interval - tick.interval / 3,
			};
		}
	}

	pub(super) fn request_runtime_update(&mut self) {
		self.runtime_update_requested = true;
	}

	pub(super) fn runtime_answered(&mut self, updated: bool, new_frame: bool) {
		self.runtime_running &= !updated;
		self.runtime_frame_undrawn |= new_frame;
	}

	pub(super) fn draw_due(&mut self, now: Instant, damaged: bool) -> bool {
		if self.draws_on_arrival() && damaged && matches!(self.phase, FramePhase::Idle) {
			self.phase = FramePhase::Drawing;
			return true;
		}
		let FramePhase::Gathering { deadline } = self.phase else {
			return false;
		};
		let runtime_answered = !self.frame_starts_runtime && !self.runtime_running;
		if damaged && (runtime_answered || now >= deadline) {
			self.phase = FramePhase::Drawing;
			return true;
		}
		if now >= deadline {
			self.phase = FramePhase::Idle;
		}
		false
	}

	pub(super) fn runtime_update_due(&mut self, wait_for_present: bool) -> bool {
		let due = !self.runtime_running && self.runtime_update_requested && (!wait_for_present || !self.runtime_frame_undrawn);
		if due {
			self.runtime_update_requested = false;
			self.runtime_running = true;
			self.frame_starts_runtime = false;
		}
		due
	}

	pub(super) fn deadline(&self) -> Option<Instant> {
		match self.phase {
			FramePhase::Gathering { deadline, .. } => Some(deadline),
			FramePhase::Idle | FramePhase::Drawing => None,
		}
	}

	pub(super) fn drawn(&mut self) {
		self.phase = FramePhase::Idle;
		self.runtime_frame_undrawn = false;
	}

	pub(super) fn draw_skipped(&mut self) {
		self.phase = FramePhase::Idle;
	}

	fn draws_on_arrival(&self) -> bool {
		!self.redraws_paced && !matches!(self.present_mode, PresentMode::Fifo | PresentMode::FifoRelaxed)
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use std::time::Duration;

	#[test]
	fn updates_coalesce_until_the_previous_texture_is_drawn() {
		let mut pacer = FramePacer::default();
		pacer.request_runtime_update();
		assert!(pacer.runtime_update_due(true));
		pacer.request_runtime_update();
		assert!(!pacer.runtime_update_due(true));
		pacer.runtime_answered(true, true);
		for _ in 0..3 {
			pacer.begin_frame(FrameTick {
				time: Instant::now(),
				interval: Duration::from_millis(16),
			});
			assert!(!pacer.runtime_update_due(true));
		}
		pacer.drawn();
		assert!(pacer.runtime_update_due(true));
		pacer.runtime_answered(true, false);
		assert!(!pacer.runtime_update_due(true));
	}

	#[test]
	fn geometry_waiter_can_drain_without_a_presentation() {
		let mut pacer = FramePacer::default();
		pacer.runtime_answered(true, true);
		pacer.request_runtime_update();
		assert!(!pacer.runtime_update_due(true));
		assert!(pacer.runtime_update_due(false));
		pacer.request_runtime_update();
		assert!(!pacer.runtime_update_due(false));
	}
}
