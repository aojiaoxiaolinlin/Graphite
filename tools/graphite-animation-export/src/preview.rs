//! Inspector sampling uses the delivered player and the sequence writer's SVG painter.
//! No editor graph evaluation is needed when scrubbing or changing live inputs.
use crate::{Result, sequence};
use animation_player::{DVec2, Frame, Player, PoseOverrides, RigInputs};
use resvg::tiny_skia::Pixmap;

pub struct Socket<'a> {
	pub id: &'a str,
	pub position: DVec2,
	pub pose_index: usize,
}

pub struct Scene<'a> {
	pub frame: Frame<'a>,
	pub sockets: Vec<Socket<'a>>,
	/// Placement IDs in the same breadth-first order as Frame::poses().
	pub paths: Vec<Vec<&'a str>>,
	min: DVec2,
	max: DVec2,
}

impl<'a> Scene<'a> {
	/// Apply overrides only to the selected instance, including nested placements.
	pub fn sample(player: &'a Player, clip: &str, tick: u64, path: &[&str], rig: &RigInputs, pose: PoseOverrides) -> Result<Self> {
		let mut actor = player.instance();
		actor.set_rig(path, rig)?;
		actor.set_pose_overrides(path, pose)?;
		let frame = actor.sample(clip, tick as f64)?;
		let mut sockets = Vec::new();
		let mut paths: Vec<Vec<&str>> = vec![Vec::new()];
		let mut min = DVec2::splat(f64::INFINITY);
		let mut max = DVec2::splat(f64::NEG_INFINITY);
		let mut include = |p: DVec2| {
			min = min.min(p);
			max = max.max(p);
		};
		for (pose_index, pose) in frame.poses().enumerate() {
			let def = player.asset().definitions.iter().find(|d| d.id == pose.definition).unwrap();
			for child in &def.instances {
				let mut path = paths[pose_index].clone();
				path.push(&child.id);
				if frame.pose(&path).is_some() {
					paths.push(path);
				}
			}
			for joint in &def.joints {
				let position = pose.transform(&joint.id).unwrap().world.translation;
				include(position);
				// Skinned definitions keep terminal joints in the palette.
				if joint.id == "tip" || joint.id.starts_with("socket") || joint.id.ends_with("_socket") {
					sockets.push(Socket { id: &joint.id, position, pose_index });
				}
			}
			for socket in &def.sockets {
				let position = pose.transform(&socket.id).unwrap().world.translation;
				include(position);
				sockets.push(Socket { id: &socket.id, position, pose_index });
			}
			for slot in pose.slots() {
				for &point in &slot.points {
					include(point);
				}
				for socket in &slot.surface_sockets {
					include(socket.position);
					sockets.push(Socket {
						id: socket.id,
						position: socket.position,
						pose_index,
					});
				}
			}
		}
		if !min.is_finite() || !max.is_finite() {
			min = DVec2::ZERO;
			max = DVec2::ONE;
		}
		Ok(Self { frame, sockets, paths, min, max })
	}

	/// Return a fitted world-space view box and its raster. The overlay must use
	/// the same projection so transformed, shared attachments keep their sockets.
	pub fn render(&self, width: u32, height: u32) -> Result<([f64; 4], Pixmap)> {
		if width == 0 || height == 0 {
			return Err("Preview dimensions must be positive.".into());
		}
		let pixels = DVec2::new(width.into(), height.into());
		let extent = (self.max - self.min).max(DVec2::ONE);
		let size = pixels * (extent / pixels).max_element() * 1.15;
		let origin = (self.min + self.max - size) * 0.5;
		let view = [origin.x, origin.y, size.x, size.y];
		let svg = sequence::render_view(&self.frame, view, width, height, None)?;
		Ok((view, sequence::rasterize(&svg, width, height)?))
	}
}
