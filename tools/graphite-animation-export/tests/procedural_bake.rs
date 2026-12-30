#[allow(dead_code)]
#[path = "project/fixture.rs"]
mod fixture;

use animation_asset::{AssetCodec, Attachment, Binary, Contour, FillRule, Path, Segment, Value, Winding};
use animation_player::{DVec2, Frame, Player};
use document_format::animation::{Animation, ClipId, Definition, DefinitionId, Instance, InstanceId, LocalTransform, Overrides, ParameterValue, Property, Target};
use fixture::Studio;
use graph_craft::ProtoNodeIdentifier;
use graph_craft::document::{DocumentNode, DocumentNodeImplementation, NodeId, NodeInput, NodeNetwork};
use graphite_animation_export::procedural_bake::{
	BakeStrategy, DiagnosticCode, FitMode, PeriodicBakeSpec, ProceduralBakeReport, SharedGeometryPool, analyze_animation, analyze_network, angle_tolerance_for_pixels, canonicalize_attachment,
	diagnose_parameter_dependency, evaluate_sampler, fit_periodic_sampler, fit_periodic_track, geometry_fingerprint,
};
use graphite_editor::selection::{BakeDiagnosticCode, BakePeriodicMotion, PeriodicFitMode};
use serde_json::json;
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::process::Command;

const SCALE: f64 = 9.6;

#[allow(dead_code)]
fn export(bytes: &[u8]) -> Player {
	export_with_diagnostics(bytes).0
}

#[allow(dead_code)]
fn pose<'a>(frame: &'a Frame<'_>, id: u64, path: &[u64]) -> &'a animation_player::Pose<'a> {
	let ids: Vec<_> = std::iter::once(&id).chain(path).map(u64::to_string).collect();
	frame.pose(&ids.iter().map(String::as_str).collect::<Vec<_>>()).unwrap()
}

fn export_with_diagnostics(bytes: &[u8]) -> (Player, ProceduralBakeReport, Vec<u8>) {
	let dir = tempfile::tempdir().unwrap();
	let file = dir.path().join("procedural.graphite");
	let output = file.with_extension("g2da");
	let diag = file.with_extension("diagnostics.json");
	fs::write(&file, bytes).unwrap();
	let run = Command::new(env!("CARGO_BIN_EXE_graphite-animation-export"))
		.arg(&file)
		.arg(&output)
		.arg("--diagnostics")
		.arg(&diag)
		.output()
		.unwrap();
	assert!(run.status.success(), "export failed:\n{}", String::from_utf8_lossy(&run.stderr));
	let raw = fs::read(&output).unwrap();
	let player = Player::compile(Binary::decode(&raw).unwrap()).unwrap();
	let report: ProceduralBakeReport = serde_json::from_slice(&fs::read(&diag).unwrap()).unwrap();
	(player, report, raw)
}

#[test]
fn shared_geometry_canonicalizes_points_and_deduplicates_identical_contours() {
	let mut a = Attachment {
		id: "wrap_a".into(),
		// Include an unreferenced orphan point at index 0 and negative zero to test compaction & normalization.
		points: vec![[999.0, 999.0], [10.0, -0.0], [20.0, 0.0], [20.0, 5.0], [10.0, 5.0]],
		paths: vec![Path {
			contours: vec![Contour {
				start: 1,
				segments: vec![Segment::Line { to: 2 }, Segment::Line { to: 3 }, Segment::Line { to: 4 }, Segment::Line { to: 1 }],
				closed: true,
				winding: Winding::Clockwise,
			}],
			fill_rule: FillRule::NonZero,
			fill: Some([212, 175, 55, 255]),
			stroke: None,
		}],
		surface_sockets: Vec::new(),
		morphs: Vec::new(),
		skin: None,
		mesh: None,
	};

	// Same geometry stored with a different point-pool permutation.
	let mut b = Attachment {
		id: "wrap_b".into(),
		points: vec![[20.0, 5.0], [10.0, 5.0], [20.0, 0.0], [10.0, 0.0]],
		paths: vec![Path {
			contours: vec![Contour {
				start: 3,
				segments: vec![Segment::Line { to: 2 }, Segment::Line { to: 0 }, Segment::Line { to: 1 }, Segment::Line { to: 3 }],
				closed: true,
				winding: Winding::Clockwise,
			}],
			fill_rule: FillRule::NonZero,
			fill: Some([212, 175, 55, 255]),
			stroke: None,
		}],
		surface_sockets: Vec::new(),
		morphs: Vec::new(),
		skin: None,
		mesh: None,
	};

	let mut pool = SharedGeometryPool::new();
	let rec_a = pool.register(Some(42), "slot:hilt/att:wrap_a", &mut a);
	let rec_b = pool.register(Some(42), "slot:hilt_copy/att:wrap_b", &mut b);

	assert_eq!(a.points.len(), 4, "orphan point must be compacted out");
	assert_eq!(a.points, b.points, "canonical point ordering must be identical");
	assert_eq!(a.paths, b.paths);
	assert_eq!(rec_a.geometry_id, rec_b.geometry_id);
	assert!(rec_a.geometry_id.starts_with("geom/"));

	let summary = pool.summary();
	assert_eq!(summary.unique_geometries, 1);
	assert_eq!(summary.total_consumers, 2);
	assert_eq!(summary.deduplicated_count, 1);

	// Idempotent canonicalization
	let fp_before = geometry_fingerprint(&a);
	canonicalize_attachment(&mut a);
	assert_eq!(fp_before, geometry_fingerprint(&a));
}

