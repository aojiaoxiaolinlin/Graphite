use crate::components::{RetessellationReason, SlotMeshMode};
use crate::error::AnimationBevyError;
use animation_asset::{FillRule, Path as AnimPath, Segment};
use animation_player::{DVec2, MeshPose, SlotPose};
use bevy::asset::RenderAssetUsages;
use bevy::color::{Color, LinearRgba};
use bevy::mesh::{Indices, Mesh, PrimitiveTopology, VertexAttributeValues};
use lyon_tessellation::math::point;
use lyon_tessellation::path::PathEvent;
use lyon_tessellation::{
	BuffersBuilder, FillOptions, FillRule as LyonFillRule, FillTessellator, FillVertex, StrokeOptions, StrokeTessellator, StrokeVertex, VertexBuffers,
};

const TESSELLATION_TOLERANCE: f32 = 0.02;
const STROKE_Z_BIAS: f32 = 0.0005;

/// Result of converting one [`SlotPose`] into a renderable Bevy [`Mesh`].
#[derive(Debug)]
pub struct BuiltSlotMesh {
	pub mesh: Mesh,
	pub mode: SlotMeshMode,
	pub vertex_count: usize,
	pub triangle_count: usize,
	pub fill_color: Option<Color>,
	pub stroke_color: Option<Color>,
}

/// Metadata produced when updating a slot mesh in place via [`MeshBuildScratch`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BuiltSlotMeshMeta {
	pub mode: SlotMeshMode,
	pub vertex_count: usize,
	pub triangle_count: usize,
	pub fill_color: Option<Color>,
	pub stroke_color: Option<Color>,
}

/// Reusable tessellators and vertex buffers shared across slots and frames to eliminate
/// per-frame heap allocations during hot-path mesh evaluation.
pub struct MeshBuildScratch {
	fill_tessellator: FillTessellator,
	stroke_tessellator: StrokeTessellator,
	lyon_buffers: VertexBuffers<[f32; 2], u32>,
	path_events: Vec<PathEvent>,
	positions: Vec<[f32; 3]>,
	normals: Vec<[f32; 3]>,
	colors: Vec<[f32; 4]>,
	indices: Vec<u32>,
}

impl Default for MeshBuildScratch {
	fn default() -> Self {
		Self {
			fill_tessellator: FillTessellator::new(),
			stroke_tessellator: StrokeTessellator::new(),
			lyon_buffers: VertexBuffers::new(),
			path_events: Vec::new(),
			positions: Vec::new(),
			normals: Vec::new(),
			colors: Vec::new(),
			indices: Vec::new(),
		}
	}
}

/// Build a Bevy [`Mesh`] for `slot`, reusing the deformed mesh cache when valid and
/// falling back to `lyon_tessellation` when `MeshPose::Retessellate` or `MeshPose::Uncached`.
pub fn build_slot_mesh(slot: &SlotPose<'_>, z_offset: f32, flip_y: bool) -> Result<BuiltSlotMesh, AnimationBevyError> {
	let mut mesh = empty_mesh();
	let mut scratch = MeshBuildScratch::default();
	let meta = update_slot_mesh_in_place(slot, z_offset, flip_y, Some(&mut mesh), &mut scratch)?;
	Ok(BuiltSlotMesh {
		mesh,
		mode: meta.mode,
		vertex_count: meta.vertex_count,
		triangle_count: meta.triangle_count,
		fill_color: meta.fill_color,
		stroke_color: meta.stroke_color,
	})
}

