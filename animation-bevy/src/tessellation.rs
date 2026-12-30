use crate::components::{RetessellationReason, SlotMeshMode};
use crate::error::AnimationBevyError;
use animation_asset::{FillRule, Path as AnimPath, Segment};
use animation_player::{DVec2, MeshPose, SlotPose};
use bevy::asset::RenderAssetUsages;
use bevy::color::{Color, LinearRgba};
use bevy::mesh::{Indices, Mesh, PrimitiveTopology};
use lyon_tessellation::math::point;
use lyon_tessellation::path::Path as LyonPath;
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

/// Build a Bevy [`Mesh`] for `slot`, reusing the deformed mesh cache when valid and
/// falling back to `lyon_tessellation` when `MeshPose::Retessellate` or `MeshPose::Uncached`.
pub fn build_slot_mesh(slot: &SlotPose<'_>, z_offset: f32, flip_y: bool) -> Result<BuiltSlotMesh, AnimationBevyError> {
	if slot.attachment.is_none() || slot.paths.is_empty() {
		return Ok(BuiltSlotMesh {
			mesh: empty_mesh(),
			mode: SlotMeshMode::Empty,
			vertex_count: 0,
			triangle_count: 0,
			fill_color: None,
			stroke_color: None,
		});
	}

	let mut positions: Vec<[f32; 3]> = Vec::new();
	let mut normals: Vec<[f32; 3]> = Vec::new();
	let mut colors: Vec<[f32; 4]> = Vec::new();
	let mut indices: Vec<u32> = Vec::new();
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
				for v in vertices {
					positions.push(to_mesh_pos(*v, z_offset, flip_y));
					normals.push([0.0, 0.0, 1.0]);
					colors.push(linear);
				}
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
				&mut positions,
				&mut normals,
				&mut colors,
				&mut indices,
				&mut first_fill_color,
			)?;
			SlotMeshMode::Retessellated(Some(RetessellationReason::from(reason)))
		}
		MeshPose::Uncached => {
			tessellate_fills(
				slot,
				z_offset,
				flip_y,
				&mut positions,
				&mut normals,
				&mut colors,
				&mut indices,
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
		&mut positions,
		&mut normals,
		&mut colors,
		&mut indices,
		&mut first_stroke_color,
	)?;

	let vertex_count = positions.len();
	let triangle_count = indices.len() / 3;
	let mut mesh = Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::default());
	mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, positions);
	mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, normals);
	mesh.insert_attribute(Mesh::ATTRIBUTE_COLOR, colors);
	mesh.insert_indices(Indices::U32(indices));

	Ok(BuiltSlotMesh {
		mesh,
		mode,
		vertex_count,
		triangle_count,
		fill_color: first_fill_color,
		stroke_color: first_stroke_color,
	})
}

#[allow(clippy::too_many_arguments)]
fn tessellate_fills(
	slot: &SlotPose<'_>,
	z_offset: f32,
	flip_y: bool,
	positions: &mut Vec<[f32; 3]>,
	normals: &mut Vec<[f32; 3]>,
	colors: &mut Vec<[f32; 4]>,
	indices: &mut Vec<u32>,
	first_fill_color: &mut Option<Color>,
) -> Result<(), AnimationBevyError> {
	let mut tessellator = FillTessellator::new();
	for path in slot.paths {
		let Some(rgba) = path.fill else { continue };
		let color = rgba8_to_color(rgba);
		first_fill_color.get_or_insert(color);
		let linear = rgba8_to_linear(rgba);
		let lyon_path = build_lyon_path(path, &slot.points, flip_y);
		let fill_rule = match path.fill_rule {
			FillRule::NonZero => LyonFillRule::NonZero,
			FillRule::EvenOdd => LyonFillRule::EvenOdd,
		};
		let options = FillOptions::tolerance(TESSELLATION_TOLERANCE).with_fill_rule(fill_rule);
		let mut buffers: VertexBuffers<[f32; 2], u32> = VertexBuffers::new();
		tessellator
			.tessellate_path(
				&lyon_path,
				&options,
				&mut BuffersBuilder::new(&mut buffers, |v: FillVertex| v.position().to_array()),
			)
			.map_err(|err| AnimationBevyError::Tessellation(format!("{err:?}")))?;
		append_buffers(&buffers, z_offset, linear, positions, normals, colors, indices);
	}
	Ok(())
}

#[allow(clippy::too_many_arguments)]
fn tessellate_strokes(
	slot: &SlotPose<'_>,
	z_offset: f32,
	flip_y: bool,
	positions: &mut Vec<[f32; 3]>,
	normals: &mut Vec<[f32; 3]>,
	colors: &mut Vec<[f32; 4]>,
	indices: &mut Vec<u32>,
	first_stroke_color: &mut Option<Color>,
) -> Result<(), AnimationBevyError> {
	let mut tessellator = StrokeTessellator::new();
	for path in slot.paths {
		let Some(stroke) = &path.stroke else { continue };
		let color = rgba8_to_color(stroke.color);
		first_stroke_color.get_or_insert(color);
		let linear = rgba8_to_linear(stroke.color);
		let lyon_path = build_lyon_path(path, &slot.points, flip_y);
		let options = StrokeOptions::tolerance(TESSELLATION_TOLERANCE).with_line_width(stroke.width as f32);
		let mut buffers: VertexBuffers<[f32; 2], u32> = VertexBuffers::new();
		tessellator
			.tessellate_path(
				&lyon_path,
				&options,
				&mut BuffersBuilder::new(&mut buffers, |v: StrokeVertex| v.position().to_array()),
			)
			.map_err(|err| AnimationBevyError::Tessellation(format!("{err:?}")))?;
		append_buffers(&buffers, z_offset, linear, positions, normals, colors, indices);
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
	for &[x, y] in &buffers.vertices {
		positions.push([x, y, z_offset]);
		normals.push([0.0, 0.0, 1.0]);
		colors.push(linear_color);
	}
	indices.extend(buffers.indices.iter().map(|&idx| base + idx));
}

fn build_lyon_path(path: &AnimPath, points: &[DVec2], flip_y: bool) -> LyonPath {
	let mut builder = LyonPath::builder();
	let to_pt = |idx: u32| {
		let p = points[idx as usize];
		let y = if flip_y { -p.y } else { p.y };
		point(p.x as f32, y as f32)
	};
	for contour in &path.contours {
		builder.begin(to_pt(contour.start));
		for &segment in &contour.segments {
			match segment {
				Segment::Line { to } => {
					builder.line_to(to_pt(to));
				}
				Segment::Quadratic { control, to } => {
					builder.quadratic_bezier_to(to_pt(control), to_pt(to));
				}
				Segment::Cubic { control1, control2, to } => {
					builder.cubic_bezier_to(to_pt(control1), to_pt(control2), to_pt(to));
				}
			}
		}
		builder.end(contour.closed);
	}
	builder.build()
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