#[test]
fn periodic_curve_fitting_compresses_samples_and_preserves_live_wind_parameter() {
	let duration = 24_000_u32;
	let samples: Vec<(u32, f64)> = (0..=240)
		.map(|i| {
			let tick = i * 100;
			let phase = 2.0 * std::f64::consts::PI * (f64::from(tick) / f64::from(duration));
			let angle = 0.25 * phase.sin() + 0.05 * (2.0 * phase).sin();
			(tick, angle)
		})
		.collect();

	// Lever arm = 10 units at 9.6 px/unit => 0.25 px budget (~0.0026 rad).
	let tol = angle_tolerance_for_pixels(0.25, 10.0, SCALE);
	let spec = PeriodicBakeSpec {
		duration,
		time_channel: Some("flame".into()),
		live_scale_parameter: Some("wind".into()),
		target: "flame".into(),
		property: "rotation".into(),
		max_error: tol,
		mode: FitMode::CubicBezier,
	};

	let fitted = fit_periodic_track(&samples, 0, &spec).unwrap();
	assert!(fitted.metrics.key_count <= 15, "expected sparse CubicBezier keys, got {}", fitted.metrics.key_count);
	assert!(fitted.metrics.compression_ratio > 15.0);
	assert!(fitted.metrics.max_error <= tol, "max error {} > {tol}", fitted.metrics.max_error);
	assert_eq!(fitted.channel.scale_by.as_deref(), Some("wind"));
	assert_eq!(fitted.sampler.time_channel.as_deref(), Some("flame"));
	assert_eq!(fitted.metrics.preserved_parameters, vec!["wind".to_string()]);

	// Verify Linear mode also respects max_error.
	let (linear_sampler, linear_metrics) = fit_periodic_sampler(&samples, duration, FitMode::Linear, tol, Some("flame".into())).unwrap();
	assert!(linear_metrics.max_error <= tol);
	assert!(linear_metrics.key_count < samples.len());
	assert!(linear_metrics.key_count >= fitted.metrics.key_count, "CubicBezier should be at least as sparse as Linear");
	for &(tick, expected) in &samples {
		let v_cubic = evaluate_sampler(&fitted.sampler, f64::from(tick));
		let v_linear = evaluate_sampler(&linear_sampler, f64::from(tick));
		assert!((v_cubic - expected).abs() <= tol);
		assert!((v_linear - expected).abs() <= tol);
	}
}

