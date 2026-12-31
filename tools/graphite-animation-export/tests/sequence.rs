use animation_asset::{AssetCodec, Binary};
use animation_player::Player;
use graphite_animation_export::sequence::{SequenceExportOptions, SequenceFormat, export_asset_sequence};
use resvg::tiny_skia::Pixmap;
use std::fs;
use std::path::Path;
use std::process::Command;

fn compile_swing_g2da_bytes(output: &Path) -> Vec<u8> {
	let run = Command::new(env!("CARGO_BIN_EXE_graphite-animation-export"))
		.args(["examples/dagger.graphite".as_ref(), Path::new("examples/swing.json"), output])
		.output()
		.unwrap();
	assert!(run.status.success(), "{}", String::from_utf8_lossy(&run.stderr));
	fs::read(output).unwrap()
}

fn decode(bytes: &[u8]) -> animation_asset::Asset {
	Binary::decode(bytes).unwrap()
}

#[test]
fn swing_frames_11_to_14_export_png_and_svg_with_exposure_scale_and_alpha() {
	let tmp = tempfile::tempdir().unwrap();
	let g2da_path = tmp.path().join("swing.g2da");
	let bytes = compile_swing_g2da_bytes(&g2da_path);

	// 1. Transparent PNG sequence for frames 11..=14 at 1x (512x512)
	let png_dir = tmp.path().join("png_1x");
	let png_opts = SequenceExportOptions::new("swing", SequenceFormat::Png, 11, 14);
	let png_report = export_asset_sequence(decode(&bytes), &png_dir, &png_opts).unwrap();
	assert_eq!(png_report.frame_count, 4);
	assert_eq!((png_report.width, png_report.height), (512, 512));
	assert_eq!(png_report.files.len(), 4);

	let mut png_bytes_by_frame = Vec::new();
	for (offset, frame_idx) in (11u32..=14).enumerate() {
		let expected_path = png_dir.join(format!("frame-{frame_idx:06}.png"));
		assert_eq!(png_report.files[offset], expected_path);
		let bytes = fs::read(&expected_path).unwrap();
		let pixmap = Pixmap::decode_png(&bytes).unwrap();
		assert_eq!((pixmap.width(), pixmap.height()), (512, 512));
		// Corner pixel (0, 0) must be transparent when transparent_background is true.
		assert_eq!(pixmap.pixel(0, 0).unwrap().alpha(), 0);
		// Artwork must contain non-transparent pixels.
		assert!(pixmap.pixels().iter().any(|p| p.alpha() > 0));
		png_bytes_by_frame.push(bytes);
	}
	// Each frame in 11..=14 moves/switches exposure and must differ from its neighbor.
	for pair in png_bytes_by_frame.windows(2) {
		assert_ne!(pair[0], pair[1]);
	}

	// 2. Transparent SVG sequence for frames 11..=14 at 1x and verify exposure switch & path order
	let svg_dir = tmp.path().join("svg_1x");
	let svg_opts = SequenceExportOptions::new("swing", SequenceFormat::Svg, 11, 14);
	let svg_report = export_asset_sequence(decode(&bytes), &svg_dir, &svg_opts).unwrap();
	assert_eq!(svg_report.frame_count, 4);
	assert_eq!((svg_report.width, svg_report.height), (512, 512));

	let player = Player::compile(decode(&bytes)).unwrap();
	let actor = player.instance();
	for (frame_idx, expected_cloth) in [(11u32, "sleeve"), (12, "smear"), (13, "smear"), (14, "sleeve")] {
		let sampled = actor.sample("swing", f64::from(frame_idx) * 1000.).unwrap();
		assert_eq!(sampled.root().slot("cloth").unwrap().attachment, Some(expected_cloth));
		let expected_paths: usize = sampled.poses().flat_map(|pose| pose.slots()).map(|slot| slot.paths.len()).sum();

		let svg = fs::read_to_string(svg_dir.join(format!("frame-{frame_idx:06}.svg"))).unwrap();
		assert!(svg.starts_with(r#"<svg xmlns="http://www.w3.org/2000/svg" width="512" height="512" viewBox="0 0 512 512">"#));
		assert!(!svg.contains("<rect "));
		assert_eq!(svg.matches("<path ").count(), expected_paths);
	}

	// 3. Scaled 2x PNG sequence (1024x1024) with opaque background
	let opaque_dir = tmp.path().join("png_2x_opaque");
	let mut opaque_opts = SequenceExportOptions::new("swing", SequenceFormat::Png, 12, 12);
	opaque_opts.scale = 2.0;
	opaque_opts.transparent_background = false;
	let opaque_report = export_asset_sequence(decode(&bytes), &opaque_dir, &opaque_opts).unwrap();
	assert_eq!((opaque_report.width, opaque_report.height), (1024, 1024));
	let opaque_pixmap = Pixmap::decode_png(&fs::read(opaque_dir.join("frame-000012.png")).unwrap()).unwrap();
	assert_eq!((opaque_pixmap.width(), opaque_pixmap.height()), (1024, 1024));
	let corner = opaque_pixmap.pixel(0, 0).unwrap();
	assert_eq!((corner.red(), corner.green(), corner.blue(), corner.alpha()), (255, 255, 255, 255));

	// 4. Optional byte-for-byte parity check against `animation-render` when ANIMATION_RENDER_BIN is provided
	if let Ok(render_bin) = std::env::var("ANIMATION_RENDER_BIN") {
		let ar_dir = tmp.path().join("animation_render");
		let run = Command::new(&render_bin)
			.args([
				g2da_path.to_str().unwrap(),
				"swing",
				ar_dir.to_str().unwrap(),
				"--start",
				"11000",
				"--end",
				"15000",
				"--fps",
				"24",
				"--width",
				"512",
				"--height",
				"512",
				"--format",
				"both",
			])
			.output()
			.unwrap();
		assert!(run.status.success(), "{}", String::from_utf8_lossy(&run.stderr));
		for (offset, frame_idx) in (11u32..=14).enumerate() {
			let seq_svg = fs::read_to_string(svg_dir.join(format!("frame-{frame_idx:06}.svg"))).unwrap();
			let ar_svg = fs::read_to_string(ar_dir.join(format!("frame-{offset:06}.svg"))).unwrap();
			assert_eq!(seq_svg, ar_svg, "SVG mismatch at frame {frame_idx}");

			let seq_png = fs::read(png_dir.join(format!("frame-{frame_idx:06}.png"))).unwrap();
			let ar_png = fs::read(ar_dir.join(format!("frame-{offset:06}.png"))).unwrap();
			let seq_pix = Pixmap::decode_png(&seq_png).unwrap();
			let ar_pix = Pixmap::decode_png(&ar_png).unwrap();
			assert_eq!((seq_pix.width(), seq_pix.height()), (ar_pix.width(), ar_pix.height()), "PNG dimensions mismatch at frame {frame_idx}");
			assert_eq!(seq_pix.data(), ar_pix.data(), "PNG RGBA pixels mismatch at frame {frame_idx}");
		}
	}
}

#[test]
fn invalid_frame_range_scale_and_unwritable_paths_fail_cleanly() {
	let tmp = tempfile::tempdir().unwrap();
	let g2da_path = tmp.path().join("swing.g2da");
	let bytes = compile_swing_g2da_bytes(&g2da_path);

	// Start > end
	let bad_range = SequenceExportOptions::new("swing", SequenceFormat::Png, 14, 11);
	let err = export_asset_sequence(decode(&bytes), &tmp.path().join("bad_range"), &bad_range).unwrap_err();
	assert!(err.to_string().contains("Invalid frame range"), "{err}");

	// End exceeds clip duration (24 frames)
	let out_of_bounds = SequenceExportOptions::new("swing", SequenceFormat::Png, 0, 99);
	let err = export_asset_sequence(decode(&bytes), &tmp.path().join("oob"), &out_of_bounds).unwrap_err();
	assert!(err.to_string().contains("exceeds clip 'swing' length"), "{err}");

	// Invalid scales
	for bad_scale in [0.0_f32, -1.0, f32::NAN, 20.0] {
		let mut opts = SequenceExportOptions::new("swing", SequenceFormat::Png, 11, 12);
		opts.scale = bad_scale;
		let err = export_asset_sequence(decode(&bytes), &tmp.path().join("bad_scale"), &opts).unwrap_err();
		assert!(err.to_string().contains("Invalid resolution scale"), "{err}");
	}

	// Output path is an existing regular file
	let existing_file = tmp.path().join("not_a_dir.txt");
	fs::write(&existing_file, b"keep").unwrap();
	let valid_opts = SequenceExportOptions::new("swing", SequenceFormat::Svg, 11, 12);
	let err = export_asset_sequence(decode(&bytes), &existing_file, &valid_opts).unwrap_err();
	assert!(err.to_string().contains("not a directory"), "{err}");
	assert_eq!(fs::read(&existing_file).unwrap(), b"keep");

	// Read-only output directory on Unix
	#[cfg(unix)]
	{
		use std::os::unix::fs::PermissionsExt;
		let readonly_dir = tmp.path().join("readonly");
		fs::create_dir(&readonly_dir).unwrap();
		fs::set_permissions(&readonly_dir, fs::Permissions::from_mode(0o555)).unwrap();
		let err = export_asset_sequence(decode(&bytes), &readonly_dir, &valid_opts).unwrap_err();
		fs::set_permissions(&readonly_dir, fs::Permissions::from_mode(0o755)).unwrap();
		assert!(err.to_string().contains("not writable"), "{err}");
		assert!(fs::read_dir(&readonly_dir).unwrap().next().is_none());
	}
}

#[test]
fn stepped_sequences_keep_source_indices_and_sample_absolute_rational_ticks() {
	use graphite_animation_export::sequence::{render_frame_svg, render_svg_to_png};
	let tmp = tempfile::tempdir().unwrap();
	let bytes = compile_swing_g2da_bytes(&tmp.path().join("swing.g2da"));
	let player = Player::compile(decode(&bytes)).unwrap();
	let actor = player.instance();
	for (p, q, step, start, end, indices) in [
		(24, 1, 5, 3, 22, vec![3, 8, 13, 18]),
		(24000, 1001, 5, 2, 22, vec![2, 7, 12, 17, 22]),
		(30000, 1001, 1, 14, 16, vec![14, 15, 16]),
		(24, 1, u32::MAX, 11, 14, vec![11]),
	] {
		for format in [SequenceFormat::Png, SequenceFormat::Svg] {
			let dir = tmp.path().join(format!("{p}-{step}-{}", format.extension()));
			let mut opts = SequenceExportOptions::new("swing", format, start, end);
			opts.fps = p;
			opts.fps_denominator = q;
			opts.step = step;
			let result = export_asset_sequence(decode(&bytes), &dir, &opts).unwrap();
			assert_eq!(result.frame_count, indices.len());
			assert_eq!(fs::read_dir(&dir).unwrap().count(), indices.len());
			for (&index, file) in indices.iter().zip(result.files) {
				assert_eq!(file, dir.join(format!("frame-{index:06}.{}", format.extension())));
				let tick = f64::from(index) * 24000. * f64::from(q) / f64::from(p);
				let frame = actor.sample("swing", tick).unwrap();
				let svg = render_frame_svg(&frame, &opts, 512, 512).unwrap();
				let expected = match format {
					SequenceFormat::Png => render_svg_to_png(&svg, 512, 512).unwrap(),
					SequenceFormat::Svg => svg.into_bytes(),
				};
				assert_eq!(fs::read(file).unwrap(), expected, "frame {index} at {tick} ticks");
			}
		}
	}
}

#[test]
fn integer_requests_default_to_consecutive_frames_and_reject_zero_divisors() {
	let opts = SequenceExportOptions::new("swing", SequenceFormat::Svg, 1, 5);
	let mut legacy = serde_json::to_value(&opts).unwrap();
	legacy.as_object_mut().unwrap().remove("step");
	legacy.as_object_mut().unwrap().remove("fps_denominator");
	assert_eq!(serde_json::from_value::<SequenceExportOptions>(legacy).unwrap(), opts);
	for (fps, denominator, step) in [(0, 1, 1), (24, 0, 1), (24, 1, 0)] {
		let invalid = SequenceExportOptions {
			fps,
			fps_denominator: denominator,
			step,
			..opts.clone()
		};
		assert!(invalid.validate_basic().is_err());
	}
}

fn two_clips() -> animation_asset::Asset {
	serde_json::from_value(serde_json::json!({
		"version":1, "ticksPerSecond":24000, "root":"actor",
		"definitions":[{"id":"actor", "clips":[{"name":"swing","duration":24000},{"name":"run","duration":12000}]}]
	}))
	.unwrap()
}

#[test]
fn batch_progress_keeps_absolute_indices_across_clips_and_cancels_before_publish() {
	use graphite_animation_export::sequence::{BatchReport, SequenceControl, SequencePlan, SequenceState, export_asset_plan};
	use std::sync::mpsc;
	for format in [SequenceFormat::Png, SequenceFormat::Svg] {
		let tmp = tempfile::tempdir().unwrap();
		let output = tmp.path();
		let mut swing = SequenceExportOptions::new("swing", format, 3, 22);
		swing.fps = 24000;
		swing.fps_denominator = 1001;
		swing.step = 5;
		swing.width = 32;
		swing.height = 24;
		let run = SequenceExportOptions {
			clip: "run".into(),
			start_frame: 1,
			end_frame: 11,
			scale: 2.,
			..swing.clone()
		};
		let plan = SequencePlan::Batch(vec![swing.clone(), run]);
		let ext = format.extension();
		let first = output.join(format!("swing/frame-000003.{ext}"));
		fs::create_dir(output.join("swing")).unwrap();
		fs::write(&first, b"original").unwrap();
		fs::write(output.join("manifest.json"), b"original").unwrap();
		let expected = [3, 8, 13, 18, 1, 6, 11];
		for stop in [1, 4, 5, 7, 8] {
			let (send, receive) = mpsc::channel();
			let token = SequenceControl::default();
			let control = token.clone().observe(move |sample| {
				send.send(sample.clone()).unwrap();
				if sample.completed == stop {
					token.cancel();
				}
			});
			let result = export_asset_plan(two_clips(), output, &plan, &control);
			let samples: Vec<_> = receive.try_iter().collect();
			assert_eq!(samples.len() as u64, stop.min(7));
			for (i, sample) in samples.iter().enumerate() {
				assert_eq!((sample.completed, sample.total, sample.source_frame), (i as u64 + 1, 7, expected[i]));
				assert_eq!(sample.clip, if i < 4 { "swing" } else { "run" });
			}
			assert!(samples.windows(2).all(|p| p[0].elapsed_ms <= p[1].elapsed_ms));
			if stop <= 7 {
				assert!(result.is_err());
				assert_eq!(control.snapshot().state, SequenceState::Cancelled);
				assert_eq!(fs::read(&first).unwrap(), b"original");
				assert_eq!(fs::read(output.join("manifest.json")).unwrap(), b"original");
				assert_eq!(fs::read_dir(output).unwrap().count(), 2);
				assert_eq!(fs::read_dir(output.join("swing")).unwrap().count(), 1);
			} else {
				let report = result.unwrap();
				assert_eq!(control.snapshot().state, SequenceState::Complete);
				assert_eq!(report.frame_count, 7);
				assert_eq!((report.clips[1].width, report.clips[1].height, report.clips[1].frame_count), (64, 48, 3));
				let manifest: BatchReport = serde_json::from_slice(&fs::read(output.join("manifest.json")).unwrap()).unwrap();
				assert_eq!(manifest, report);
				for (i, index) in expected.iter().enumerate() {
					let clip = if i < 4 { "swing" } else { "run" };
					assert!(output.join(format!("{clip}/frame-{index:06}.{ext}")).is_file());
				}
				assert_eq!(fs::read_dir(output).unwrap().count(), 3);
			}
		}
		let flat = output.join("flat");
		let control = SequenceControl::default();
		let cancel = control.clone();
		let observer = control.observe(move |_| cancel.cancel());
		assert!(export_asset_plan(two_clips(), &flat, &SequencePlan::Single(swing.clone()), &observer).is_err());
		assert_eq!(fs::read_dir(&flat).unwrap().count(), 0);
		let legacy = export_asset_sequence(two_clips(), &flat, &swing).unwrap();
		assert_eq!(fs::read(&first).unwrap(), fs::read(&legacy.files[0]).unwrap());
		assert_eq!(fs::read_dir(flat).unwrap().count(), 4);
	}
}

#[test]
fn invalid_batch_and_late_commit_failure_preserve_existing_files() {
	use graphite_animation_export::sequence::{SequenceControl, SequencePlan, SequenceState, export_asset_plan};
	let output = tempfile::tempdir().unwrap();
	let swing = SequenceExportOptions::new("swing", SequenceFormat::Svg, 1, 3);
	let run = SequenceExportOptions::new("run", SequenceFormat::Svg, 0, 4);
	let execute = |clips| {
		let control = SequenceControl::default();
		assert!(export_asset_plan(two_clips(), output.path(), &SequencePlan::Batch(clips), &control).is_err());
		assert_eq!(control.snapshot().state, SequenceState::Failed);
	};
	execute(vec![]);
	execute(vec![swing.clone(), swing.clone()]);
	execute(vec![swing.clone(), SequenceExportOptions { end_frame: 99, ..run.clone() }]);
	assert_eq!(output.path().read_dir().unwrap().count(), 0);
	// The manifest destination obstructs the last rename after all frames are staged.
	fs::create_dir(output.path().join("manifest.json")).unwrap();
	fs::create_dir(output.path().join("swing")).unwrap();
	let original = output.path().join("swing/frame-000001.svg");
	fs::write(&original, b"previous").unwrap();
	execute(vec![swing, run]);
	assert_eq!(fs::read(original).unwrap(), b"previous");
	assert_eq!(output.path().read_dir().unwrap().count(), 2);
	assert_eq!(output.path().join("swing").read_dir().unwrap().count(), 1);
}

#[test]
fn cli_batch_writes_a_manifest_and_keeps_per_clip_overrides_and_warnings() {
	let tmp = tempfile::tempdir().unwrap();
	let settings = tmp.path().join("settings.json");
	let output = tmp.path().join("output");
	fs::write(
		&settings,
		r#"{
		"format":"svg", "fps":24000, "fpsDenominator":1001, "startFrame":3, "endFrame":22, "step":5,
		"clips":[{"clip":"swing"},{"clip":"11/101","startFrame":11,"endFrame":14,"step":2}]
	}"#,
	)
	.unwrap();
	let run = Command::new(env!("CARGO_BIN_EXE_graphite-animation-export"))
		.arg("../../editor/src/messages/portfolio/document/storage_tests/fixtures/swing.graphite")
		.arg(&output)
		.arg("--sequence")
		.arg(&settings)
		.output()
		.unwrap();
	let progress = String::from_utf8(run.stderr).unwrap();
	assert!(run.status.success(), "{progress}");
	assert!(progress.contains("1 / 6 · swing · frame 3"), "{progress}");
	assert!(progress.contains("6 / 6 · 11/101 · frame 13"), "{progress}");
	let manifest: serde_json::Value = serde_json::from_slice(&fs::read(output.join("manifest.json")).unwrap()).unwrap();
	assert_eq!(manifest, serde_json::from_slice::<serde_json::Value>(&run.stdout).unwrap());
	assert_eq!(manifest["frameCount"], 6);
	assert_eq!(manifest["clips"][0]["resolvedClip"], "scene");
	assert!(!manifest["clips"][0]["warnings"].as_array().unwrap().is_empty());
	assert!(output.join("swing/frame-000008.svg").is_file());
	assert!(output.join("11%2F101/frame-000013.svg").is_file());
}
