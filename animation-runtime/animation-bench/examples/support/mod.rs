//! Shared by the two standalone release probes. Counts live Rust heap payload,
//! including unused capacity, without estimating allocation sizes from RSS.
use std::alloc::{GlobalAlloc, Layout, System};
use std::hint::black_box;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::time::Instant;

#[global_allocator]
static HEAP: CountingAllocator = CountingAllocator;
static LIVE: AtomicUsize = AtomicUsize::new(0);
struct CountingAllocator;

// SAFETY: forward pointers and layouts unchanged to System. The counters do
// not allocate or unwind, and failed allocations leave the old count intact.
unsafe impl GlobalAlloc for CountingAllocator {
	unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
		let ptr = unsafe { System.alloc(layout) };
		if !ptr.is_null() {
			LIVE.fetch_add(layout.size(), Relaxed);
		}
		ptr
	}
	unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
		unsafe { System.dealloc(ptr, layout) };
		LIVE.fetch_sub(layout.size(), Relaxed);
	}
	unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
		let new = unsafe { System.realloc(ptr, layout, size) };
		if !new.is_null() {
			LIVE.fetch_add(size.wrapping_sub(layout.size()), Relaxed);
		}
		new
	}
}

pub fn live_bytes() -> usize {
	LIVE.load(Relaxed)
}

pub const TICKS: [u32; 5] = [11000, 12000, 13000, 14000, 20000];

/// Time construction through return. Destruction of the returned value is excluded.
pub fn measure<T>(label: &str, mut run: impl FnMut(u32) -> T) {
	for i in 0..60 {
		black_box(run(TICKS[i % TICKS.len()]));
	}
	let mut times = [0.; 360];
	for (i, us) in times.iter_mut().enumerate() {
		let tick = TICKS[i % TICKS.len()];
		let start = Instant::now();
		let output = black_box(run(tick));
		*us = start.elapsed().as_secs_f64() * 1e6;
		drop(output);
	}
	times.sort_unstable_by(f64::total_cmp);
	println!("{label} p50/p95 us: {:.3} / {:.3}", times[179], times[341]);
}
