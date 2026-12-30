//! Exact, zero-based authoring frames and half-open exposure ranges in document ticks.

use serde::{Deserialize, Serialize};
use std::num::NonZeroU32;
use std::ops::Range;

pub type Tick = u32;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct FrameRate {
	pub p: u32,
	pub q: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum TimeError {
	#[error("{0} must be positive")]
	Zero(&'static str),
	#[error("{ticks_per_second} ticks/s cannot represent exact frames at {p}/{q} fps")]
	Inexact { ticks_per_second: u32, p: u32, q: u32 },
	#[error("tick multiplication overflowed u64")]
	Overflow,
	#[error("{0} ticks exceeds the u32 range")]
	OutOfRange(u64),
	#[error("exposure end must follow its start")]
	InvalidExposure,
}

/// Only the inputs are persisted. Deserialization always recomputes the exact frame step.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", try_from = "TimeSettings")]
pub struct Timebase {
	ticks_per_second: NonZeroU32,
	fps: FrameRate,
	#[serde(skip)]
	ticks_per_frame: Tick,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TimeSettings {
	ticks_per_second: u32,
	fps: FrameRate,
}

impl TryFrom<TimeSettings> for Timebase {
	type Error = TimeError;

	fn try_from(settings: TimeSettings) -> Result<Self, Self::Error> {
		Self::new(settings.ticks_per_second, settings.fps.p, settings.fps.q)
	}
}

impl Default for Timebase {
	fn default() -> Self {
		Self::new(24_000, 24, 1).expect("the default timebase has integral frames")
	}
}

impl Timebase {
	pub fn new(ticks_per_second: u32, p: u32, q: u32) -> Result<Self, TimeError> {
		let rate = NonZeroU32::new(ticks_per_second).ok_or(TimeError::Zero("ticksPerSecond"))?;
		if p == 0 {
			return Err(TimeError::Zero("fps.p"));
		}
		if q == 0 {
			return Err(TimeError::Zero("fps.q"));
		}
		let product = u64::from(ticks_per_second).checked_mul(u64::from(q)).ok_or(TimeError::Overflow)?;
		if !product.is_multiple_of(u64::from(p)) {
			return Err(TimeError::Inexact { ticks_per_second, p, q });
		}
		let step = product / u64::from(p);
		Ok(Self {
			ticks_per_second: rate,
			fps: FrameRate { p, q },
			ticks_per_frame: Tick::try_from(step).map_err(|_| TimeError::OutOfRange(step))?,
		})
	}

	pub fn ticks_per_second(self) -> u32 {
		self.ticks_per_second.get()
	}

	pub fn fps(self) -> FrameRate {
		self.fps
	}

	pub fn ticks_per_frame(self) -> Tick {
		self.ticks_per_frame
	}

	pub fn frame_to_tick(self, frame: u64) -> Result<Tick, TimeError> {
		let tick = frame.checked_mul(u64::from(self.ticks_per_frame())).ok_or(TimeError::Overflow)?;
		Tick::try_from(tick).map_err(|_| TimeError::OutOfRange(tick))
	}

	/// The frame containing the tick, including its first tick.
	pub fn tick_to_frame(self, tick: Tick) -> u64 {
		u64::from(tick / self.ticks_per_frame())
	}

	/// Both ranges include their start and exclude their end.
	pub fn exposure(self, frames: Range<u64>) -> Result<Range<Tick>, TimeError> {
		if frames.is_empty() {
			return Err(TimeError::InvalidExposure);
		}
		Ok(self.frame_to_tick(frames.start)?..self.frame_to_tick(frames.end)?)
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn exact_frame_keys_and_exposure_edges() {
		for (time, step) in [(Timebase::default(), 1000), (Timebase::new(24_000, 24_000, 1001).unwrap(), 1001)] {
			assert_eq!(time.ticks_per_frame(), step);
			assert_eq!(time.frame_to_tick(0), Ok(0));
			assert_eq!(time.frame_to_tick(20), Ok(20 * step));
			let exposure = time.exposure(12..14).unwrap();
			assert_eq!(exposure, 12 * step..14 * step);
			for (tick, frame, visible) in [(12 * step - 1, 11, false), (12 * step, 12, true), (14 * step - 1, 13, true), (14 * step, 14, false)] {
				assert_eq!(time.tick_to_frame(tick), frame);
				assert_eq!(exposure.contains(&tick), visible);
			}
		}
	}

	#[test]
	fn rejects_inexact_or_unrepresentable_time() {
		assert_eq!(Timebase::new(0, 24, 1), Err(TimeError::Zero("ticksPerSecond")));
		assert_eq!(Timebase::new(24_000, 0, 1), Err(TimeError::Zero("fps.p")));
		assert_eq!(Timebase::new(24_000, 24, 0), Err(TimeError::Zero("fps.q")));
		assert!(matches!(Timebase::new(24_000, 29, 1), Err(TimeError::Inexact { .. })));
		assert_eq!(Timebase::new(u32::MAX, 1, 2), Err(TimeError::OutOfRange(2 * u64::from(u32::MAX))));
		let wide = Timebase::new(u32::MAX, u32::MAX, u32::MAX).unwrap();
		assert_eq!(wide.frame_to_tick(1), Ok(u32::MAX));
		assert!(matches!(wide.exposure(1..2), Err(TimeError::OutOfRange(_))));
		assert_eq!(wide.frame_to_tick(u64::MAX), Err(TimeError::Overflow));
		assert_eq!(wide.exposure(0..0), Err(TimeError::InvalidExposure));
	}
}
