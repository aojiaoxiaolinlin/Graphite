use super::{Args, Result};
use animation_asset::{Asset, FillRule, Segment};
use animation_player::{DVec2, Frame};
use std::fmt::Write;

fn paint(svg: &mut String, property: &str, [r, g, b, a]: [u8; 4]) -> std::fmt::Result {
	write!(svg, r##" {property}="#{r:02x}{g:02x}{b:02x}" {property}-opacity="{}""##, f64::from(a) / 255.)
}

fn dot(svg: &mut String, point: DVec2, color: &str) -> std::fmt::Result {
	writeln!(svg, r#"<circle cx="{}" cy="{}" r="3" fill="{color}"/>"#, point.x, point.y)
}

fn overlay(svg: &mut String, frame: &Frame, asset: &Asset) -> std::fmt::Result {
	writeln!(svg, r##"<g stroke="#10172d" stroke-width="1">"##)?;
	for pose in frame.poses() {
		let definition = asset.definitions.iter().find(|d| d.id == pose.definition).unwrap();
		let position = |id: &str| pose.transform(id).unwrap().world.translation;
		for joint in &definition.joints {
			let end = position(&joint.id);
			if let Some(parent) = &joint.parent {
				let start = position(parent);
				writeln!(svg, r##"<path d="M{} {}L{} {}" stroke="#02d9fe" stroke-width="2"/>"##, start.x, start.y, end.x, end.y)?;
			}
			dot(svg, end, "#02d9fe")?;
		}
		for socket in &definition.sockets {
			dot(svg, position(&socket.id), "#ffce35")?;
		}
		for socket in pose.slots().iter().flat_map(|slot| &slot.surface_sockets) {
			dot(svg, socket.position, "#ff4580")?;
		}
	}
	writeln!(svg, "</g>")
}

pub fn draw(frame: &Frame, asset: &Asset, args: &Args) -> Result<String> {
	let Args { width, height, x, y, .. } = args;
	let mut svg = format!(
		r#"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}" viewBox="{x} {y} {width} {height}">
"#
	);
	for slot in frame.poses().flat_map(|pose| pose.slots()) {
		let point = |index: u32| {
			let p = slot.points[index as usize];
			format!("{} {}", p.x, p.y)
		};
		for path in slot.paths {
			let rule = match path.fill_rule {
				FillRule::NonZero => "nonzero",
				FillRule::EvenOdd => "evenodd",
			};
			write!(svg, r#"<path fill-rule="{rule}""#)?;
			if let Some(fill) = path.fill {
				paint(&mut svg, "fill", fill)?;
			} else {
				svg.push_str(r#" fill="none""#);
			}
			if let Some(stroke) = &path.stroke {
				paint(&mut svg, "stroke", stroke.color)?;
				let width = stroke.width * slot.world.matrix2.determinant().abs().sqrt();
				write!(svg, r#" stroke-width="{width}""#)?;
			}
			svg.push_str(r#" d=""#);
			for contour in &path.contours {
				write!(svg, "M{}", point(contour.start))?;
				for &segment in &contour.segments {
					match segment {
						Segment::Line { to } => write!(svg, "L{}", point(to))?,
						Segment::Quadratic { control, to } => write!(svg, "Q{} {}", point(control), point(to))?,
						Segment::Cubic { control1, control2, to } => write!(svg, "C{} {} {}", point(control1), point(control2), point(to))?,
					}
				}
				if contour.closed {
					svg.push('Z');
				}
			}
			svg.push_str("\"/>\n");
		}
	}
	if args.debug {
		overlay(&mut svg, frame, asset)?;
	}
	svg.push_str("</svg>\n");
	Ok(svg)
}