/// Update `target_mesh` in place (reusing its existing attribute/index `Vec` capacities) using
/// reusable tessellators and temporary buffers in `scratch`.
pub(crate) fn update_slot_mesh_in_place(
	slot: &SlotPose<'_>,
	z_offset: f32,
	flip_y: bool,
	mut target_mesh: Option<&mut Mesh>,
	scratch: &mut MeshBuildScratch,
) -> Result<BuiltSlotMeshMeta, AnimationBevyError> {
	if slot.attachment.is_none() || slot.paths.is_empty() {
		if let Some(mesh) = target_mesh {
			clear_mesh_in_place(mesh);
		}
		return Ok(BuiltSlotMeshMeta {
			mode: SlotMeshMode::Empty,
			vertex_count: 0,
			triangle_count: 0,
			fill_color: None,
			stroke_color: None,
		});
	}

	let (mut positions, mut normals, mut colors, mut indices) = match target_mesh.as_deref_mut() {
		Some(mesh) => take_mesh_buffers(mesh),
		None => {
			scratch.positions.clear();
			scratch.normals.clear();
			scratch.colors.clear();
			scratch.indices.clear();
			(
				std::mem::take(&mut scratch.positions),
				std::mem::take(&mut scratch.normals),
				std::mem::take(&mut scratch.colors),
				std::mem::take(&mut scratch.indices),
			)
		}
	};

	let result = build_slot_buffers(
		slot,
		z_offset,
		flip_y,
		scratch,
		&mut positions,
		&mut normals,
		&mut colors,
		&mut indices,
	);

	let vertex_count = positions.len();
	let triangle_count = indices.len() / 3;

	match target_mesh {
		Some(mesh) => put_mesh_buffers(mesh, positions, normals, colors, indices),
		None => {
			scratch.positions = positions;
			scratch.normals = normals;
			scratch.colors = colors;
			scratch.indices = indices;
		}
	}

	let (mode, fill_color, stroke_color) = result?;
	Ok(BuiltSlotMeshMeta {
		mode,
		vertex_count,
		triangle_count,
		fill_color,
		stroke_color,
	})
}

#[allow(clippy::too_many_arguments)]
fn build_slot_buffers(
	slot: &SlotPose<'_>,
	z_offset: f32,
	flip_y: bool,
	scratch: &mut MeshBuildScratch,
	positions: &mut Vec<[f32; 3]>,
	normals: &mut Vec<[f32; 3]>,
	colors: &mut Vec<[f32; 4]>,
	indices: &mut Vec<u32>,
) -> Result<(SlotMeshMode, Option<Color>, Option<Color>), AnimationBevyError> {
	let mut first_fill_color = None;
	let mut first_stroke_color = None;

	let mode = match &slot.mesh {
		MeshPose::Reuse { vertices, triangles } => {
			for (path, path_triangles) in slot.paths.iter().zip(triangles.iter()) {
				let Some(rgba) = path.fill else { continue };
				if path_triangles.is_empty() {
					continue;
				}
				let color = rgba8_to_color(rgba);
				first_fill_color.get_or_insert(color);
				let linear = rgba8_to_linear(rgba);
				let base = positions.len() as u32;
				positions.reserve(vertices.len());
				normals.reserve(vertices.len());
				colors.reserve(vertices.len());
				for v in vertices {
					positions.push(to_mesh_pos(*v, z_offset, flip_y));
					normals.push([0.0, 0.0, 1.0]);
					colors.push(linear);
				}
				indices.reserve(path_triangles.len() * 3);
				for &[a, b, c] in path_triangles {
					if flip_y {
						indices.extend_from_slice(&[base + a, base + c, base + b]);
					} else {
						indices.extend_from_slice(&[base + a, base + b, base + c]);
					}
				}
			}
			SlotMeshMode::ReusedCache
		}
		MeshPose::Retessellate(reason) => {
			tessellate_fills(
				slot,
				z_offset,
				flip_y,
				scratch,
				positions,
				normals,
				colors,
				indices,
				&mut first_fill_color,
			)?;
			SlotMeshMode::Retessellated(Some(RetessellationReason::from(reason)))
		}
		MeshPose::Uncached => {
			tessellate_fills(
				slot,
				z_offset,
				flip_y,
				scratch,
				positions,
				normals,
				colors,
				indices,
				&mut first_fill_color,
			)?;
			SlotMeshMode::Retessellated(None)
		}
	};

	// Always tessellate strokes from the current deformed world paths on top of fills.
	tessellate_strokes(
		slot,
		z_offset + STROKE_Z_BIAS,
		flip_y,
		scratch,
		positions,
		normals,
		colors,
		indices,
		&mut first_stroke_color,
	)?;

	Ok((mode, first_fill_color, first_stroke_color))
}

