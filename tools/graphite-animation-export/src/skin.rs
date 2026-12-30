use crate::Result;
use animation_asset::{Attachment, Influence, Joint, MeshCache, Morph, PointOffset, PoseRange, Segment, Skin};
use document_format::animation as doc;
use serde::Deserialize;

/// Linear two-joint blend across a band in attachment space.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Bend {
	joints: [String; 2],
	from: [f64; 2],
	to: [f64; 2],
	inverse_bind: Vec<[f64; 6]>,
}

impl Bend {
	pub fn bake(self, joints: &[Joint], art: &mut Attachment) -> Result<()> {
		let index = |name: &str| joints.iter().position(|j| j.id == name).map(|i| i as u32).ok_or_else(|| format!("unknown bend joint '{name}'"));
		let bend = doc::Bend {
			joints: [index(&self.joints[0])?, index(&self.joints[1])?],
			from: self.from,
			to: self.to,
			smooth: false,
		};
		if !bend.valid(joints.len()) {
			return Err("a bend requires two distinct joints and a finite, nonempty band".into());
		}
		bake_bend(bend, self.inverse_bind, art)
	}
}

fn influence(source: doc::Influence) -> Influence {
	Influence {
		joint: source.joint,
		weight: source.weight,
	}
}

fn rows(source: &[Vec<doc::Influence>]) -> Vec<Vec<Influence>> {
	source.iter().map(|row| row.iter().copied().map(influence).collect()).collect()
}

fn offset(source: doc::PointOffset) -> PointOffset {
	PointOffset {
		point: source.point as usize,
		delta: source.delta,
	}
}

/// The rig's joint indices form the prefix of the output joint array. Animated child
/// placements can append driver joints after the source artwork was extracted.
pub(crate) fn include_placement_joints(output: &mut animation_asset::Definition) {
	for skin in output.slots.iter_mut().flat_map(|slot| &mut slot.attachments).filter_map(|art| art.skin.as_mut()) {
		skin.inverse_bind.resize(output.joints.len(), [1., 0., 0., 1., 0., 0.]);
	}
}

pub(crate) fn bind_attachment(binding: &doc::Deformation, art: &mut Attachment) -> Result<()> {
	binding.check_point_count(&art.id, art.points.len())?;
	art.morphs = binding
		.morphs
		.iter()
		.map(|m| Morph {
			name: m.name.clone(),
			offsets: m.offsets.iter().copied().map(offset).collect(),
		})
		.collect();
	let Some(skin) = &binding.skin else { return Ok(()) };
	let inverse_bind = skin.inverse_bind.clone();
	art.mesh = skin.mesh.as_ref().map(|mesh| MeshCache {
		vertices: mesh.vertices.clone(),
		triangles: mesh.triangles.clone(),
		weights: rows(&mesh.weights),
		scale_range: mesh.scale_range,
		pose_ranges: mesh.pose_ranges.iter().map(|p| PoseRange { joint: p.joint, rotation: p.rotation }).collect(),
	});
	if let Some(bend) = skin.bend {
		return bake_bend(bend, inverse_bind, art);
	}
	art.skin = Some(Skin {
		inverse_bind,
		weights: rows(&skin.weights),
	});
	Ok(())
}

fn bake_bend(bend: doc::Bend, inverse_bind: Vec<[f64; 6]>, art: &mut Attachment) -> Result<()> {
	let count = art.points.len();
	let mut pool = doc::BendPool::new(bend, &mut art.points);
	for (p, path) in art.paths.iter_mut().enumerate() {
		for (c, contour) in path.contours.iter_mut().enumerate() {
			let mut from = contour.start;
			let mut knots = Vec::new();
			for segment in std::mem::take(&mut contour.segments) {
				let first = contour.segments.len();
				let mut ends = Vec::new();
				let curve: &[u32] = match segment {
					Segment::Line { to } => &[from, to],
					Segment::Quadratic { control, to } => &[from, control, to],
					Segment::Cubic { control1, control2, to } => &[from, control1, control2, to],
				};
				pool.split(curve, |piece, end| {
					contour.segments.push(match *piece {
						[to] => Segment::Line { to },
						[control, to] => Segment::Quadratic { control, to },
						[control1, control2, to] => Segment::Cubic { control1, control2, to },
						_ => unreachable!("subdivision preserves degree"),
					});
					ends.push(end);
				})?;
				knots.push((first, ends));
				from = segment.end();
			}
			for socket in art.surface_sockets.iter_mut().filter(|s| s.path as usize == p && s.contour as usize == c) {
				let (first, ends) = knots.get(socket.segment as usize).ok_or("invalid source socket segment")?;
				let i = ends.partition_point(|&end| end < socket.t);
				let end = ends.get(i).ok_or("invalid source socket parameter")?;
				let start = if i == 0 { 0. } else { ends[i - 1] };
				socket.segment = u32::try_from(first + i)?;
				socket.t = (socket.t - start) / (end - start);
			}
		}
	}
	for morph in &mut art.morphs {
		if morph.offsets.iter().any(|o| o.point >= count) {
			return Err(format!("{}: unknown source morph point", morph.name).into());
		}
		let added = pool.new_offsets(morph.offsets.iter().map(|o| doc::PointOffset {
			point: o.point as u32,
			delta: o.delta,
		}));
		morph.offsets.extend(added.into_iter().map(offset));
	}
	let weights = |points: &[[f64; 2]]| points.iter().map(|&p| bend.influences(p).map(influence).collect()).collect();
	art.skin = Some(Skin {
		inverse_bind,
		weights: weights(&art.points),
	});
	if let Some(mesh) = &mut art.mesh
		&& mesh.weights.is_empty()
	{
		mesh.weights = weights(&mesh.vertices);
	}
	Ok(())
}