#[test]
fn out_of_scope_procedural_effects_emit_structured_diagnostics_and_strategies() {
	// 1. Dynamic topology (Repeat Array driven by Animation Time) + unsupported Gaussian Blur shader.
	let mut network = NodeNetwork::default();
	let time_id = NodeId(10);
	let repeat_id = NodeId(11);
	let blur_id = NodeId(12);
	network.nodes.insert(
		time_id,
		DocumentNode {
			inputs: Vec::new(),
			implementation: DocumentNodeImplementation::ProtoNode(ProtoNodeIdentifier::new("graphene_std::animation::animation_time")),
			visible: true,
			..Default::default()
		},
	);
	network.nodes.insert(
		repeat_id,
		DocumentNode {
			inputs: vec![NodeInput::value(graph_craft::document::value::TaggedValue::None, false), NodeInput::node(time_id, 0)],
			implementation: DocumentNodeImplementation::ProtoNode(ProtoNodeIdentifier::new("graphene_std::repeat::repeat_array")),
			visible: true,
			..Default::default()
		},
	);
	network.nodes.insert(
		blur_id,
		DocumentNode {
			inputs: vec![NodeInput::node(repeat_id, 0), NodeInput::value(graph_craft::document::value::TaggedValue::Number(8.0), false)],
			implementation: DocumentNodeImplementation::ProtoNode(ProtoNodeIdentifier::new("graphene_std::raster::gaussian_blur")),
			visible: true,
			..Default::default()
		},
	);
	let mut names = HashMap::new();
	names.insert(vec![repeat_id], "AnimatedWrap".into());
	names.insert(vec![blur_id], "GlowBlur".into());

	let net_report = analyze_network(&network, &names, 24);
	assert!(net_report.has_code(DiagnosticCode::DynamicTopology));
	assert!(net_report.has_code(DiagnosticCode::UnsupportedEffectNode));

	let dyn_diag = net_report.diagnostics.iter().find(|d| d.code == DiagnosticCode::DynamicTopology).unwrap();
	assert_eq!(dyn_diag.layer_name.as_deref(), Some("AnimatedWrap"));
	assert!(!dyn_diag.affected_parameters.is_empty());
	assert!(dyn_diag.suggested_strategies.iter().any(|s| matches!(s, BakeStrategy::BakeToExposureSequence { .. })));
	assert!(dyn_diag.suggested_strategies.iter().any(|s| matches!(s, BakeStrategy::DegradeToStaticSharedGeometry { .. })));

	let blur_diag = net_report.diagnostics.iter().find(|d| d.code == DiagnosticCode::UnsupportedEffectNode).unwrap();
	assert_eq!(blur_diag.layer_name.as_deref(), Some("GlowBlur"));
	assert!(blur_diag.suggested_strategies.iter().any(|s| matches!(s, BakeStrategy::BakeToTextureAtlas { .. })));

	// 2. Non-scalar live parameter driving flame silhouette vs topology.
	let shape_diag = diagnose_parameter_dependency(Some(20), "FlameSilhouette", "windDirection", false, 24);
	assert_eq!(shape_diag.code, DiagnosticCode::NonScalarParameterDependency);
	assert_eq!(shape_diag.affected_parameters, vec!["windDirection"]);
	assert!(shape_diag.suggested_strategies.iter().any(|s| matches!(s, BakeStrategy::BakeToMorphTargets { .. })));

	let topo_diag = diagnose_parameter_dependency(Some(21), "FlameSparks", "sparkCount", true, 24);
	assert_eq!(topo_diag.code, DiagnosticCode::DynamicTopology);
	assert_eq!(topo_diag.affected_parameters, vec!["sparkCount"]);
	assert!(topo_diag.suggested_strategies.iter().any(|s| matches!(s, BakeStrategy::BakeToExposureSequence { .. })));

	// 3. Animation metadata diagnostics (group opacity + boolean child override).
	let mut anim = Animation::default();
	anim.definitions.insert(
		DefinitionId(1),
		Definition {
			name: "Parent".into(),
			origin: [0.0, 0.0],
			layer_id: None,
			rig: Default::default(),
		},
	);
	anim.definitions.insert(
		DefinitionId(2),
		Definition {
			name: "Child".into(),
			origin: [0.0, 0.0],
			layer_id: None,
			rig: Default::default(),
		},
	);
	let mut params = BTreeMap::new();
	params.insert("ignited".into(), ParameterValue::Bool(true));
	anim.instances.insert(
		InstanceId(10),
		Instance {
			definition_id: DefinitionId(2),
			clip_id: None,
			transform: LocalTransform::default(),
			layer_id: Some(100),
			parent_definition_id: Some(DefinitionId(1)),
			opacity: Some(0.5),
			overrides: Overrides {
				parameters: params,
				offsets: Vec::new(),
			},
		},
	);
	let anim_report = analyze_animation(&anim);
	assert!(anim_report.has_code(DiagnosticCode::UnsupportedGroupOpacity));
	assert!(anim_report.has_code(DiagnosticCode::UnsupportedParameterBinding));
}

#[test]
fn procedural_sword_bakes_shared_geometry_periodic_curve_and_diagnostics_end_to_end() {
	std::thread::Builder::new()
		.stack_size(8 * 1024 * 1024)
		.spawn(|| {
			let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
			runtime.block_on(async { tokio::time::timeout(std::time::Duration::from_secs(90), run_e2e_procedural_sword()).await.unwrap() });
		})
		.unwrap()
		.join()
		.unwrap();
}

