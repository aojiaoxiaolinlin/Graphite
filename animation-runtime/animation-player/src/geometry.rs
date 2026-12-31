use crate::{Binding, DAffine2, DVec2, Error, Result, SlotPose, TransformPose};
use animation_asset::{Attachment, Influence, MeshCache, Segment, SurfaceSocket, Transform};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, PartialEq)]
pub struct SurfacePose<'a> {
	pub id: &'a str,
	pub position: DVec2,
}

#[derive(Debug, PartialEq)]
pub enum MeshPose<'a> {
	Uncached,
	/// World-space vertices with immutable fill indices grouped by path.
	Reuse {
		vertices: Vec<DVec2>,
		triangles: &'a [Vec<[u32; 3]>],
	},
	/// Tessellate the current world paths with their original fill rules.
	Retessellate(MeshFallback),
}

#[derive(Debug, PartialEq, Eq)]
pub enum MeshFallback {
	Morph,
	Pose,
	Scale,
	FlippedOrDegenerate,
}

#[derive(Debug)]
pub(super) struct DrawingPlan {
	morph_weights: Vec<usize>,
	cache: Option<CachePlan>,
}

#[derive(Debug)]
struct CachePlan {
	positive_areas: Vec<bool>,
	limits: Vec<JointLimit>,
	drivers: Vec<usize>,
}

#[derive(Debug)]
struct JointLimit {
	joint: usize,
	rotation: [f64; 2],
	rest: Option<Transform>,
}

fn valid_range([low, high]: [f64; 2]) -> bool {
	low.is_finite() && high.is_finite() && low <= high
}

fn valid_weights(rows: &[Vec<Influence>], count: usize, joints: usize) -> bool {
	let mut seen = vec![None; joints];
	rows.len() == count
		&& rows.iter().enumerate().all(|(index, row)| {
			let mut sum = 0.;
			for influence in row {
				let Some(last_row) = seen.get_mut(influence.joint as usize) else { return false };
				if last_row.replace(index) == Some(index) || influence.weight < 0. || !influence.weight.is_finite() {
					return false;
				}
				sum += influence.weight;
			}
			(sum - 1.).abs() <= 1e-6
		})
}

impl DrawingPlan {
	pub(super) fn build(art: &Attachment, morph_weights: Vec<usize>, joints: &[Binding]) -> Result<Self> {
		let invalid = |what: &str| Error::Invalid(format!("{}: invalid {what}", art.id));
		let point = |i: u32| (i as usize) < art.points.len();
		for path in &art.paths {
			if path.contours.is_empty() || path.stroke.as_ref().is_some_and(|stroke| !stroke.width.is_finite() || stroke.width <= 0.) {
				return Err(invalid("path or stroke"));
			}
			for contour in &path.contours {
				if !point(contour.start) || contour.segments.is_empty() {
					return Err(invalid("contour start or segment count"));
				}
				for &segment in &contour.segments {
					let controls = match segment {
						Segment::Line { .. } => true,
						Segment::Quadratic { control, .. } => point(control),
						Segment::Cubic { control1, control2, .. } => point(control1) && point(control2),
					};
					if !controls || !point(segment.end()) {
						return Err(invalid("segment point index"));
					}
				}
			}
		}
		for socket in &art.surface_sockets {
			let segment = art
				.paths
				.get(socket.path as usize)
				.and_then(|p| p.contours.get(socket.contour as usize))
				.and_then(|c| c.segments.get(socket.segment as usize));
			if segment.is_none() || !(0.0..=1.0).contains(&socket.t) {
				return Err(invalid("surface socket"));
			}
		}
		if let Some(skin) = &art.skin {
			if skin.inverse_bind.len() != joints.len()
				|| skin.inverse_bind.iter().any(|cols| {
					let matrix = DAffine2::from_cols_array(cols);
					let det = matrix.matrix2.determinant();
					!matrix.is_finite() || !det.is_finite() || det == 0.
				}) {
				return Err(invalid("inverse bind matrix"));
			}
			if !valid_weights(&skin.weights, art.points.len(), joints.len()) {
				return Err(invalid("point skin weights"));
			}
		}
		let cache = art.mesh.as_ref().map(|mesh| CachePlan::build(mesh, art, joints).map_err(invalid)).transpose()?;
		Ok(Self { morph_weights, cache })
	}
}

