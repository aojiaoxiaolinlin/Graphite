//! A common camera keeps motion visible even when the drawings have different bounds.
use crate::engine::{EngineError, EngineResult};
use ab_glyph::{Font, FontRef, ScaleFont, point};
use glam::DVec2;
use graphite_editor::selection::timeline::{Inbetween, SlotPose};
use tiny_skia::{Color, LineCap, Paint, PathBuilder, Pixmap, Rect, Stroke, Transform};

const PANEL: u32 = 264;
pub(super) const WIDTH: u32 = PANEL * 4;
pub(super) const HEIGHT: u32 = 260;

fn caption(image: &mut Pixmap, font: &FontRef, x: u32, y: f32, size: f32, text: &str) {
	let font = font.as_scaled(size);
	let mut position = point(x as f32 + 16., y);
	for ch in text.chars() {
		let mut glyph = font.scaled_glyph(ch);
		glyph.position = position;
		position.x += font.h_advance(glyph.id);
		if position.x > (x + PANEL - 12) as f32 {
			break;
		}
		if let Some(outline) = font.outline_glyph(glyph) {
			let bounds = outline.px_bounds();
			outline.draw(|dx, dy, coverage| {
				let x = bounds.min.x as u32 + dx;
				let y = bounds.min.y as u32 + dy;
				let color = Color::from_rgba8(221, 229, 239, (coverage * 255.) as u8);
				let mut paint = Paint::default();
				paint.set_color(color);
				image.fill_rect(Rect::from_xywh(x as f32, y as f32, 1., 1.).unwrap(), &paint, Transform::identity(), None);
			});
		}
	}
}

fn outline(slot: &SlotPose, project: impl Fn(DVec2) -> [f32; 2]) -> Option<tiny_skia::Path> {
	let mut path = PathBuilder::new();
	if slot.layer_id.is_none() && slot.attachment.is_some() {
		// Logical attachments only have a joint pose. Show its origin and local X axis.
		let [x, y] = project(slot.world.translation);
		let [tx, ty] = project(slot.world.transform_point2(DVec2::X));
		path.push_circle(x, y, 5.);
		path.move_to(x, y);
		path.line_to(tx, ty);
		path.push_circle(tx, ty, 3.);
	}
	let point = |index: u32| project(slot.points[index as usize]);
	for contour in &slot.contours {
		let [x, y] = point(contour.start);
		path.move_to(x, y);
		for segment in &contour.segments {
			match segment.as_slice() {
				[to] => {
					let [x, y] = point(*to);
					path.line_to(x, y);
				}
				[c, to] => {
					let [cx, cy] = point(*c);
					let [x, y] = point(*to);
					path.quad_to(cx, cy, x, y);
				}
				[a, b, to] => {
					let [ax, ay] = point(*a);
					let [bx, by] = point(*b);
					let [x, y] = point(*to);
					path.cubic_to(ax, ay, bx, by, x, y);
				}
				_ => return None,
			}
		}
		if contour.closed {
			path.close();
		}
	}
	path.finish()
}

pub(super) fn render(proposal: &Inbetween) -> EngineResult<Vec<u8>> {
	let panels = [
		("Start", proposal.start_tick, &proposal.start, [144, 179, 236]),
		("Original", proposal.tick, &proposal.original, [255, 172, 115]),
		("Candidate", proposal.tick, &proposal.candidate, [96, 226, 190]),
		("End", proposal.end_tick, &proposal.end, [144, 179, 236]),
	];
	let mut min = DVec2::splat(f64::INFINITY);
	let mut max = DVec2::splat(f64::NEG_INFINITY);
	for (_, _, slot, _) in panels {
		let axis = [slot.world.translation, slot.world.transform_point2(DVec2::X)];
		let points = if slot.layer_id.is_none() { &axis[..] } else { &slot.points[..] };
		for &point in points {
			min = min.min(point);
			max = max.max(point);
		}
	}
	let center = (min + max) * 0.5;
	let scale = 164. / (max - min).max_element().max(1e-8);
	let font = FontRef::try_from_slice(include_bytes!("../../../../node-graph/nodes/text/src/source-sans-pro-regular.ttf")).map_err(|e| EngineError::runtime(e.to_string()))?;
	let mut image = Pixmap::new(WIDTH, HEIGHT).unwrap();
	image.fill(Color::from_rgba8(25, 31, 43, 255));
	let stroke = Stroke {
		width: 2.5,
		line_cap: LineCap::Round,
		..Default::default()
	};
	for (index, (name, tick, slot, [r, g, b])) in panels.into_iter().enumerate() {
		let left = index as u32 * PANEL;
		let project = |point: DVec2| ((point - center) * scale + DVec2::new(f64::from(left + PANEL / 2), 130.)).as_vec2().to_array();
		let mut paint = Paint::default();
		paint.set_color_rgba8(r, g, b, 255);
		image.fill_rect(Rect::from_xywh(left as f32, 0., PANEL as f32 - 2., 3.).unwrap(), &paint, Transform::identity(), None);
		if let Some(path) = outline(slot, project) {
			image.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
		}
		caption(&mut image, &font, left, 28., 21., &format!("{name}  /  {tick}"));
		caption(&mut image, &font, left, 244., 19., slot.attachment.as_deref().unwrap_or("Hidden"));
	}
	image.encode_png().map_err(|e| EngineError::runtime(e.to_string()))
}
