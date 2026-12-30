use animation_asset::{AssetCodec, Binary, Json};
use resvg::tiny_skia::Pixmap;
use std::fs;
use std::process::Command;

#[test]
fn nested_frames_have_holes_correct_timing_and_reproducible_pixels() {
	let asset = Json::decode(
		br#"{
        "version":1,"ticksPerSecond":100,"root":"actor",
        "definitions":[
            {"id":"actor","instances":[{"id":"prop","definition":"shape"}],
             "clips":[{"name":"swing","duration":100,"children":[{"instance":"prop","clip":"on","start":50}]}]},
            {"id":"shape","joints":[{"id":"root"}],
             "slots":[{"id":"tile","defaultAttachment":"ring","attachments":[{
                 "id":"ring","points":[[5,5],[35,5],[35,35],[5,35],[12,12],[28,12],[28,28],[12,28]],
                 "paths":[{"fillRule":"even_odd","fill":[240,32,32,127],"contours":[
                     {"start":0,"closed":true,"winding":"clockwise","segments":[{"type":"line","to":1},{"type":"line","to":2},{"type":"line","to":3}]},
                     {"start":4,"closed":true,"winding":"clockwise","segments":[{"type":"line","to":5},{"type":"line","to":6},{"type":"line","to":7}]}
                 ]}]
             }]}],"clips":[{"name":"on","duration":100}]}
        ]}"#,
	)
	.unwrap();
	let temp = tempfile::tempdir().unwrap();
	let file = temp.path().join("ring.g2da");
	fs::write(&file, Binary::encode(&asset).unwrap()).unwrap();
	for name in ["a", "b"] {
		let dir = temp.path().join(name);
		let result = Command::new(env!("CARGO_BIN_EXE_animation-render"))
			.arg(&file)
			.arg("swing")
			.arg(&dir)
			.args(["--width", "42", "--height", "40", "--fps", "3", "--start", "20", "--end", "121", "--loop"])
			.output()
			.unwrap();
		assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
		assert_eq!(dir.read_dir().unwrap().count(), 8);
		for index in 0..4 {
			let base = dir.join(format!("frame-{index:06}"));
			let pixmap = Pixmap::load_png(base.with_extension("png")).unwrap();
			assert_eq!((pixmap.width(), pixmap.height()), (42, 40));
			assert_eq!(pixmap.pixel(20, 20).unwrap().alpha(), 0);
			let visible = index == 1 || index == 2;
			assert_eq!(pixmap.pixel(7, 7).unwrap().alpha(), if visible { 127 } else { 0 });
			let svg = fs::read_to_string(base.with_extension("svg")).unwrap();
			assert_eq!(svg.contains(r#"fill-rule="evenodd""#), visible);
		}
	}
	for file in temp.path().join("a").read_dir().unwrap() {
		let file = file.unwrap();
		assert_eq!(fs::read(file.path()).unwrap(), fs::read(temp.path().join("b").join(file.file_name())).unwrap());
	}
}