fn orientation([a, b, c]: [DVec2; 3]) -> Option<bool> {
	let area = (b - a).perp_dot(c - a);
	(area.is_finite() && area != 0.).then_some(area > 0.)
}

impl CachePlan {
	fn build(mesh: &MeshCache, art: &Attachment, joints: &[Binding]) -> std::result::Result<Self, &'static str> {
		if !valid_range(mesh.scale_range) || mesh.scale_range[0] <= 0. {
			return Err("mesh scale range");
		}
		let mut limits = BTreeMap::new();
		let mut drivers = BTreeSet::new();
		if let Some(skin) = &art.skin {
			if !valid_weights(&mesh.weights, mesh.vertices.len(), joints.len()) {
				return Err("mesh skin weights");
			}
			// A separate animated limb must not invalidate this drawing's cache.
			for influence in skin.weights.iter().chain(&mesh.weights).flatten().filter(|w| w.weight > 0.) {
				drivers.insert(influence.joint as usize);
			}
			for &driver in &drivers {
				let mut ancestor = Some(driver);
				while let Some(joint) = ancestor {
					if limits.contains_key(&joint) {
						break;
					}
					let rest = joints[joint].local;
					limits.insert(
						joint,
						JointLimit {
							joint,
							rotation: [rest.rotation; 2],
							rest: Some(rest),
						},
					);
					ancestor = joints[joint].parent;
				}
			}
		} else if !mesh.weights.is_empty() {
			return Err("weights on rigid mesh");
		}
		let mut seen = BTreeSet::new();
		for range in &mesh.pose_ranges {
			let joint = range.joint as usize;
			if joint >= joints.len() || !seen.insert(joint) || !valid_range(range.rotation) {
				return Err("mesh pose range");
			}
			limits.entry(joint).and_modify(|limit| limit.rotation = range.rotation).or_insert(JointLimit {
				joint,
				rotation: range.rotation,
				rest: None,
			});
		}
		if mesh.triangles.len() != art.paths.len() || !mesh.vertices.iter().flatten().all(|n| n.is_finite()) {
			return Err("mesh dimensions or vertices");
		}
		let mut positive_areas = Vec::new();
		for (path, triangles) in art.paths.iter().zip(&mesh.triangles) {
			if path.fill.is_none() != triangles.is_empty() {
				return Err("mesh fill group");
			}
			for tri in triangles {
				if tri.iter().any(|&i| i as usize >= mesh.vertices.len()) {
					return Err("mesh triangle index");
				}
				let points = tri.map(|i| mesh.vertices[i as usize].into());
				positive_areas.push(orientation(points).ok_or("mesh rest triangle area")?);
			}
		}
		if positive_areas.is_empty() {
			return Err("empty mesh");
		}
		Ok(Self {
			positive_areas,
			limits: limits.into_values().collect(),
			drivers: drivers.into_iter().collect(),
		})
	}
}

fn deform(points: &mut [DVec2], rigid: DAffine2, palette: &[DAffine2], rows: &[Vec<Influence>]) {
	if rows.is_empty() {
		for p in points {
			*p = rigid.transform_point2(*p);
		}
		return;
	}
	for (p, row) in points.iter_mut().zip(rows) {
		let mut total = 0.;
		let mut world = DVec2::ZERO;
		for influence in row.iter().filter(|w| w.weight > 0.) {
			world += influence.weight * palette[influence.joint as usize].transform_point2(*p);
			total += influence.weight;
		}
		*p = world / total;
	}
}

fn surface(art: &Attachment, socket: &SurfaceSocket, points: &[DVec2]) -> DVec2 {
	let contour = &art.paths[socket.path as usize].contours[socket.contour as usize];
	let i = socket.segment as usize;
	let start = if i == 0 { contour.start } else { contour.segments[i - 1].end() };
	let at = |i: u32| points[i as usize];
	let t = socket.t;
	let a = at(start);
	match contour.segments[i] {
		Segment::Line { to } => a.lerp(at(to), t),
		Segment::Quadratic { control, to } => a.lerp(at(control), t).lerp(at(control).lerp(at(to), t), t),
		Segment::Cubic { control1, control2, to } => {
			let b = at(control1);
			let c = at(control2);
			let mid = b.lerp(c, t);
			a.lerp(b, t).lerp(mid, t).lerp(mid.lerp(c.lerp(at(to), t), t), t)
		}
	}
}

