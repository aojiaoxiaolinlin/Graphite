//! Load the same two-bone fixture through the public codecs and compiler.
use crate::skin::{Method, PIN, SCALE, Sleeve};
use crate::{measure, scene};
use animation_asset::{Asset, AssetCodec, Binary, Contour, FillRule, Influence, Json, MeshCache, Path, PoseRange, Precision, Segment, Skin, SurfaceSocket, Winding};
use animation_player::Player;
use std::hint::black_box;

fn weights(sleeve: &Sleeve) -> Vec<Vec<Influence>> {
	sleeve
		.bindings
		.iter()
		.map(|p| {
			[Influence { joint: 0, weight: p.weight }, Influence { joint: 1, weight: 1. - p.weight }]
				.into_iter()
				.filter(|w| w.weight > 0.)
				.collect()
		})
		.collect()
}

fn dressed() -> Asset {
	let mut asset = scene::eased();
	let split = Sleeve::new(Method::Split);
	let mesh = Sleeve::new(Method::Mesh);
	let art = &mut asset.definitions[0].slots[0].attachments[0];
	art.points = split.bindings.iter().map(|p| p.position.to_array()).collect();
	let stride = (art.points.len() / 2) as u32;
	let mut segments = Vec::new();
	for to in (3..stride).step_by(3) {
		segments.push(Segment::Cubic {
			control1: to - 2,
			control2: to - 1,
			to,
		});
	}
	segments.push(Segment::Line { to: 2 * stride - 1 });
	for to in (stride..2 * stride - 1).step_by(3).rev() {
		segments.push(Segment::Cubic {
			control1: to + 2,
			control2: to + 1,
			to,
		});
	}
	art.paths.push(Path {
		contours: vec![Contour {
			start: 0,
			segments,
			closed: true,
			winding: Winding::Clockwise,
		}],
		fill_rule: FillRule::NonZero,
		fill: Some([10, 120, 180, 255]),
		stroke: None,
	});
	let segment = split.knots.partition_point(|&k| k < PIN) - 1;
	let start = split.knots[segment];
	art.surface_sockets.push(SurfaceSocket {
		id: "pin".into(),
		path: 0,
		contour: 0,
		segment: segment as u32,
		t: (PIN - start) / (split.knots[segment + 1] - start),
	});
	// Joint order in swing.json is hand, arm. Both pivot at the hand, ten units from the arm.
	let unit = 1. / SCALE;
	art.skin = Some(Skin {
		inverse_bind: vec![[unit, 0., 0., unit, 0., 0.], [unit, 0., 0., unit, 10., 0.]],
		weights: weights(&split),
	});
	art.mesh = Some(MeshCache {
		vertices: mesh.bindings.iter().map(|p| p.position.to_array()).collect(),
		triangles: vec![mesh.triangles.iter().map(|t| t.map(u32::from)).collect()],
		weights: weights(&mesh),
		scale_range: [0.5, 2.],
		pose_ranges: (0..2).map(|joint| PoseRange { joint, rotation: [-2.1, 2.1] }).collect(),
	});
	asset
}

fn report<C: AssetCodec>(label: &str, bytes: &[u8])
where
	C::Error: std::fmt::Debug,
{
	let decode = || C::decode(black_box(bytes)).unwrap();
	let (p50, p95) = measure(16, |_| {
		black_box(decode());
	});
	let (load50, load95) = measure(16, |_| {
		black_box(Player::compile(decode()).unwrap());
	});
	println!("{label} {} {p50:.0} {p95:.0} {load50:.0} {load95:.0}", bytes.len());
}

pub(super) fn run() {
	println!("fixture/codec, bytes, decode p50/p95 ns, decode + compile p50/p95 ns");
	let swing = include_bytes!("../../samples/swing.json");
	report::<Json>("swing/source", swing);
	for (name, asset) in [("swing", Json::decode(swing).unwrap()), ("sleeve", dressed())] {
		report::<Json>(&format!("{name}/compact"), &serde_json::to_vec(&asset).unwrap());
		report::<Binary>(&format!("{name}/f32"), &Binary::encode(&asset).unwrap());
		report::<Binary>(&format!("{name}/f64"), &Binary::encode_with_precision(&asset, Precision::F64).unwrap());
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::skin::{Bones, SCALE};
	use animation_player::{MeshFallback, MeshPose};

	#[test]
	fn compiled_sleeve_follows_split_curve_and_rejects_the_120_degree_fold() {
		let mut asset = dressed();
		let clip = &mut asset.definitions[0].clips[0];
		clip.channels.retain(|channel| channel.target == "hand");
		clip.samplers[0].values = vec![0., 90_f64.to_radians(), 120_f64.to_radians(), 0.];
		let bytes = Binary::encode(&asset).unwrap();
		let player = Player::compile(Binary::decode(&bytes).unwrap()).unwrap();
		let mut actor = player.instance();
		actor.set_display_scale(SCALE).unwrap();
		for (tick, degrees) in [(14900., 120), (10300., 90), (0., 0)] {
			let frame = actor.sample("swing", tick).unwrap();
			let slot = frame.root().slot("armArt").unwrap();
			assert_eq!(slot.points.len(), 62);
			let center = frame.root().transform("hand").unwrap().world.translation;
			let pin = (slot.surface_sockets[0].position - center) * SCALE;
			assert!(pin.distance(Bones::bent(degrees).reference(0, PIN)) < 0.13);
			if degrees == 120 {
				assert_eq!(slot.mesh, MeshPose::Retessellate(MeshFallback::FlippedOrDegenerate));
			} else {
				let MeshPose::Reuse { ref vertices, triangles } = slot.mesh else { panic!("valid cache rejected") };
				assert_eq!((vertices.len(), triangles[0].len()), (74, 72));
				assert!(((vertices[36] - center) * SCALE).distance(Bones::bent(degrees).reference(0, 1.)) < 1e-5);
			}
		}
	}
}
