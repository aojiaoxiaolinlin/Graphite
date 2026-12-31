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
