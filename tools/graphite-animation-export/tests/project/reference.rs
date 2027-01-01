//! In-memory editor observations for the independent Bevy acceptance example.
use kurbo::PathSeg;
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
pub struct Sample {
	pub actor: String,
	pub tick: u32,
	pub wind: u32,
	pub tip: [f64; 2],
	pub flame: f64,
	pub flipped: usize,
	pub poses: Vec<Pose>,
}

#[derive(Serialize, Deserialize)]
pub struct Pose {
	pub path: Vec<String>,
	pub definition: String,
	pub tick: f64,
	pub slots: Vec<Slot>,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
pub struct AuthoredPose {
	pub actor: String,
	pub tick: u32,
	pub tip: [f64; 2],
	pub slots: Vec<Slot>,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
pub struct Slot {
	pub id: String,
	pub attachment: Option<String>,
	pub contours: Vec<Vec<PathSeg>>,
}

#[derive(Serialize, Deserialize)]
pub struct RunSwing {
	pub sample: Sample,
	pub aim: [f64; 2],
	pub controls: serde_json::Value,
	pub leg: f64,
	pub wrist: f64,
}
