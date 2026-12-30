use animation_asset::{AssetCodec, Binary, Value};
use animation_player::{Layer, Player};
use clap::{Parser, ValueEnum};
use resvg::{tiny_skia::Pixmap, usvg};
use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};

mod svg;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

#[derive(Clone, Copy, ValueEnum)]
enum Format {
	Svg,
	Png,
	Both,
}

/// Render a G2DA clip in the half-open tick interval [start, end).
#[derive(Parser)]
struct Args {
	asset: PathBuf,
	clip: String,
	output: PathBuf,
	#[arg(long, default_value_t = 24)]
	fps: u32,
	#[arg(long, default_value_t = 0)]
	start: u32,
	/// Defaults to the end of the first lap.
	#[arg(long)]
	end: Option<u32>,
	#[arg(long = "loop")]
	looping: bool,
	#[arg(long, default_value_t = 512)]
	width: u32,
	#[arg(long, default_value_t = 512)]
	height: u32,
	/// World X of the viewport's left edge.
	#[arg(long, default_value_t = 0, allow_negative_numbers = true)]
	x: i32,
	/// World Y of the viewport's top edge.
	#[arg(long, default_value_t = 0, allow_negative_numbers = true)]
	y: i32,
	#[arg(long, value_enum, default_value = "both")]
	format: Format,
	/// Draw joint chains, sockets and surface sockets over the artwork.
	#[arg(long)]
	debug: bool,
	/// Set a root scalar or boolean. Repeat for multiple parameters.
	#[arg(long = "param", value_name = "NAME=VALUE")]
	parameters: Vec<String>,
}

fn png(svg: &str, width: u32, height: u32) -> Result<Vec<u8>> {
	let tree = usvg::Tree::from_str(svg, &usvg::Options::default(), &usvg::Resolvers::default())?;
	let mut pixmap = Pixmap::new(width, height).ok_or("invalid raster dimensions")?;
	resvg::render(&tree, Default::default(), &mut pixmap.as_mut());
	Ok(pixmap.encode_png()?)
}

fn render(args: Args) -> Result<()> {
	let player = Player::compile(Binary::decode(&fs::read(&args.asset)?)?)?;
	let asset = player.asset();
	let root = asset.definitions.iter().find(|d| d.id == asset.root).unwrap();
	let clip = root.clips.iter().find(|c| c.name == args.clip).ok_or_else(|| format!("unknown root clip '{}'", args.clip))?;
	let end = args.end.unwrap_or(clip.duration);
	if args.start >= end || args.fps == 0 || args.width == 0 || args.height == 0 {
		return Err("expected start < end and positive fps, width and height".into());
	}
	let mut instance = player.instance();
	for pair in &args.parameters {
		let (name, raw) = pair.split_once('=').ok_or("expected NAME=VALUE")?;
		let value = match raw.parse::<bool>() {
			Ok(b) => Value::Bool(b),
			Err(_) => Value::Scalar(raw.parse()?),
		};
		instance.set_parameter(name, value)?;
	}
	let parent = args.output.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
	fs::create_dir_all(parent)?;
	let staging = tempfile::tempdir_in(parent)?;
	// Derive every sample from its integer ordinal. A non-divisible fps must never drift across an exposure boundary.
	let rate = u64::from(asset.ticks_per_second);
	let fps = u64::from(args.fps);
	let frames = (u64::from(end - args.start) * fps).div_ceil(rate);
	for index in 0..frames {
		let elapsed = index * rate;
		let tick = f64::from(args.start) + (elapsed / fps) as f64 + (elapsed % fps) as f64 / f64::from(args.fps);
		let mut layer = Layer::new(&args.clip, tick);
		layer.looping = args.looping;
		let frame = instance.blend(&[layer], 0)?;
		let svg = svg::draw(&frame, asset, &args)?;
		let path = staging.path().join(format!("frame-{index:06}"));
		if matches!(args.format, Format::Png | Format::Both) {
			fs::write(path.with_extension("png"), png(&svg, args.width, args.height)?)?;
		}
		if matches!(args.format, Format::Svg | Format::Both) {
			fs::write(path.with_extension("svg"), svg)?;
		}
	}
	// Finish sampling and encoding before publishing any files. A retry replaces only this sequence's named frames.
	if args.output.exists() {
		for file in staging.path().read_dir()? {
			let file = file?;
			fs::rename(file.path(), args.output.join(file.file_name()))?;
		}
	} else {
		fs::rename(staging.path(), &args.output)?;
	}
	println!("{frames} frames, {}x{} at {} fps in {}", args.width, args.height, args.fps, args.output.display());
	Ok(())
}

fn main() -> Result<()> {
	render(Args::parse())
}
