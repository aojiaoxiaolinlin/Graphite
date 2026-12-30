//! Standalone CPU/geometry experiment. Run in release mode. See ../../BENCHMARK.md.
mod codec;
mod scene;
mod skin;
mod svg;

use animation_player::Player;
use lyon_tessellation::{FillTessellator, math::Point};
use scene::Actor;
use skin::{ANGLES, Bones, Mesh, Method, Sleeve, tessellate};
use std::hint::black_box;
use std::mem::size_of_val;
use std::time::Duration;

#[cfg(target_os = "linux")]
fn now() -> Duration {
	use rustix::time::{ClockId, clock_gettime};
	clock_gettime(ClockId::ThreadCPUTime).try_into().unwrap()
}

/// One warm-up loop, six timed loops. Batch short operations within one clock interval.
fn measure(repeats: u32, mut frame: impl FnMut(u32)) -> (f64, f64) {
	#[cfg(not(target_os = "linux"))]
	let now = {
		let start = std::time::Instant::now();
		move || start.elapsed()
	};
	for i in 0..60 {
		frame(i);
	}
	let mut samples = [Duration::ZERO; 360];
	for (i, time) in samples.iter_mut().enumerate() {
		let start = now();
		for _ in 0..repeats {
			frame(black_box(i as u32 % 60));
		}
		*time = now() - start;
	}
	samples.sort_unstable();
	let ns = |time: Duration| time.as_secs_f64() * 1e9 / f64::from(repeats);
	let percentile = |percent: usize| ns(samples[(samples.len() * percent).div_ceil(100) - 1]);
	(percentile(50), percentile(95))
}

fn sampling(player: &Player, count: u32, label: &str) {
	let actors: Vec<_> = (0..count).map(|i| Actor::new(player, i)).collect();
	let (p50, p95) = measure(32_u32.div_ceil(count), |i| {
		for actor in &actors {
			black_box(actor.sample(i));
		}
	});
	println!("{count} {label} {p50:.1} {p95:.1}");
}

fn geometry(player: &Player, count: u32, split: &Sleeve, mesh: &Sleeve) {
	// Replay identical poses for all backends. The 60-frame input tape is benchmark-only.
	let actors: Vec<_> = (0..count).map(|i| Actor::new(player, i)).collect();
	let poses: Vec<Vec<_>> = (0..60).map(|i| actors.iter().map(|actor| Bones::sampled(&actor.sample(i))).collect()).collect();
	let repeats = 128_u32.div_ceil(count);
	for sleeve in [split, mesh] {
		let mut outputs: Vec<_> = actors.iter().map(|_| sleeve.buffer()).collect();
		let (p50, p95) = measure(repeats, |i| {
			for (&bones, points) in poses[i as usize].iter().zip(&mut outputs) {
				sleeve.skin(bones, points);
			}
			black_box(&outputs);
		});
		let bytes = size_of_val(&outputs[0]) + size_of_val(&*outputs[0]);
		println!("{count} {:?} {p50:.1} {p95:.1} {bytes} B", sleeve.method);
	}
	let mut tess = FillTessellator::new();
	let mut scratch = split.buffer();
	let mut outputs: Vec<_> = actors.iter().map(|_| Mesh::default()).collect();
	let (p50, p95) = measure(4_u32.div_ceil(count), |i| {
		for (&bones, output) in poses[i as usize].iter().zip(&mut outputs) {
			split.skin(bones, &mut scratch);
			tessellate(&mut tess, &scratch, output);
		}
		black_box(&outputs);
	});
	let bytes = outputs
		.iter()
		.map(|m| size_of::<Mesh>() + m.vertices.capacity() * size_of::<Point>() + m.indices.capacity() * size_of::<u16>());
	println!("{count} Lyon {p50:.1} {p95:.1} {}..{} B", bytes.clone().min().unwrap(), bytes.max().unwrap());
}

fn main() -> std::io::Result<()> {
	let clock = if cfg!(target_os = "linux") { "thread CPU" } else { "wall" };
	println!("{clock} time, debug assertions = {}", cfg!(debug_assertions));
	if std::env::args_os().nth(1).is_some_and(|arg| arg == "--codec") {
		codec::run();
		return Ok(());
	}
	let (sparse, dense) = scene::tracks();
	let sleeves = [Method::Direct, Method::Split, Method::Mesh].map(Sleeve::new);
	println!("skin: angle, method, points, straight px, curved px, contour px, pin px, flips, p50/p95 ns");
	for angle in ANGLES {
		let bones = Bones::bent(angle);
		for sleeve in &sleeves {
			let mut points = sleeve.buffer();
			let (p50, p95) = measure(1024, |_| {
				sleeve.skin(black_box(bones), &mut points);
				black_box(&points);
			});
			let error = sleeve.errors(bones, &points);
			let contour = sleeve.contour_distance(bones, &points);
			let [straight, curved] = error.edge;
			println!(
				"{angle} {:?} {} {straight:.4} {curved:.4} {contour:.4} {:.4} {} {p50:.1} {p95:.1}",
				sleeve.method,
				points.len(),
				error.pin,
				error.flipped
			);
		}
	}
	// One wind value and two optional clocks (flame, glow) in this fixture.
	let input_bytes = size_of::<Actor>() + size_of::<animation_asset::Value>() + 2 * size_of::<Option<f64>>();
	println!("actor + input payload: {input_bytes} B");
	println!("per frame: actors, stage, p50/p95 ns, resident output per actor");
	for count in [1, 50, 200, 500] {
		sampling(&sparse, count, "sparse");
		sampling(&dense, count, "60Hz");
		geometry(&sparse, count, &sleeves[1], &sleeves[2]);
	}
	let path = std::env::args_os().nth(1).unwrap_or_else(|| "skinning.svg".into());
	std::fs::write(path, svg::comparison(&sleeves))
}
