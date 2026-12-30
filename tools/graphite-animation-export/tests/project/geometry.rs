use super::{Studio, Swing, pose};
use animation_asset::{AssetCodec, Binary, Contour, MeshCache, Segment, Value};
use animation_player::{DAffine2, DVec2, MeshFallback, MeshPose, Player};
use kurbo::{CubicBez, Line, ParamCurve, PathSeg, Point, QuadBez};
use serde_json::json;

const SCALE: f64 = 9.6;
const STEPS: usize = 864;

fn polyline(segments: impl IntoIterator<Item = PathSeg>) -> Vec<DVec2> {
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

// Independently project the authored paths from fixture.rs using the reopened
// editor's f64 slot transforms. The shared blade was translated by one unit.
fn reference(name: &str, world: DAffine2) -> Vec<DVec2> {
	let point = |x: f64, y| {
		let p = world.transform_point2(DVec2::new(x + f64::from(name == "steel"), y));
		Point::new(p.x, p.y)
	};
	let [a, b, c] = [point(5., 0.), point(0., 1.), point(0., -1.)];
	polyline([
		if name == "smear" {
			PathSeg::Quad(QuadBez::new(a, point(3., 3.), b))
		} else {
			PathSeg::Line(Line::new(a, b))
		},
		if name == "fire" {
			PathSeg::Cubic(CubicBez::new(b, point(-1., 1.), point(-2., -1.), c))
		} else {
			PathSeg::Line(Line::new(b, c))
		},
		PathSeg::Line(Line::new(c, a)),
	])
}

fn delivered(contour: &Contour, points: &[DVec2]) -> Vec<DVec2> {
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
fn directed(points: &[DVec2], target: &[DVec2]) -> f64 {
	let mut blocks = Vec::new();
	for first in (0..target.len() - 1).step_by(64) {
		let block = &target[first..=(first + 64).min(target.len() - 1)];
		let min = block.iter().copied().reduce(DVec2::min).unwrap();
		let max = block.iter().copied().reduce(DVec2::max).unwrap();
		blocks.push((min, max, block));
	}
	let mut worst = 0_f64;
	for (i, &p) in points.iter().enumerate() {
		let mut nearest = p.distance_squared(target[i.min(target.len() - 1)]);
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
				nearest = nearest.min(p.distance_squared(pair[0] + t * edge));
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

// Authoring stores paths. Build an optional v1 cache directly from the exported
// triangular blade and verify the runtime's flip decision independently of distance.
fn cache_blade(player: &Player, swing: &Swing) -> Player {
	let mut asset = Binary::decode(&Binary::encode(player.asset()).unwrap()).unwrap();
	let sword = asset.definitions.iter_mut().find(|d| d.id == swing.definitions[2].to_string()).unwrap();
	let blade = &mut sword.slots.iter_mut().find(|s| s.id == "bladeArt").unwrap().attachments[0];
	assert_eq!(blade.points.len(), 3);
	blade.mesh = Some(MeshCache {
		vertices: blade.points.clone(),
		triangles: vec![vec![[0, 1, 2]]],
		weights: Vec::new(),
		scale_range: [1., 12.],
		pose_ranges: Vec::new(),
	});
	Player::compile(Binary::decode(&Binary::encode(&asset).unwrap()).unwrap()).unwrap()
}

pub fn compare(studio: &Studio, swing: &Swing, player: &Player) {
	let cached = cache_blade(player, swing);
	let mut mesh = cached.instance();
	mesh.set_display_scale(SCALE).unwrap();
	let mut host = player.instance();
	host.set_display_scale(SCALE).unwrap();
	let mut tip = 0_f64;
	let mut outline = 0_f64;
	let mut contours = 0;
	let mut samples = 0;
	for tick in [11000, 12000, 13000, 14000, 20000] {
		for id in swing.actors {
			for wind in [0., 1., 2.] {
				let request = serde_json::from_value(json!({"instanceId":id,"tick":tick,"parameters":{"wind":wind}})).unwrap();
				let poses = studio.editor.sample_timeline(&request).unwrap();
				host.set_parameter(&format!("{id}.wind"), Value::Scalar(wind)).unwrap();
				mesh.set_parameter(&format!("{id}.wind"), Value::Scalar(wind)).unwrap();
				let entry = format!("{id}/101");
				let frame = host.sample(&entry, f64::from(tick)).unwrap();
				let cached_frame = mesh.sample(&entry, f64::from(tick)).unwrap();
				let blade = pose(&cached_frame, id, &swing.path[..2]).slot("bladeArt").unwrap();
				if id == swing.actors[1] {
					assert_eq!(blade.mesh, MeshPose::Retessellate(MeshFallback::FlippedOrDegenerate));
				} else {
					let MeshPose::Reuse { vertices, triangles } = &blade.mesh else {
						panic!("rigid mesh was discarded")
					};
					assert_eq!(*vertices, blade.points);
					assert_eq!(*triangles, [vec![[0, 1, 2]]]);
				}
				assert_eq!(poses.len(), 4);
				assert_eq!(frame.poses().count(), poses.len() + 1);
				for (index, expected) in poses.iter().enumerate() {
					let actual = pose(&frame, id, &swing.path[..index]);
					assert_eq!(actual.definition, expected.definition_id.0.to_string());
					assert!(expected.path.iter().map(|step| step.0).eq(swing.path[..index].iter().copied()));
					assert_eq!(expected.definition_id.0, swing.definitions[index]);
					assert_eq!(expected.clip_id.0, 101 + index as u64);
					assert_eq!(actual.tick, expected.tick);
					assert_eq!(actual.slots().len(), expected.slots.len());
					for (art, drawing) in actual.slots().iter().zip(&expected.slots) {
						assert_eq!((art.id, art.attachment), (drawing.id.as_str(), drawing.attachment.as_deref()));
						let Some(name) = art.attachment else {
							assert!(art.paths.is_empty() && art.points.is_empty());
							continue;
						};
						assert_eq!(art.paths.len(), 1);
						assert_eq!(art.paths[0].contours.len(), 1);
						let a = reference(name, drawing.world);
						let b = delivered(&art.paths[0].contours[0], &art.points);
						let distance = directed(&a, &b).max(directed(&b, &a));
						assert!(distance < 0.5, "{id} at {tick} wind={wind} {name}: {distance} px, start {:?} vs {:?}", a[0], b[0]);
						outline = outline.max(distance);
						contours += 1;
					}
				}
				let sword = pose(&frame, id, &swing.path[..2]);
				let point = sword.transform("tip").unwrap().world.translation;
				let blade = sword.slot("bladeArt").unwrap();
				assert!(blade.points[blade.paths[0].contours[0].start as usize].abs_diff_eq(point, 1e-10));
				let error = point.distance(poses[2].joints["tip"].world.translation) * SCALE;
				assert!(error.is_finite());
				tip = tip.max(error);
				samples += 1;
			}
		}
	}
	println!("{samples} samples, {contours} contours at {STEPS} subdivisions/segment: max tip {tip:.12} px, max contour {outline:.12} px");
	assert_eq!(samples, 30);
	assert_eq!(contours, 132);
	assert!(tip < 0.5 && outline < 0.5);
}
