//! Immutable animation plans, independent host inputs and history-free frame sampling.
//!
//! ```rust
//! use animation_asset::{AssetCodec, Json, Value};
//! use animation_player::Player;
//!
//! let bytes = include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/../samples/swing.json"));
//! let player = Player::compile(Json::decode(bytes)?)?;
//! let mut actor = player.instance();
//! actor.set_parameter("wind", Value::Scalar(2.))?;
//! let frame = actor.sample("swing", 12000.)?;
//! let sword = frame.pose(&["sword"]).unwrap();
//! assert_eq!(sword.tick, 5000.);
//! assert_eq!(sword.transform("flame").unwrap().local.rotation, 0.5);
//! assert_eq!(player.markers("swing", 11000, 14000, false)?.count(), 1);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

mod compile;
mod curve;
mod geometry;
mod markers;
mod sample;

use animation_asset::{Asset, Tick, Transform};
use std::collections::BTreeMap;
use thiserror::Error;

pub type RigInputs = animation_rig::RigInputs<animation_asset::Value>;
pub type LayerInput = animation_rig::LayerInput<animation_asset::Value>;

pub use geometry::{MeshFallback, MeshPose, SurfacePose};
pub use glam::{DAffine2, DVec2};
pub use markers::MarkerHit;
pub use sample::{Frame, Instance, Layer, Pose, PoseOverrides, SampleScratch, SlotPose, TransformPose};

#[derive(Debug, Error, PartialEq)]
pub enum Error {
	#[error("unsupported animation version {0}")]
	Version(u32),
	#[error("unknown {kind} '{id}'")]
	Unknown { kind: &'static str, id: String },
	#[error("duplicate {kind} '{id}'")]
	Duplicate { kind: &'static str, id: String },
	#[error("{kind} cycle: {0}", .path.join(" -> "))]
	Cycle { kind: &'static str, path: Vec<String> },
	#[error("parameter '{0}' must be scalar")]
	Type(String),
	#[error("parameter '{0}' has the wrong type or is outside its range")]
	Parameter(String),
	#[error("{clip}: multiple writes to {target}.{property}")]
	DuplicateWrite { clip: String, target: String, property: String },
	#[error("{clip}: overlapping exposures for slot '{slot}'")]
	Overlap { clip: String, slot: String },
	#[error("{0}")]
	Invalid(String),
}

type Result<T> = std::result::Result<T, Error>;
type Names<T = usize> = BTreeMap<String, T>;

fn lookup<T: Copy>(names: &Names<T>, kind: &'static str, id: &str) -> Result<T> {
	names.get(id).copied().ok_or_else(|| Error::Unknown { kind, id: id.to_owned() })
}

/// Compile once, then share by reference or Arc. All mutable host inputs live in Instance.
#[derive(Debug)]
pub struct Player {
	asset: Asset,
	plans: Vec<Plan>,
	nodes: Vec<Node>,
	clocks: Names,
}

impl Player {
	pub fn asset(&self) -> &Asset {
		&self.asset
	}

	fn root_definition(&self) -> &animation_asset::Definition {
		&self.asset.definitions[self.nodes[0].definition]
	}

	fn root(&self) -> &Plan {
		&self.plans[self.nodes[0].definition]
	}
}

/// Breadth-first expansion keeps each parent's child results contiguous.
#[derive(Debug)]
struct Node {
	definition: usize,
	first_child: usize,
}

#[derive(Debug)]
struct Plan {
	parameters: Names,
	targets: Names<Target>,
	clip_ids: Names,
	transforms: Vec<Binding>,
	order: Vec<usize>,
	slots: Vec<SlotPlan>,
	children: Vec<ChildPlan>,
	clips: Vec<ClipPlan>,
	layers: Vec<LayerPlan>,
	ik: Vec<IkPlan>,
	skins: Names<BTreeMap<usize, usize>>,
}

#[derive(Debug)]
struct LayerPlan {
	clip: usize,
	mask: Vec<Target>,
}

#[derive(Debug)]
struct IkPlan {
	root: usize,
	mid: usize,
	tip: usize,
	x: usize,
	y: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Target {
	Transform(usize),
	Slot(usize),
	Child(usize),
}

#[derive(Debug)]
struct Binding {
	parent: Option<usize>,
	local: Transform,
}

#[derive(Debug)]
struct ChildPlan {
	definition: usize,
	binding: Binding,
}

#[derive(Debug)]
struct SlotPlan {
	binding: Binding,
	attachments: Names,
	default: Option<usize>,
	weights: Names,
	drawings: Vec<geometry::DrawingPlan>,
}

#[derive(Debug)]
struct ClipPlan {
	inputs: Vec<Input>,
	tracks: Vec<Track>,
	exposures: Vec<Vec<Span>>,
	children: Vec<ChildTrack>,
}

#[derive(Debug)]
enum Input {
	Time(Option<usize>),
	Parameter(usize),
}

#[derive(Debug)]
struct Track {
	source: Source,
	scale_by: Option<usize>,
	target: Target,
	property: Property,
}

#[derive(Debug)]
enum Source {
	Sampler(usize),
	Parameter(usize),
}

#[derive(Debug, Copy, Clone)]
enum Property {
	X,
	Y,
	Rotation,
	ScaleX,
	ScaleY,
	Weight(usize),
	Parameter(usize),
}

#[derive(Debug)]
struct Span {
	start: Tick,
	end: Tick,
	attachment: Option<usize>,
}

#[derive(Debug)]
struct ChildTrack {
	instance: usize,
	clip: usize,
	clock: Option<usize>,
}