#[allow(clippy::too_many_arguments)]
fn tessellate_fills(
	slot: &SlotPose<'_>,
	z_offset: f32,
	flip_y: bool,
	scratch: &mut MeshBuildScratch,
	positions: &mut Vec<[f32; 3]>,
	normals: &mut Vec<[f32; 3]>,
	colors: &mut Vec<[f32; 4]>,
	indices: &mut Vec<u32>,
	first_fill_color: &mut Option<Color>,
) -> Result<(), AnimationBevyError> {
	for path in slot.paths {
		let Some(rgba) = path.fill else { continue };
		let color = rgba8_to_color(rgba);
		first_fill_color.get_or_insert(color);
		let linear = rgba8_to_linear(rgba);
		fill_path_events(path, &slot.points, flip_y, &mut scratch.path_events);
		let fill_rule = match path.fill_rule {
			FillRule::NonZero => LyonFillRule::NonZero,
			FillRule::EvenOdd => LyonFillRule::EvenOdd,
		};
		let options = FillOptions::tolerance(TESSELLATION_TOLERANCE).with_fill_rule(fill_rule);
		scratch.lyon_buffers.vertices.clear();
		scratch.lyon_buffers.indices.clear();
		scratch
			.fill_tessellator
			.tessellate(
				scratch.path_events.iter().copied(),
				&options,
				&mut BuffersBuilder::new(&mut scratch.lyon_buffers, |v: FillVertex| v.position().to_array()),
			)
			.map_err(|err| AnimationBevyError::Tessellation(format!("{err:?}")))?;
		append_buffers(&scratch.lyon_buffers, z_offset, linear, positions, normals, colors, indices);
	}
	Ok(())
}

#[allow(clippy::too_many_arguments)]
fn tessellate_strokes(
	slot: &SlotPose<'_>,
	z_offset: f32,
	flip_y: bool,
	scratch: &mut MeshBuildScratch,
	positions: &mut Vec<[f32; 3]>,
	normals: &mut Vec<[f32; 3]>,
	colors: &mut Vec<[f32; 4]>,
	indices: &mut Vec<u32>,
	first_stroke_color: &mut Option<Color>,
) -> Result<(), AnimationBevyError> {
	for path in slot.paths {
		let Some(stroke) = &path.stroke else { continue };
		let color = rgba8_to_color(stroke.color);
		first_stroke_color.get_or_insert(color);
		let linear = rgba8_to_linear(stroke.color);
		fill_path_events(path, &slot.points, flip_y, &mut scratch.path_events);
		let options = StrokeOptions::tolerance(TESSELLATION_TOLERANCE).with_line_width(stroke.width as f32);
		scratch.lyon_buffers.vertices.clear();
		scratch.lyon_buffers.indices.clear();
		scratch
			.stroke_tessellator
			.tessellate(
				scratch.path_events.iter().copied(),
				&options,
				&mut BuffersBuilder::new(&mut scratch.lyon_buffers, |v: StrokeVertex| v.position().to_array()),
			)
			.map_err(|err| AnimationBevyError::Tessellation(format!("{err:?}")))?;
		append_buffers(&scratch.lyon_buffers, z_offset, linear, positions, normals, colors, indices);
	}
	Ok(())
}

fn append_buffers(
	buffers: &VertexBuffers<[f32; 2], u32>,
	z_offset: f32,
	linear_color: [f32; 4],
	positions: &mut Vec<[f32; 3]>,
	normals: &mut Vec<[f32; 3]>,
	colors: &mut Vec<[f32; 4]>,
	indices: &mut Vec<u32>,
) {
	if buffers.indices.is_empty() {
		return;
	}
	let base = positions.len() as u32;
	positions.reserve(buffers.vertices.len());
	normals.reserve(buffers.vertices.len());
	colors.reserve(buffers.vertices.len());
	for &[x, y] in &buffers.vertices {
		positions.push([x, y, z_offset]);
		normals.push([0.0, 0.0, 1.0]);
		colors.push(linear_color);
	}
	indices.reserve(buffers.indices.len());
	indices.extend(buffers.indices.iter().map(|&idx| base + idx));
}

fn fill_path_events(path: &AnimPath, points: &[DVec2], flip_y: bool, events: &mut Vec<PathEvent>) {
	events.clear();
	let to_pt = |idx: u32| {
		let p = points[idx as usize];
		let y = if flip_y { -p.y } else { p.y };
		point(p.x as f32, y as f32)
	};
	for contour in &path.contours {
		let first = to_pt(contour.start);
		let mut current = first;
		events.push(PathEvent::Begin { at: first });
		for &segment in &contour.segments {
			match segment {
				Segment::Line { to } => {
					let next = to_pt(to);
					events.push(PathEvent::Line { from: current, to: next });
					current = next;
				}
				Segment::Quadratic { control, to } => {
					let ctrl = to_pt(control);
					let next = to_pt(to);
					events.push(PathEvent::Quadratic { from: current, ctrl, to: next });
					current = next;
				}
				Segment::Cubic { control1, control2, to } => {
					let ctrl1 = to_pt(control1);
					let ctrl2 = to_pt(control2);
					let next = to_pt(to);
					events.push(PathEvent::Cubic {
						from: current,
						ctrl1,
						ctrl2,
						to: next,
					});
					current = next;
				}
			}
		}
		events.push(PathEvent::End {
			last: current,
			first,
			close: contour.closed,
		});
	}
}

