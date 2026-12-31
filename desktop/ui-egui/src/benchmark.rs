//! Opt-in, single-window event trace for the desktop interaction benchmark.
//! Buffer the samples until after collection so disk I/O isn't part of frame timings.

use egui::Rect;
pub use graphite_editor::messages::prelude::{AnimationMessage, NavigationMessage, WorkspaceMessage};
use std::sync::{LazyLock, Mutex};
use std::time::{Instant, UNIX_EPOCH};

pub static ENABLED: LazyLock<bool> = LazyLock::new(|| std::env::var_os("GRAPHITE_INTERACTION_BENCH").is_some());
// Both processes must agree on the clock. Keep wall time for older drivers.
pub static MONOTONIC: LazyLock<bool> = LazyLock::new(|| cfg!(target_os = "linux") && std::env::var_os("GRAPHITE_BENCH_MONOTONIC").is_some());
pub static RULER: Mutex<Option<Rect>> = Mutex::new(None);

type Sample = (u64, &'static str, u64);
static TRACE: Mutex<Vec<Sample>> = Mutex::new(Vec::new());

fn timestamp_ns() -> u64 {
	#[cfg(target_os = "linux")]
	if *MONOTONIC {
		let time = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
		return time.tv_sec as u64 * 1_000_000_000 + time.tv_nsec as u64;
	}
	UNIX_EPOCH.elapsed().unwrap().as_nanos() as u64
}

pub fn record(event: &'static str, value: u64) {
	if *ENABLED {
		let mut trace = TRACE.lock().unwrap();
		// Also bound memory if a driver disconnects before requesting the report.
		if trace.len() < 200_000 {
			trace.push((timestamp_ns(), event, value));
		}
	}
}

pub fn elapsed(event: &'static str, start: Instant) {
	record(event, start.elapsed().as_nanos() as u64);
}

pub fn take_trace() -> Vec<Sample> {
	std::mem::take(&mut *TRACE.lock().unwrap())
}
