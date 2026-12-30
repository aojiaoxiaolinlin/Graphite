//! Load the editor's actual G2DA file and sample one or both public entries.
mod support;

use animation_asset::{AssetCodec, Binary, Value};
use animation_player::Player;
use std::hint::black_box;
use support::{live_bytes, measure};

fn main() {
	let bytes = std::fs::read(std::env::args_os().nth(1).expect("swing.g2da")).unwrap();
	let load = || Player::compile(Binary::decode(&bytes).unwrap()).unwrap();
	println!("G2DA {} B", bytes.len());
	measure("Player decode + compile", |_| load());
	let player = load();
	let scene = player.asset().definitions.iter().find(|d| d.id == player.asset().root).unwrap();
	assert_eq!(scene.instances.len(), 2);
	for count in [1, 2] {
		let before = live_bytes();
		let actors: Vec<_> = scene.instances[..count]
			.iter()
			.enumerate()
			.map(|(i, placement)| {
				let mut actor = player.instance();
				actor.set_display_scale(9.6).unwrap();
				actor.set_parameter(&format!("{}.wind", placement.id), Value::Scalar((i + 1) as f64)).unwrap();
				(actor, format!("{}/101", placement.id))
			})
			.collect();
		let inputs = live_bytes() - before;
		let frames: Vec<_> = actors.iter().map(|(actor, clip)| actor.sample(clip, 11000.).unwrap()).collect();
		let resident = live_bytes() - before;
		black_box(&frames);
		println!("Player x{count} inputs {inputs} B, with retained frame {resident} B");
		measure(&format!("Player x{count} sample + drop"), |tick| {
			for (actor, clip) in &actors {
				black_box(actor.sample(clip, f64::from(tick)).unwrap());
			}
		});
	}
}
