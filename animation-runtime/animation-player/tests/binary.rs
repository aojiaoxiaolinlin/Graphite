use animation_asset::{AssetCodec, Binary, Json, Precision, Value};
use animation_player::{Layer, Player};

#[test]
fn swing_frames_and_loop_markers_match_json_at_boundaries_and_subticks() {
	let asset = Json::decode(include_bytes!("../../samples/swing.json")).unwrap();
	let direct = Player::compile(asset).unwrap();
	for precision in [Precision::F32, Precision::F64] {
		let encoded = Binary::encode_with_precision(direct.asset(), precision).unwrap();
		let binary = Player::compile(Binary::decode(&encoded).unwrap()).unwrap();
		assert!(direct.markers("swing", 0, 72000, true).unwrap().eq(binary.markers("swing", 0, 72000, true).unwrap()));
		let mut left = direct.instance();
		let mut right = binary.instance();
		for clock in [None, Some(5999.75)] {
			for actor in [&mut left, &mut right] {
				actor.set_parameter("wind", Value::Scalar(1.75)).unwrap();
				actor.set_time("glow", clock).unwrap();
			}
			for tick in [0., 7999.5, 8000., 11000., 11999.75, 12000., 13000., 14000., 20000., 24000., 36000.] {
				let layer = Layer {
					looping: true,
					..Layer::new("swing", tick)
				};
				assert_eq!(left.blend(&[layer], 0).unwrap(), right.blend(&[layer], 0).unwrap());
			}
		}
	}
}

#[test]
fn adjacent_u32_ticks_parameter_keys_and_signed_child_offsets_survive_float_packing() {
	let asset = Json::decode(
		br#"{
        "version":1, "ticksPerSecond":4294967295, "root":"root", "definitions":[{
            "id":"root", "joints":[{"id":"joint"}], "instances":[{"id":"child","definition":"inner"}],
            "parameters":[{"name":"speed","type":"scalar","default":1.000000001}],
            "slots":[{"id":"slot","attachments":[{"id":"last"}]}],
            "clips":[{"name":"clip","duration":4294967295,"samplers":[
                {"input":"time","keys":[4294967294,4294967295],"values":[0.1,0.8],"interpolation":"cubic_bezier","handles":[[[0.22,0.3],[0.7,0.9]]]},
                {"input":"speed","keys":[1,1.000000002],"values":[2,4],"interpolation":"linear"}],
                "channels":[{"sampler":0,"target":"joint","property":"x"},{"sampler":1,"target":"joint","property":"y"}],
                "children":[{"instance":"child","clip":"loop","mode":"loop","start":4294967294,"offset":-1}],
                "exposures":[{"slot":"slot","start":4294967294,"end":4294967295,"attachment":"last"}],
                "markers":[{"time":4294967294,"name":"penultimate"},{"time":4294967295,"name":"last"},{"time":0,"name":"start"}]}]},
            {"id":"inner","clips":[{"name":"loop","duration":7}]}]}
    "#,
	)
	.unwrap();
	let direct = Player::compile(asset).unwrap();
	for precision in [Precision::F32, Precision::F64] {
		let encoded = Binary::encode_with_precision(direct.asset(), precision).unwrap();
		let binary = Player::compile(Binary::decode(&encoded).unwrap()).unwrap();
		let end = u64::from(u32::MAX);
		assert_eq!(binary.asset().ticks_per_second, u32::MAX);
		let hits = binary.markers("clip", end - 2, end, true).unwrap().map(|m| (m.tick, m.name)).collect::<Vec<_>>();
		assert_eq!(hits, [(end - 1, "penultimate"), (end, "last"), (end, "start")]);
		for tick in [end as f64 - 1.5, end as f64 - 1., end as f64 - 0.25, end as f64] {
			let expected = direct.instance().sample("clip", tick).unwrap();
			let actual = binary.instance().sample("clip", tick).unwrap();
			assert_eq!(expected.pose(&["child"]), actual.pose(&["child"]));
			assert_eq!(expected.root().slots(), actual.root().slots());
			let a = expected.root().transform("joint").unwrap().local.translation;
			let b = actual.root().transform("joint").unwrap().local.translation;
			assert_eq!(a[1], b[1]);
			assert!((a[0] - b[0]).abs() < 1e-7);
			if matches!(precision, Precision::F64) {
				assert_eq!(expected, actual);
			}
		}
	}
}
