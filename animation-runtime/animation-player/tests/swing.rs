use animation_asset::{AssetCodec, Json, Value};
use animation_player::{DVec2, Frame, Layer, MarkerHit, Player};

fn swing() -> Player {
	let source = Json::decode(include_bytes!("../../samples/swing.json")).unwrap();
	assert_eq!(source.ticks_per_second, 24000);
	Player::compile(source).unwrap()
}

fn check_row(frame: &Frame, angle: f64, art: &str, glow: f64) {
	let root = frame.root();
	let arm = root.transform("arm").unwrap();
	assert_eq!(arm.local.rotation, angle);
	assert_eq!(root.slot("armArt").unwrap().attachment, Some(art));
	let sword = frame.pose(&["sword"]).unwrap();
	assert_eq!(sword.tick, glow);
	assert_eq!(sword.world, root.transform("hand").unwrap().world);
	// The tip stays 10 + 1 + 5 design units from the shoulder through both drawings.
	let expected = DVec2::new(2., 3.) + 16. * DVec2::from_angle(angle);
	let tip = sword.transform("tip").unwrap();
	assert!(tip.world.translation.abs_diff_eq(expected, 1e-12));
	assert!(tip.world.matrix2.x_axis.abs_diff_eq(DVec2::from_angle(angle), 1e-12));
}

#[test]
fn rfc_table_is_identical_in_order_after_seeks_and_in_reverse() {
	let player = swing();
	let actor = player.instance();
	let rows = [
		(11000, -1. / 12., "sleeve", 4000.),
		(12000, 0., "smear", 5000.),
		(13000, 1. / 12., "smear", 0.),
		(14000, 1. / 6., "sleeve", 1000.),
		(20000, 2. / 3., "sleeve", 1000.),
	];
	let mut frames = Vec::new();
	for tick in (0..=20000).step_by(1000) {
		let frame = actor.sample("swing", f64::from(tick)).unwrap();
		if let Some(&(_, angle, art, glow)) = rows.iter().find(|row| row.0 == tick) {
			check_row(&frame, angle, art, glow);
			frames.push(frame);
		}
	}
	assert_eq!(frames.len(), rows.len());
	for i in [3, 0, 2, 1, 1, 4, 3, 2, 1, 0] {
		let tick = f64::from(rows[i].0);
		assert_eq!(actor.sample("swing", tick).unwrap(), frames[i]);
		assert_eq!(player.instance().sample("swing", tick).unwrap(), frames[i]);
	}
}

#[test]
fn two_characters_share_the_plan_but_have_independent_inputs_and_outputs() {
	let player = swing();
	let first = player.instance();
	let mut second = player.instance();
	let initial = first.sample("swing", 12000.).unwrap();
	second.set_parameter("wind", Value::Scalar(2.)).unwrap();
	let windy = second.sample("swing", 12000.).unwrap();
	for (frame, angle) in [(&initial, 0.25), (&windy, 0.5)] {
		check_row(frame, 0., "smear", 5000.);
		let sword = frame.pose(&["sword"]).unwrap();
		assert_eq!(sword.parameter("flameTilt"), Some(Value::Scalar(angle)));
		assert_eq!(sword.transform("flame").unwrap().local.rotation, angle);
	}
	assert_eq!(initial.root().slots(), windy.root().slots());
	second.set_time("glow", Some(6500.)).unwrap();
	assert_eq!(second.sample("swing", 12000.).unwrap().pose(&["sword"]).unwrap().tick, 500.);
	assert_eq!(first.sample("swing", 12000.).unwrap(), initial);
}

#[test]
fn independent_flame_clock_keeps_sword_space_and_parent_visibility() {
	let player = swing();
	let mut actor = player.instance();
	let frozen = actor.sample("swing", 13000.).unwrap();
	for (time, angle) in [(0., 0.), (6000., 0.125), (12000., 0.25), (18000., 0.125)] {
		actor.set_time("flame", Some(time)).unwrap();
		let frame = actor.sample("swing", 13000.).unwrap();
		check_row(&frame, 1. / 12., "smear", 0.);
		assert_eq!(frame.root(), frozen.root());
		let sword = frame.pose(&["sword"]).unwrap();
		let original = frozen.pose(&["sword"]).unwrap();
		assert_eq!(sword.slot("bladeArt"), original.slot("bladeArt"));
		assert_eq!(sword.transform("tip"), original.transform("tip"));
		let flame = sword.transform("flame").unwrap();
		assert_eq!(flame.local.rotation, angle);
		let blade = sword.transform("blade").unwrap().world;
		assert_eq!(flame.world.translation, blade.transform_point2(DVec2::new(4., 0.)));
		assert!(flame.world.matrix2.x_axis.abs_diff_eq(DVec2::from_angle(1. / 12. + angle), 1e-12));
	}
	actor.set_time("flame", None).unwrap();
	assert_eq!(actor.sample("swing", 13000.).unwrap(), frozen);
	actor.set_time("glow", Some(-1.)).unwrap();
	assert!(actor.sample("swing", 7999.99).unwrap().pose(&["sword"]).is_none());
	assert_eq!(actor.sample("swing", 8000.).unwrap().pose(&["sword"]).unwrap().tick, 5999.);
}

#[test]
fn exposure_edges_are_exact_while_curves_sample_subticks() {
	let player = swing();
	let actor = player.instance();
	for (tick, art) in [(11999.75, "sleeve"), (12000., "smear"), (13999.75, "smear"), (14000., "sleeve")] {
		let frame = actor.sample("swing", tick).unwrap();
		check_row(&frame, (tick - 12000.) / 12000., art, (tick - 7000.).rem_euclid(6000.));
	}
	let looped = Layer {
		looping: true,
		..Layer::new("swing", 36000.)
	};
	assert_eq!(actor.blend(&[looped], 0).unwrap(), actor.sample("swing", 12000.).unwrap());
	assert_eq!(actor.sample("swing", 50000.).unwrap(), actor.sample("swing", 24000.).unwrap());
}

#[test]
fn marker_queries_are_explicit_open_left_closed_right_and_count_every_lap() {
	let player = swing();
	let actor = player.instance();
	let hits = |from, to, looping| player.markers("swing", from, to, looping).unwrap().collect::<Vec<_>>();
	let pass = |tick| MarkerHit { name: "sword_pass", tick };
	assert_eq!(hits(11000, 14000, false), [pass(12000)]);
	for _ in 0..100 {
		actor.sample("swing", 12000.).unwrap();
	}
	assert_eq!(hits(11000, 12000, false), [pass(12000)]);
	assert!(hits(12000, 14000, false).is_empty());
	assert!(hits(12000, 12000, true).is_empty());
	assert!(hits(14000, 11000, true).is_empty());
	assert_eq!(hits(11000, 60000, true), [pass(12000), pass(36000), pass(60000)]);
	assert_eq!(hits(11000, 60000, false), [pass(12000)]);
	assert_eq!(hits(12000, 36000, true), [pass(36000)]);
}