async fn run_e2e_procedural_sword() {
	let mut studio = Studio::new().await;

	// 1. Author a procedural sword with:
	//    - Gradient blade + Screen-blended highlight (triggers structured v1 style diagnostics)
	//    - RepeatArray hilt wrap (5 bands)
	//    - Boolean-subtracted guard (outer bar minus central notch)
	//    - Flame path attached to a rotating flame joint
	let snapshot = studio.editor.document_snapshot().unwrap();
	let batch = serde_json::from_value(json!({
		"documentId": snapshot.document_id,
		"revision": snapshot.revision,
		"operations": [
			{
				"op": "createShapes",
				"shapes": [
					{
						"clientId": "blade",
						"name": "Blade",
						"fill": {
							"gradientType": "linear",
							"start": [0, -80],
							"end": [0, 0],
							"stops": [
								{"position": 0.0, "color": "#eaf9ff"},
								{"position": 1.0, "color": "#2f5785"}
							]
						},
						"geometry": {
							"type": "path",
							"start": [0, -80],
							"closed": true,
							"segments": [
								{"type": "line", "to": [10, 0]},
								{"type": "line", "to": [-10, 0]}
							]
						}
					},
					{
						"clientId": "glow",
						"name": "BladeGlow",
						"fill": "#ffffff",
						"opacity": 0.65,
						"blendMode": "Screen",
						"geometry": {"type": "ellipse", "center": [0, -40], "radii": [5, 20]}
					},
					{
						"clientId": "wrap",
						"name": "HiltWrap",
						"fill": "#d4af37",
						"geometry": {"type": "rectangle", "center": [0, 12], "size": [16, 4]}
					},
					{
						"clientId": "guardOuter",
						"name": "GuardOuter",
						"fill": "#e0a93a",
						"geometry": {"type": "rectangle", "center": [0, 2], "size": [44, 10]}
					},
					{
						"clientId": "guardCut",
						"name": "GuardCut",
						"fill": "#ffffff",
						"geometry": {"type": "circle", "center": [20, 2], "radius": 6}
					},
					{
						"clientId": "flame",
						"name": "Flame",
						"fill": "#ff6622",
						"geometry": {
							"type": "path",
							"start": [10, 0],
							"closed": true,
							"segments": [
								{"type": "line", "to": [0, 2]},
								{"type": "line", "to": [0, -2]}
							]
						}
					}
				]
			},
			{
				"op": "addProceduralModifier",
				"layerId": "$wrap",
				"modifier": {"type": "repeatArray", "spacing": [0, 8], "angle": 0, "count": 5}
			},
			{
				"op": "booleanLayers",
				"clientId": "guard",
				"layerIds": ["$guardOuter", "$guardCut"],
				"operation": "subtract",
				"name": "BooleanGuard"
			},
			{
				"op": "groupLayers",
				"clientId": "swordGroup",
				"name": "ProceduralSword",
				"layerIds": ["$blade", "$glow", "$wrap", "$guard", "$flame"]
			}
		]
	}))
	.unwrap();
	let (_, result) = studio.editor.apply_document_batch(&batch).unwrap();
	// Settle geometry
	let _ = studio.save().await;

	let wrap_layer_str = result.refs["wrap"].clone();
	let guard_layer: u64 = result.refs["guard"].parse().unwrap();
	let wrap_layer: u64 = wrap_layer_str.parse().unwrap();
	let blade_layer: u64 = result.refs["blade"].parse().unwrap();
	let glow_layer: u64 = result.refs["glow"].parse().unwrap();
	let flame_layer: u64 = result.refs["flame"].parse().unwrap();
	let group_layer = result.refs["swordGroup"].clone();

	// 2. Authoring-side procedural bake analysis detects RepeatArray + Boolean and style diagnostics.
	let analysis = studio.editor.analyze_procedural_baking().unwrap();
	assert!(analysis.bakeable_layers.iter().any(|l| l.layer_id == wrap_layer_str && l.preserves_editability));
	assert!(analysis.bakeable_layers.iter().any(|l| l.layer_name == "BooleanGuard" && l.preserves_editability));
	assert!(analysis.diagnostics.iter().any(|d| d.code == BakeDiagnosticCode::GradientApproximation));
	assert!(analysis.diagnostics.iter().any(|d| d.code == BakeDiagnosticCode::UnsupportedBlendMode));

	// 3. Create one shared symbol definition and place TWO sword instances.
	let def = studio.symbol(json!({"op": "createDefinition", "layerId": group_layer, "origin": [0, 0]})).await;
	let sword_def: u64 = def.refs["definitionId"].parse().unwrap();
	let left_inst: u64 = studio
		.symbol(json!({"op": "placeInstance", "definitionId": sword_def.to_string(), "transform": {"translation": [0, 0]}}))
		.await
		.refs["instanceId"]
		.parse()
		.unwrap();
	let right_inst: u64 = studio
		.symbol(json!({"op": "placeInstance", "definitionId": sword_def.to_string(), "transform": {"translation": [120, 0]}}))
		.await
		.refs["instanceId"]
		.parse()
		.unwrap();

	// 4. Configure rig with `wind` live parameter, `flame` joint, and procedural slots.
	studio
		.timeline(json!([
			{
				"op": "setRig",
				"definitionId": sword_def,
				"rig": {
					"parameters": {"wind": {"type": "scalar", "default": 1.0, "range": [0.0, 2.0]}},
					"joints": [
						{"id": "hilt", "rest": {"translation": [0, 0]}},
						{"id": "flame", "parent": "hilt", "rest": {"translation": [0, -80]}}
					],
					"slots": [
						{"id": "bladeArt", "joint": "hilt", "defaultAttachment": "blade", "attachments": {"blade": blade_layer}},
						{"id": "glowArt", "joint": "hilt", "defaultAttachment": "glow", "attachments": {"glow": glow_layer}},
						{"id": "wrapArt", "joint": "hilt", "defaultAttachment": "wraps", "attachments": {"wraps": wrap_layer}},
						{"id": "guardArt", "joint": "hilt", "defaultAttachment": "guard", "attachments": {"guard": guard_layer}},
						{"id": "flameArt", "joint": "flame", "defaultAttachment": "flame", "attachments": {"flame": flame_layer}}
					]
				}
			},
			{
				"op": "putClip",
				"clipId": 201,
				"clip": {"definitionId": sword_def, "name": "idle", "duration": 24000}
			},
			{"op": "bindInstance", "instanceId": left_inst, "clipId": 201},
			{"op": "bindInstance", "instanceId": right_inst, "clipId": 201},
			{"op": "setOverrides", "instanceId": right_inst, "parameters": {"wind": 2.0}}
		]))
		.await;

	// 5. Bake periodic flame sway (unit amplitude) into clip 201 while preserving live `wind` parameter.
	let duration = 24_000_u32;
	let flame_fn = |tick: f64| -> f64 {
		let phase = 2.0 * std::f64::consts::PI * (tick / f64::from(duration));
		0.25 * phase.sin() + 0.05 * (2.0 * phase).sin()
	};
	let dense_samples: Vec<(u32, f64)> = (0..=240).map(|i| (i * 100, flame_fn(f64::from(i * 100)))).collect();
	let tol = angle_tolerance_for_pixels(0.2, 10.0, SCALE);
	let snap = studio.editor.document_snapshot().unwrap();
	let (_, bake_outcome) = studio
		.editor
		.bake_periodic_motion(&BakePeriodicMotion {
			document_id: snap.document_id,
			revision: snap.revision,
			clip_id: ClipId(201),
			target: Target::Joint {
				joint: "flame".into(),
				property: Property::Rotation,
			},
			samples: dense_samples.clone(),
			max_error: tol,
			mode: PeriodicFitMode::CubicBezier,
			time_channel: Some("flame".into()),
			live_scale_parameter: Some("wind".into()),
		})
		.unwrap();
	assert!(bake_outcome.key_count <= 15, "sparse curve expected, got {}", bake_outcome.key_count);
	assert!(bake_outcome.max_error <= tol);
	assert_eq!(bake_outcome.preserved_parameters, vec!["wind".to_string()]);

	// 6. Save, export G2DA v1 + diagnostics, reopen, re-export and verify deterministic shared geometry!
	let saved = studio.save().await;
	let (player1, report1, bytes1) = export_with_diagnostics(&saved);
	studio.reopen(saved).await;
	let saved_again = studio.save().await;
	let (player2, report2, bytes2) = export_with_diagnostics(&saved_again);

	assert_eq!(bytes1, bytes2, "save/reopen must produce byte-identical G2DA v1 output");
	assert_eq!(report1.shared_geometry, report2.shared_geometry, "shared geometry IDs and point counts must be deterministic");
	assert!(report1.diagnostics.has_code(DiagnosticCode::GradientApproximation));
	assert!(report1.diagnostics.has_code(DiagnosticCode::UnsupportedBlendMode));

	// Both sword instances share ONE definition in G2DA v1 (no redundant geometry copy).
	let asset = player1.asset();
	let sword_asset_def = asset.definitions.iter().find(|d| d.id == sword_def.to_string()).unwrap();
	let wrap_slot = sword_asset_def.slots.iter().find(|s| s.id == "wrapArt").unwrap();
	assert_eq!(wrap_slot.attachments[0].paths.len(), 5, "RepeatArray(count=5) must bake into 5 wrap paths");
	let guard_slot = sword_asset_def.slots.iter().find(|s| s.id == "guardArt").unwrap();
	assert!(!guard_slot.attachments[0].paths.is_empty(), "BooleanGuard must bake into non-empty vector paths");
	assert!(guard_slot.attachments[0].paths[0].contours.iter().all(|c| c.closed));

	// 7. Verify live `wind` parameter scaling & < 0.5 px screen-space tip error across the full period!
	let mut inst = player2.instance();
	let mut max_tip_px = 0.0_f64;
	let left_id = left_inst.to_string();
	let right_id = right_inst.to_string();
	for wind in [0.0, 1.0, 2.0] {
		inst.set_parameter(&format!("{left_id}.wind"), Value::Scalar(wind)).unwrap();
		for tick in (0..=24_000).step_by(1_000) {
			let frame = inst.sample("scene", f64::from(tick)).unwrap();
			let left_pose = frame.pose(&[left_id.as_str()]).unwrap();
			let right_pose = frame.pose(&[right_id.as_str()]).unwrap();
			// Left uses dynamic wind; right keeps its override wind=2.0.
			let left_rot = left_pose.transform("flame").unwrap().local.rotation;
			let right_rot = right_pose.transform("flame").unwrap().local.rotation;
			let expected_left = wind * flame_fn(f64::from(tick));
			let expected_right = 2.0 * flame_fn(f64::from(tick));
			// Tip at local (10, 0) rotated around flame origin (0, -80), projected at 9.6 px/unit.
			let tip = |rot: f64| DVec2::new(10.0 * rot.cos(), 10.0 * rot.sin()) * SCALE;
			let err_left = tip(left_rot).distance(tip(expected_left));
			let err_right = tip(right_rot).distance(tip(expected_right));
			max_tip_px = max_tip_px.max(err_left).max(err_right);
		}
	}
	assert!(max_tip_px < 0.5, "fitted periodic curve exceeded 0.5 px threshold: {max_tip_px:.4} px");
	println!(
		"procedural_sword e2e: unique_geometries={}, total_consumers={}, wrap_paths={}, guard_contours={}, curve_keys={}/{} (max_err={:.6} rad, max_tip={:.6} px), diagnostics={}",
		report1.shared_geometry.unique_geometries,
		report1.shared_geometry.total_consumers,
		wrap_slot.attachments[0].paths.len(),
		guard_slot.attachments[0].paths.iter().map(|p| p.contours.len()).sum::<usize>(),
		bake_outcome.key_count,
		bake_outcome.source_sample_count,
		bake_outcome.max_error,
		max_tip_px,
		report1.diagnostics.diagnostics.len()
	);

	// Independent flame time channel still works without disturbing the rest pose.
	inst.set_parameter(&format!("{left_id}.wind"), Value::Scalar(1.0)).unwrap();
	inst.set_time("flame", Some(6000.0)).unwrap();
	let frozen_frame = inst.sample("scene", 0.0).unwrap();
	let rot_at_6000 = frozen_frame.pose(&[left_id.as_str()]).unwrap().transform("flame").unwrap().local.rotation;
	assert!((rot_at_6000 - flame_fn(6000.0)).abs() < 0.01);

	// 8. Verify original procedural node graph remains live and editable after reopen!
	let snap_after = studio.editor.document_snapshot().unwrap();
	let read_req = serde_json::from_value(json!({
		"documentId": snap_after.document_id,
		"revision": snap_after.revision,
		"layerIds": [wrap_layer_str]
	}))
	.unwrap();
	let params = studio.editor.read_layer_parameters(&read_req).unwrap();
	let repeat_node = params[0]
		.nodes
		.iter()
		.find(|n| n.reference.to_ascii_lowercase().contains("repeat"))
		.expect("Repeat Array node must remain present after baking");
	let count_param = repeat_node.parameters.iter().find(|p| p.name.eq_ignore_ascii_case("count")).unwrap();
	assert_eq!(count_param.value, Some(graphite_editor::selection::ParameterValue::Integer(5)));
}
