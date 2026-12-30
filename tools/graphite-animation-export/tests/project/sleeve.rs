//! The 192 px benchmark sleeve starts as two editable cubics, before subdivision.
use super::{Studio, export, pose, run_editor_test};
use animation_asset::{Segment, Value as Input};
use animation_player::{DVec2, MeshFallback, MeshPose};
use kurbo::{CubicBez, ParamCurve, Point};
use serde_json::{Value, json};

fn edge(bottom: bool) -> CubicBez {
	if bottom {
		CubicBez::new((-96., 12.), (-32., 28.), (32., 6.), (96., 12.))
	} else {
		CubicBez::new((-96., -12.), (-32., -12.), (32., -12.), (96., -12.))
	}
}

pub(super) fn mesh(scale: f64) -> Value {
	let mut vertices = Vec::new();
	for side in [false, true] {
		for i in 0..=36 {
			let point = edge(side).eval(f64::from(i) / 36.);
			vertices.push([point.x / scale, point.y / scale]);
		}
	}
	let mut triangles = Vec::new();
	for i in 0..36 {
		triangles.extend([[i, i + 1, i + 37], [i + 37, i + 1, i + 38]]);
	}
	json!({"vertices": vertices, "triangles":[triangles], "scaleRange":[0.5 * scale,2. * scale], "poseRanges":[{"joint":0,"rotation":[-2.1,2.1]}]})
}

async fn draw(studio: &mut Studio) -> (u64, u64, Value) {
	let batch = studio.request(json!({"operations":[
		{"op":"createShapes","shapes":[
			{"name":"sleeve","clientId":"sleeve","fill":"#0a78b4","geometry":{"type":"path","start":[-96,-12],"closed":true,"segments":[
				{"type":"cubic","control1":[-32,-12],"control2":[32,-12],"to":[96,-12]},
				{"type":"line","to":[96,12]},
				{"type":"cubic","control1":[32,6],"control2":[-32,28],"to":[-96,12]}]}},
			{"name":"smear","clientId":"smear","fill":"#e09015","geometry":{"type":"path","start":[5,0],"closed":true,"segments":[
				{"type":"line","to":[0,3]}, {"type":"line","to":[0,-3]}]}}
		]},
		{"op":"groupLayers","clientId":"group","name":"costume","layerIds":["$sleeve","$smear"]}
	]}));
	let (_, created) = studio.editor.apply_document_batch(&batch).unwrap();
	studio.settle().await;
	let symbol = studio.symbol(json!({"op":"createDefinition","layerId":created.refs["group"],"origin":[0,0]})).await;
	let definition: u64 = symbol.refs["definitionId"].parse().unwrap();
	let placement = studio
		.symbol(json!({"op":"placeInstance","definitionId":definition.to_string(),"transform":{"translation":[100,50]}}))
		.await;
	let actor: u64 = placement.refs["instanceId"].parse().unwrap();
	let rig = json!({
		"parameters":{"fold":{"type":"scalar","default":0}},
		"joints":[{"id":"hand","parent":"arm","rest":{"translation":[10,0]}},{"id":"arm","rest":{"translation":[6,4]}}],
		"slots":[{"id":"cloth","joint":"arm","defaultAttachment":"sleeve",
			"attachments":{"sleeve":created.refs["sleeve"].parse::<u64>().unwrap(),"smear":created.refs["smear"].parse::<u64>().unwrap()},
			"deformations":{"sleeve":{"pointCount":8,
				"skin":{"inverseBind":[[1,0,0,1,0,0],[1,0,0,1,10,0]],
					"bend":{"joints":[1,0],"from":[-32,0],"to":[32,0],"smooth":true},"mesh":mesh(1.)},
				"morphs":[{"name":"crease","offsets":[{"point":0,"delta":[0,8]},{"point":4,"delta":[0,-6]}]}]}}
		}]
	});
	studio
		.timeline(json!([
			{"op":"setRig","definitionId":definition,"rig":rig},
			{"op":"putClip","clipId":101,"clip":{"definitionId":definition,"name":"bend","duration":24000,
				"samplers":[{"keys":[0,11000,14000,20000],"values":[0,90_f64.to_radians(),120_f64.to_radians(),90_f64.to_radians()],"interpolation":"linear"}],
				"channels":[{"source":{"sampler":0},"target":{"kind":"joint","joint":"hand","property":"rotation"}},
					{"source":{"parameter":"fold"},"target":{"kind":"morph","slot":"cloth","name":"crease"}}],
				"exposures":[{"slot":"cloth","start":12000,"end":14000,"attachment":"smear"}]}},
			{"op":"bindInstance","instanceId":actor,"clipId":101}
		]))
		.await;
	(definition, actor, rig)
}

