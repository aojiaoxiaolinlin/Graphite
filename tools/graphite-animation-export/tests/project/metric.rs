use animation_asset::{Contour, Segment};
use animation_player::DVec2;
use kurbo::{CubicBez, Line, ParamCurve, PathSeg, Point, QuadBez};

pub const SCALE: f64 = 9.6;
pub const STEPS: usize = 864;

pub fn polyline(segments: impl IntoIterator<Item = PathSeg>) -> Vec<DVec2> {
	let mut result = Vec::new();
	for segment in segments {
		for i in usize::from(!result.is_empty())..=STEPS {
			let p = segment.eval(i as f64 / STEPS as f64);
			result.push(DVec2::new(p.x, p.y) * SCALE);
		}
	}
	assert!(result.len() > 1 && result.iter().all(|p| p.is_finite()));
	result
}

pub fn delivered(contour: &Contour, points: &[DVec2]) -> Vec<DVec2> {
	let p = |i: u32| {
		let point = points[i as usize];
		Point::new(point.x, point.y)
	};
	let mut from = contour.start;
	let mut edges = Vec::new();
	for &segment in &contour.segments {
		edges.push(match segment {
			Segment::Line { to } => PathSeg::Line(Line::new(p(from), p(to))),
			Segment::Quadratic { control, to } => PathSeg::Quad(QuadBez::new(p(from), p(control), p(to))),
			Segment::Cubic { control1, control2, to } => PathSeg::Cubic(CubicBez::new(p(from), p(control1), p(control2), p(to))),
		});
		from = segment.end();
	}
	assert!(contour.closed);
	if from != contour.start {
		edges.push(PathSeg::Line(Line::new(p(from), p(contour.start))));
	}
	polyline(edges)
}

// Bounds on adjacent segments prune only blocks that cannot improve the minimum.
// Start with a valid upper bound from the corresponding vertex, never assume it is nearest.
pub fn directed(points: &[DVec2], target: &[DVec2]) -> f64 {
	let mut blocks = Vec::new();
	for first in (0..target.len() - 1).step_by(64) {
		let block = &target[first..=(first + 64).min(target.len() - 1)];
		let min = block.iter().copied().reduce(DVec2::min).unwrap();
		let max = block.iter().copied().reduce(DVec2::max).unwrap();
		blocks.push((min, max, block));
	}
	let mut worst = 0_f64;
	let mut previous = target[0];
	for (i, &p) in points.iter().enumerate() {
		let mut nearest = p.distance_squared(target[i.min(target.len() - 1)]).min(p.distance_squared(previous));
		for &(min, max, block) in &blocks {
			if nearest <= worst {
				break;
			}
			if p.distance_squared(p.clamp(min, max)) >= nearest {
				continue;
			}
			for pair in block.windows(2) {
				let edge = pair[1] - pair[0];
				let length = edge.length_squared();
				let t = if length == 0. { 0. } else { ((p - pair[0]).dot(edge) / length).clamp(0., 1.) };
				let on_edge = pair[0] + t * edge;
				let distance = p.distance_squared(on_edge);
				if distance < nearest {
					previous = on_edge;
					nearest = distance;
				}
			}
		}
		worst = worst.max(nearest);
	}
	worst.sqrt()
}

#[test]
fn nearest_segment_and_reverse_direction_both_matter() {
	let edge = [DVec2::ZERO, DVec2::new(2., 0.)];
	let notch = [edge[0], DVec2::new(1., 0.5), edge[1]];
	assert_eq!(directed(&edge, &notch), 0.);
	assert_eq!(directed(&notch, &edge), 0.5);
}