fn take_mesh_buffers(mesh: &mut Mesh) -> (Vec<[f32; 3]>, Vec<[f32; 3]>, Vec<[f32; 4]>, Vec<u32>) {
	let mut positions = match mesh.attribute_mut(Mesh::ATTRIBUTE_POSITION) {
		Some(VertexAttributeValues::Float32x3(v)) => std::mem::take(v),
		_ => Vec::new(),
	};
	let mut normals = match mesh.attribute_mut(Mesh::ATTRIBUTE_NORMAL) {
		Some(VertexAttributeValues::Float32x3(v)) => std::mem::take(v),
		_ => Vec::new(),
	};
	let mut colors = match mesh.attribute_mut(Mesh::ATTRIBUTE_COLOR) {
		Some(VertexAttributeValues::Float32x4(v)) => std::mem::take(v),
		_ => Vec::new(),
	};
	let mut indices = match mesh.indices_mut() {
		Some(Indices::U32(v)) => std::mem::take(v),
		_ => Vec::new(),
	};
	positions.clear();
	normals.clear();
	colors.clear();
	indices.clear();
	(positions, normals, colors, indices)
}

fn put_mesh_buffers(mesh: &mut Mesh, positions: Vec<[f32; 3]>, normals: Vec<[f32; 3]>, colors: Vec<[f32; 4]>, indices: Vec<u32>) {
	match mesh.attribute_mut(Mesh::ATTRIBUTE_POSITION) {
		Some(VertexAttributeValues::Float32x3(v)) => *v = positions,
		_ => mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, positions),
	}
	match mesh.attribute_mut(Mesh::ATTRIBUTE_NORMAL) {
		Some(VertexAttributeValues::Float32x3(v)) => *v = normals,
		_ => mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, normals),
	}
	match mesh.attribute_mut(Mesh::ATTRIBUTE_COLOR) {
		Some(VertexAttributeValues::Float32x4(v)) => *v = colors,
		_ => mesh.insert_attribute(Mesh::ATTRIBUTE_COLOR, colors),
	}
	match mesh.indices_mut() {
		Some(Indices::U32(v)) => *v = indices,
		_ => mesh.insert_indices(Indices::U32(indices)),
	}
}

pub(crate) fn clear_mesh_in_place(mesh: &mut Mesh) {
	if let Some(VertexAttributeValues::Float32x3(v)) = mesh.attribute_mut(Mesh::ATTRIBUTE_POSITION) {
		v.clear();
	}
	if let Some(VertexAttributeValues::Float32x3(v)) = mesh.attribute_mut(Mesh::ATTRIBUTE_NORMAL) {
		v.clear();
	}
	if let Some(VertexAttributeValues::Float32x4(v)) = mesh.attribute_mut(Mesh::ATTRIBUTE_COLOR) {
		v.clear();
	}
	if let Some(Indices::U32(v)) = mesh.indices_mut() {
		v.clear();
	}
}

pub(crate) fn empty_mesh() -> Mesh {
	let mut mesh = Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::default());
	mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, Vec::<[f32; 3]>::new());
	mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, Vec::<[f32; 3]>::new());
	mesh.insert_attribute(Mesh::ATTRIBUTE_COLOR, Vec::<[f32; 4]>::new());
	mesh.insert_indices(Indices::U32(Vec::new()));
	mesh
}

fn to_mesh_pos(p: DVec2, z_offset: f32, flip_y: bool) -> [f32; 3] {
	let y = if flip_y { -p.y } else { p.y };
	[p.x as f32, y as f32, z_offset]
}

fn rgba8_to_color([r, g, b, a]: [u8; 4]) -> Color {
	Color::srgba_u8(r, g, b, a)
}

fn rgba8_to_linear(rgba: [u8; 4]) -> [f32; 4] {
	let linear = LinearRgba::from(rgba8_to_color(rgba));
	[linear.red, linear.green, linear.blue, linear.alpha]
}