// Evaluate the unsplit material point, then blend the two analytic transforms independently.
fn reference(p: Point, angle: f64) -> DVec2 {
	let t = ((p.x + 32.) / 64.).clamp(0., 1.);
	let point = DVec2::new(p.x, p.y);
	DVec2::new(116., 54.) + point.lerp(DVec2::from_angle(angle).rotate(point), t * t * (3. - 2. * t))
}

fn curve_error(rest: &[[f64; 2]], contour: &animation_asset::Contour, points: &[DVec2], angle: f64) -> f64 {
	let mut from = contour.start;
	let mut worst = 0_f64;
	let mut curves = 0;
	for &segment in &contour.segments {
		if let Segment::Cubic { control1, control2, to } = segment {
			let [a, b, c, d] = [from, control1, control2, to].map(|index| {
				let point = points[index as usize];
				Point::new(point.x, point.y)
			});
			let curve = CubicBez::new(a, b, c, d);
			let [x0, x1] = [from, to].map(|i| rest[i as usize][0]);
			for i in 0..=64 {
				let u = f64::from(i) / 64.;
				let t = (x0 + (x1 - x0) * u + 96.) / 192.;
				let expected = reference(edge(x0 > x1).eval(t), angle);
				let point = curve.eval(u);
				worst = worst.max(expected.distance(DVec2::new(point.x, point.y)));
			}
			curves += 1;
		}
		from = segment.end();
	}
	assert!(curves > 2);
	worst
}

// G2DA compacts the pool in traversal order. Compare visible anchors and handles by
// contour and segment, including the newly inserted controls and both end caps.
fn compare(drawing: &graphite_editor::selection::timeline::SlotPose, cloth: &animation_player::SlotPose) -> f64 {
	let [source] = drawing.contours.as_slice() else { panic!("missing editor contour") };
	let [path] = cloth.paths else { panic!("missing delivered path") };
	let [target] = path.contours.as_slice() else { panic!("missing delivered contour") };
	assert!(source.closed && target.closed);
	assert_eq!(source.segments.len(), target.segments.len());
	let error = |a: u32, b: u32| drawing.points[a as usize].distance(cloth.points[b as usize]);
	let mut worst = error(source.start, target.start);
	for (indices, &segment) in source.segments.iter().zip(&target.segments) {
		let delivered: &[u32] = match segment {
			Segment::Line { to } => &[to],
			Segment::Cubic { control1, control2, to } => &[control1, control2, to],
			Segment::Quadratic { .. } => panic!("unexpected degree"),
		};
		assert_eq!(indices.len(), delivered.len());
		for (&a, &b) in indices.iter().zip(delivered) {
			worst = worst.max(error(a, b));
		}
	}
	worst
}

fn check_mesh(mesh: &animation_asset::MeshCache, sampled: &MeshPose, degrees: f64) {
	assert_eq!((mesh.vertices.len(), mesh.triangles[0].len()), (74, 72));
	let positions: Vec<_> = mesh.vertices.iter().map(|&[x, y]| reference(Point::new(x, y), degrees.to_radians())).collect();
	let flipped = mesh.triangles[0]
		.iter()
		.filter(|tri| {
			let [a, b, c] = tri.map(|i| positions[i as usize]);
			(b - a).perp_dot(c - a) < 0.
		})
		.count();
	if degrees == 120. {
		assert_eq!(flipped, 2);
		assert_eq!(*sampled, MeshPose::Retessellate(MeshFallback::FlippedOrDegenerate));
	} else {
		assert_eq!(flipped, 0);
		let MeshPose::Reuse { vertices, triangles } = sampled else { panic!("lost valid mesh") };
		assert_eq!((vertices.len(), triangles[0].len()), (74, 72));
		assert!(vertices.iter().zip(positions).all(|(a, b)| a.distance(b) < 0.001));
	}
}

#[test]
fn sleeve_bends_switches_drawings_and_rejects_flipped_faces() {
	run_editor_test(verify);
}

