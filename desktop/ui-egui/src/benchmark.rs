//! Opt-in, single-window event trace for the desktop interaction benchmark.
//! Buffer the samples until after collection so disk I/O isn't part of frame timings.

use egui::Rect;
pub use graphite_editor::messages::prelude::{AnimationMessage, NavigationMessage, WorkspaceMessage};
use std::sync::{LazyLock, Mutex};
use std::time::{Instant, UNIX_EPOCH};

pub static ENABLED: LazyLock<bool> = LazyLock::new(|| std::env::var_os("GRAPHITE_INTERACTION_BENCH").is_some());
pub static RULER: Mutex<Option<Rect>> = Mutex::new(None);

type Sample = (u64, &'static str, u64);
static TRACE: Mutex<Vec<Sample>> = Mutex::new(Vec::new());

pub fn record(event: &'static str, value: u64) {
	if *ENABLED {
		let mut trace = TRACE.lock().unwrap();
		// Also bound memory if a driver disconnects before requesting the report.
		if trace.len() < 200_000 {
			trace.push((UNIX_EPOCH.elapsed().unwrap().as_nanos() as u64, event, value));
		}
	}
}

pub fn elapsed(event: &'static str, start: Instant) {
	record(event, start.elapsed().as_nanos() as u64);
}

pub fn take_trace() -> Vec<Sample> {
	std::mem::take(&mut *TRACE.lock().unwrap())
}