impl<'a> SlotPose<'a> {
	pub(super) fn draw(
		&mut self,
		art: &'a Attachment,
		plan: &DrawingPlan,
		joints: &[TransformPose],
		display_scale: f64,
		palette: &mut Vec<DAffine2>,
		mesh_vertices_pool: &mut Vec<Vec<DVec2>>,
	) -> Result<()> {
		self.attachment = Some(&art.id);
		self.paths = &art.paths;
		self.points.extend(art.points.iter().copied().map(DVec2::from));
		let mut morphed = false;
		for (morph, &weight) in art.morphs.iter().zip(&plan.morph_weights) {
			morphed |= self.weights[weight] != 0. && !morph.offsets.is_empty();
			for offset in &morph.offsets {
				self.points[offset.point] += self.weights[weight] * DVec2::from(offset.delta);
			}
		}
		palette.clear();
		let mut rows = &[][..];
		if let Some(skin) = &art.skin {
			palette.extend(joints.iter().zip(&skin.inverse_bind).map(|(j, bind)| j.world * DAffine2::from_cols_array(bind)));
			rows = &skin.weights;
		}
		deform(&mut self.points, self.world, palette, rows);
		if self.points.iter().any(|p| !p.is_finite()) {
			return Err(Error::Invalid(format!("{}: non-finite world point", art.id)));
		}
		self.surface_sockets.extend(art.surface_sockets.iter().map(|socket| SurfacePose {
			id: &socket.id,
			position: surface(art, socket, &self.points),
		}));
		if let (Some(mesh), Some(cache)) = (&art.mesh, &plan.cache) {
			self.mesh = if morphed {
				MeshPose::Retessellate(MeshFallback::Morph)
			} else {
				cache.sample(mesh, self.world, palette, joints, display_scale, mesh_vertices_pool)
			};
		}
		Ok(())
	}
}

impl CachePlan {
	fn sample<'a>(
		&self,
		mesh: &'a MeshCache,
		rigid: DAffine2,
		palette: &[DAffine2],
		joints: &[TransformPose],
		display_scale: f64,
		mesh_vertices_pool: &mut Vec<Vec<DVec2>>,
	) -> MeshPose<'a> {
		for limit in &self.limits {
			let local = joints[limit.joint].local;
			let [low, high] = limit.rotation;
			if !(low..=high).contains(&local.rotation) || limit.rest.is_some_and(|rest| local.translation != rest.translation || local.scale != rest.scale) {
				return MeshPose::Retessellate(MeshFallback::Pose);
			}
		}
		// The singular values include non-uniform scaling and shear from nested instances.
		let in_range = |transform: DAffine2| {
			let [a, b, c, d] = transform.matrix2.to_cols_array();
			let sum = (a + d).hypot(b - c);
			let diff = (a - d).hypot(b + c);
			let min = (sum - diff).abs() * 0.5 * display_scale;
			let max = (sum + diff) * 0.5 * display_scale;
			min >= mesh.scale_range[0] && max <= mesh.scale_range[1]
		};
		let valid_scale = if palette.is_empty() {
			in_range(rigid)
		} else {
			self.drivers.iter().all(|&i| in_range(palette[i]))
		};
		if !valid_scale {
			return MeshPose::Retessellate(MeshFallback::Scale);
		}
		let mut vertices = mesh_vertices_pool.pop().unwrap_or_default();
		vertices.clear();
		vertices.extend(mesh.vertices.iter().copied().map(DVec2::from));
		deform(&mut vertices, rigid, palette, &mesh.weights);
		if vertices.iter().any(|p| !p.is_finite()) {
			mesh_vertices_pool.push(vertices);
			return MeshPose::Retessellate(MeshFallback::FlippedOrDegenerate);
		}
		for (tri, &positive) in mesh.triangles.iter().flatten().zip(&self.positive_areas) {
			if orientation(tri.map(|i| vertices[i as usize])) != Some(positive) {
				mesh_vertices_pool.push(vertices);
				return MeshPose::Retessellate(MeshFallback::FlippedOrDegenerate);
			}
		}
		MeshPose::Reuse { vertices, triangles: &mesh.triangles }
	}
}