async fn verify() {
	let mut studio = Studio::new().await;
	let (definition, id, mut rig) = draw(&mut studio).await;
	// Bad source topology, invalid bend joints and invalid cache faces must fail before commit.
	let revision = studio.editor.read_timeline().unwrap().revision;
	for (path, value) in [
		("/pointCount", json!(9)),
		("/skin/bend/joints", json!([0, 2])),
		("/skin/bend/joints", json!([1, 1])),
		("/skin/bend/to", json!([-32, 0])),
		("/skin/mesh/triangles/0/0", json!([0, 1, 74])),
		("/skin/mesh/triangles/0/0", json!([0, 0, 1])),
		("/skin/mesh/poseRanges/0/joint", json!(2)),
	] {
		let mut invalid = rig.clone();
		*invalid["slots"][0]["deformations"]["sleeve"].pointer_mut(path).unwrap() = value;
		let request = studio.request(json!({"operations":[{"op":"setRig","definitionId":definition,"rig":invalid}]}));
		let error = studio.editor.edit_timeline(&request).err().expect("invalid binding accepted");
		assert_eq!(error.code(), "InvalidAnimation", "{path}: {error}");
		assert_eq!(studio.editor.read_timeline().unwrap().revision, revision);
	}
	let data = studio.save().await;
	studio.reopen(data.clone()).await;
	let dir = tempfile::tempdir().unwrap();
	let file = dir.path().join("sleeve.graphite");
	std::fs::write(&file, &data).unwrap();
	let document = graphene_cli::open_document(&file, false).await.unwrap();
	let legacy = document.gdd.unwrap().read_legacy_document().await.unwrap();
	std::fs::write(&file, legacy.as_slice()).unwrap();
	let json = graphene_cli::open_document(&file, false).await.unwrap();
	assert_eq!(json.animation, document.animation);
	let player = export(&data);
	let def = player.asset().definitions.iter().find(|d| d.id == definition.to_string()).unwrap();
	let art = def.slots[0].attachments.iter().find(|a| a.id == "sleeve").unwrap();
	assert_eq!(art.skin.as_ref().unwrap().weights.len(), art.points.len());
	assert!(art.morphs[0].offsets.len() > 2);
	let mut actor = player.instance();
	for (tick, name, fold) in [
		(11000, "sleeve", 0.),
		(12000, "smear", 1.),
		(13999, "smear", 0.),
		(14000, "sleeve", 0.),
		(20000, "sleeve", 1.),
		(11000, "sleeve", 0.),
	] {
		let request = serde_json::from_value(json!({"instanceId":id,"tick":tick,"parameters":{"fold":fold}})).unwrap();
		let expected = studio.editor.sample_timeline(&request).unwrap();
		let drawing = &expected[0].slots[0];
		actor.set_parameter(&format!("{id}.fold"), Input::Scalar(fold)).unwrap();
		let frame = actor.sample("scene", f64::from(tick)).unwrap();
		let actual = pose(&frame, id, &[]);
		let cloth = actual.slot("cloth").unwrap();
		assert_eq!(drawing.attachment.as_deref(), Some(name));
		assert_eq!(cloth.attachment, Some(name));
		assert!(actual.transform("hand").unwrap().world.abs_diff_eq(expected[0].joints["hand"].world, 1e-5));
		assert!(cloth.world.abs_diff_eq(drawing.world, 1e-5));
		if name == "smear" {
			assert_eq!(cloth.mesh, MeshPose::Uncached);
			assert!(drawing.points.is_empty());
			let triangle = [[5., 0.], [0., 3.], [0., -3.]].map(|p| drawing.world.transform_point2(p.into()));
			assert_eq!(cloth.points, triangle);
			continue;
		}
		let contour = &cloth.paths[0].contours[0];
		let difference = compare(drawing, cloth);
		assert!(difference < 0.001, "editor vs player at {tick}: {difference}");
		if fold != 0. {
			assert_eq!(cloth.mesh, MeshPose::Retessellate(MeshFallback::Morph));
			assert_eq!(cloth.points[0], DVec2::new(20., 50.));
			continue;
		}
		let degrees = if tick == 14000 { 120_f64 } else { 90_f64 };
		let error = curve_error(&art.points, contour, &cloth.points, degrees.to_radians());
		assert!(error < 0.5, "{error} px");
		check_mesh(art.mesh.as_ref().unwrap(), &cloth.mesh, degrees);
		println!(
			"{degrees} degrees: {} points, {} segments, max editor/player {difference:.8} px, max curve error {error:.6} px",
			cloth.points.len(),
			contour.segments.len()
		);
	}
	// An unrelated attachment can use explicit rows on the very same slot.
	rig["slots"][0]["deformations"]["smear"] = json!({"pointCount":3,"skin":{
		"inverseBind":[[1,0,0,1,0,0],[1,0,0,1,10,0]],
		"weights":[[{"joint":0,"weight":0.75},{"joint":1,"weight":0.25}],[{"joint":1,"weight":1}],[{"joint":0,"weight":1}]]}});
	studio.timeline(json!([{"op":"setRig","definitionId":definition,"rig":rig}])).await;
	let request = serde_json::from_value(json!({"instanceId":id,"tick":12000})).unwrap();
	let expected = studio.editor.sample_timeline(&request).unwrap();
	let delivered = export(&studio.save().await);
	let frame = delivered.instance().sample("scene", 12000.).unwrap();
	let smear = pose(&frame, id, &[]).slot("cloth").unwrap();
	let anchor = DVec2::new(116., 54.) + 5. * DVec2::X.lerp(DVec2::from_angle(100_f64.to_radians()), 0.75);
	assert!(smear.points[0].abs_diff_eq(anchor, 1e-5));
	assert!(expected[0].slots[0].points[0].abs_diff_eq(anchor, 1e-10));
}
