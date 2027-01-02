use super::*;
use crate::components::editor::Editor;
use crate::{SequenceExportFormat, i18n, theme};
use egui::Role;
use egui_kittest::{Harness, kittest::Queryable};
use graphite_editor::messages::animation::AnimationMessage;
use graphite_editor::messages::animation::contract::{RigGizmoDelta, RigGizmoMessage};
use graphite_editor::messages::animation::panel::ClipId;
use graphite_editor::messages::frontend::utility_types::DocumentInfo;
use graphite_editor::messages::portfolio::document::overlays::utility_types::OverlaysType;
use graphite_editor::messages::prelude::{DocumentId, DocumentMessage};

const DOC: DocumentId = DocumentId(52);

fn harness(workspace: DesktopWorkspace, locale: Locale) -> Harness<'static, Editor> {
	let mut project: serde_json::Value = serde_json::from_str(include_str!("../../../../../../editor/src/messages/portfolio/document/storage_tests/fixtures/swing.graphite")).unwrap();
	let rig = &mut project["animation"]["definitions"]["1"]["rig"];
	rig["parameters"]["x"] = serde_json::json!({"type":"scalar","default":11,"range":[-20,20]});
	rig["parameters"]["y"] = serde_json::json!({"type":"scalar","default":7,"range":[-20,20]});
	rig["skins"] = serde_json::json!({"winter":{"armArt":"redrawn"}});
	rig["joints"] = serde_json::json!([
		{"id":"wrist","parent":"elbow","rest":{"translation":[8,0]}},
		{"id":"arm"},
		{"id":"elbow","parent":"arm","rest":{"translation":[8,0]}},
		{"id":"tip","parent":"wrist","rest":{"translation":[5,0]}}
	]);
	rig["twoBoneIk"] = serde_json::json!([{"root":"arm","mid":"elbow","tip":"wrist","clockwise":true,"target":{"x":"x","y":"y"}}]);
	rig["slots"][0]["deformations"] = serde_json::json!({"sleeve":{
		"pointCount":3,"skin":{
			"inverseBind":[[1,0,0,1,-16,0],[1,0,0,1,0,0],[1,0,0,1,-8,0],[1,0,0,1,-21,0]],
			"bend":{"joints":[1,2],"from":[0,0],"to":[8,0]},
			"mesh":{"vertices":[[0,0],[8,1],[4,3]],"triangles":[[[0,1,2]]],"scaleRange":[0.5,2]}
		}
	}});
	let animation = serde_json::from_value(project["animation"].take()).unwrap();
	let panel = AnimationPanelState::new(DOC, "rev-1".into(), &animation, false, Some(ClipId(101)), None);
	let mut editor = Editor::default();
	let store = &mut editor.stores.portfolio;
	store.documents.push(DocumentInfo {
		id: DOC,
		name: "swing".into(),
		path: None,
		is_saved: true,
		session: None,
		session_token: None,
	});
	store.animation_views.insert(
		DOC,
		Box::new(AnimationView {
			document_id: DOC,
			timebase: panel.timebase,
			tick: 12_000,
			options: graphite_editor::messages::animation::view::AnimationViewOptions {
				clip_id: Some(ClipId(101)),
				..Default::default()
			},
			total_tracks: 0,
			tracks: vec![],
		}),
	);
	store.animation_panels.insert(DOC, Box::new(panel));
	store.panel_layout.switch_desktop_workspace(workspace).unwrap();
	Harness::builder()
		.with_size(vec2(360., 1270.))
		.with_context_setup(move |ctx| {
			ctx.set_fonts(theme::font_definitions());
			theme::register(ctx);
			i18n::set_context_locale(ctx, locale);
		})
		.build_ui_state(
			|ui, editor: &mut Editor| {
				show(
					ui,
					&mut Cx {
						stores: &mut editor.stores,
						commands: &mut editor.commands,
					},
				);
			},
			editor,
		)
}

#[test]
fn rig_uses_selected_placement_and_revision_for_pose_commits() {
	for &locale in Locale::ALL {
		let mut h = harness(DesktopWorkspace::Rigging, locale);
		let tr = |key| translate(locale, key);
		h.run();
		h.check_accessibility();
		h.get_by_label("character 2").click();
		h.run();
		h.get_by_label(tr("rig.hide")).click();
		h.run();
		assert!(
			h.state().commands.contains(
				&DocumentMessage::SetOverlaysVisibility {
					visible: false,
					overlays_type: Some(OverlaysType::AnimationRig)
				}
				.into()
			)
		);
		h.get_by_role_and_label(Role::Button, "elbow").click();
		h.run();
		h.get_by_role_and_label(Role::SpinButton, tr("rig.rotation")).set_value_accesskit(30.);
		h.run();
		h.get_by_label(tr("rig.key")).click();
		h.run();
		let commit = h
			.state()
			.commands
			.iter()
			.find_map(|m| match m {
				Message::Animation(AnimationMessage::RigGizmo {
					message: RigGizmoMessage::Commit(commit),
				}) => Some(commit),
				_ => None,
			})
			.unwrap();
		assert_eq!(commit.instance_path, [InstanceId(11)]);
		assert_eq!(commit.transaction.revision, "rev-1");
		assert_eq!((commit.clip_id, commit.tick, commit.record_keyframe), (ClipId(101), 12000, true));
		assert!(matches!(&commit.delta,RigGizmoDelta::JointRotation {joint_id,rotation_radians} if joint_id=="elbow" && (*rotation_radians-30_f64.to_radians()).abs()<1e-8));
		h.get_by_label(tr("rig.ccw")).click();
		h.run();
		h.get_by_label(tr("rig.pole_preview"));
		h.get_by_label(tr("rig.cw")).click();
		h.run();
		h.get_by_role_and_label(Role::SpinButton, "x").set_value_accesskit(14.);
		h.run();
		h.get_by_role_and_label(Role::SpinButton, tr("rig.weight")).set_value_accesskit(0.5);
		h.run();
		h.get_by_label(tr("rig.apply")).click();
		h.run();
		assert!(h.state().commands.iter().any(|message| {
			let Message::Animation(AnimationMessage::RigGizmo {
				message: RigGizmoMessage::Commit(commit),
			}) = message
			else {
				return false;
			};
			matches!(&commit.delta, RigGizmoDelta::TwoBoneIkTarget {tip_joint_id, target_local:[14., 7.], weight:Some(0.5)} if tip_joint_id == "wrist")
		}));
		for key in ["rig.mesh", "rig.weights"] {
			h.get_by_label(tr(key)).click();
			h.run();
		}
		h.get_by_label(&format!("3 {} · 1 {}", tr("rig.vertices"), tr("rig.triangles")));
		h.get_by_label(&format!("elbow · {} 100.0%", tr("rig.peak")));
	}
}

#[test]
fn export_preview_and_exact_step_use_the_desktop_requests() {
	for &locale in Locale::ALL {
		let mut h = harness(DesktopWorkspace::Export, locale);
		let tr = |key| translate(locale, key);
		h.run();
		h.check_accessibility();
		h.get_by_label(tr("action.export_g2da")).click();
		h.run();
		assert_eq!(h.state_mut().stores.portfolio.export_g2da.take(), Some(DOC));
		h.get_by_role_and_label(Role::Slider, "wind").set_value_accesskit(2.);
		h.run();
		h.get_by_label("0.500");
		h.get_by_label("winter").click();
		h.run();
		h.get_by_label("armArt → redrawn");
		h.get_by_label(tr("export.reset")).click();
		h.run();
		h.get_by_label("armArt → smear");
		h.get_by_label("0.250");
		assert!(h.state().commands.is_empty());

		h.get_by_label(tr("timeline.seq_format_png")).click();
		h.run();
		h.get_by_role_and_label(Role::SpinButton, tr("export.step")).set_value_accesskit(5.);
		h.run();
		h.get_by_role_and_label(Role::SpinButton, tr("export.start")).set_value_accesskit(3.);
		h.run();
		h.get_by_label(&format!("{}  000003 · 000008 · 000013 · 000018 · 000023", tr("export.files")));
		h.get_by_label(&format!("5 {} · 24/5 fps · Δ 5000 tick", tr("export.frames")));
		h.get_by_label(tr("timeline.seq_choose_folder")).click();
		h.run();
		let png = h.state_mut().stores.portfolio.export_sequence.take().unwrap();
		assert!(png.transparent_background);
		assert_eq!(png.format, SequenceExportFormat::Png);
		assert_eq!((png.start_frame, png.end_frame, png.step, png.fps, png.fps_denominator), (3, 23, 5, 24, 1));
		assert_eq!(png.clip_name, "10/101");
		for key in ["timeline.seq_format_svg", "export.scene", "timeline.seq_choose_folder"] {
			h.get_by_label(tr(key)).click();
			h.run();
		}
		let svg = h.state_mut().stores.portfolio.export_sequence.take().unwrap();
		assert_eq!(svg.format, SequenceExportFormat::Svg);
		assert_eq!(svg.clip_name, "scene");
		h.get_by_role_and_label(Role::ComboBox, tr("export.clip")).click();
		h.run();
		h.get_by_label("sword · sword").click();
		h.run();
		assert!(matches!(h.state().commands.as_slice(),[Message::Animation(AnimationMessage::SetView {document_id:DOC,options})] if options.clip_id==Some(ClipId(103))));
	}
}

#[test]
fn hidden_exposures_override_skins_and_only_active_meshes_are_drawn() {
	let h = harness(DesktopWorkspace::Export, Locale::EnUs);
	let mut clip = h.state().stores.portfolio.animation_panels[&DOC].active_clip.clone().unwrap();
	let params = Parameters::new();
	let mesh = &clip.rig.meshes[0];
	assert!(preview::Pose::sample(&clip, &params, 11_999, None).visible(mesh));
	assert!(!preview::Pose::sample(&clip, &params, 12_000, None).visible(mesh));
	assert!(!preview::Pose::sample(&clip, &params, 11_999, Some("winter")).visible(mesh));
	clip.slots[0].exposures[0].attachment = None;
	assert_eq!(preview::Pose::sample(&clip, &params, 12_000, Some("winter")).slots[0].1, None);
}

#[test]
fn changing_tick_discards_uncommitted_ik_and_playback_disables_keys() {
	let mut h = harness(DesktopWorkspace::Rigging, Locale::EnUs);
	h.run();
	h.get_by_role_and_label(Role::SpinButton, "x").set_value_accesskit(14.);
	h.run();
	h.state_mut().stores.portfolio.animation_views.get_mut(&DOC).unwrap().tick = 11_000;
	h.step();
	h.run();
	h.get_by_label("Apply IK target and blend").click();
	h.run();
	assert!(h.state().commands.iter().any(|message| {
		let Message::Animation(AnimationMessage::RigGizmo {
			message: RigGizmoMessage::Commit(commit),
		}) = message
		else {
			return false;
		};
		commit.tick == 11_000 && matches!(commit.delta, RigGizmoDelta::TwoBoneIkTarget { target_local: [11., 7.], .. })
	}));
	h.state_mut().stores.portfolio.animation_panels.get_mut(&DOC).unwrap().playing = true;
	h.state_mut().commands.clear();
	h.step();
	h.run();
	h.get_by_label("Key rotation").click();
	h.run();
	assert!(!h.state().commands.iter().any(|m| matches!(m, Message::Animation(AnimationMessage::RigGizmo { .. }))));
}

#[test]
fn a_single_unplaced_definition_exports_by_clip_id_and_multiple_require_a_scene() {
	let mut h = harness(DesktopWorkspace::Export, Locale::EnUs);
	h.state_mut().stores.portfolio.animation_panels.get_mut(&DOC).unwrap().instances.clear();
	h.step();
	h.run();
	h.get_by_label(translate(Locale::EnUs, "export.no_placement"));
	h.get_by_label(translate(Locale::EnUs, "action.export_g2da")).click();
	h.run();
	assert_eq!(h.state().stores.portfolio.export_g2da, None);
	let panel = h.state_mut().stores.portfolio.animation_panels.get_mut(&DOC).unwrap();
	panel.definitions.truncate(1);
	panel.clips.truncate(1);
	h.step();
	h.run();
	h.get_by_label("PNG Sequence").click();
	h.run();
	h.get_by_label("Choose Folder & Export…").click();
	h.run();
	assert_eq!(h.state().stores.portfolio.export_sequence.as_ref().unwrap().clip_name, "101");
}

#[test]
fn export_follows_the_placement_selected_for_rigging() {
	let mut h = harness(DesktopWorkspace::Rigging, Locale::EnUs);
	h.run();
	h.get_by_label("character 2").click();
	h.run();
	h.state_mut().stores.portfolio.panel_layout.switch_desktop_workspace(DesktopWorkspace::Export).unwrap();
	h.step();
	h.run();
	h.get_by_label("PNG Sequence").click();
	h.run();
	h.get_by_label("Choose Folder & Export…").click();
	h.run();
	assert_eq!(h.state().stores.portfolio.export_sequence.as_ref().unwrap().clip_name, "11/101");
}

#[test]
fn scene_preview_tracks_nested_sockets_and_reuses_the_revision_across_workspaces() {
	use serde_json::json;
	let mut h = harness(DesktopWorkspace::Rigging, Locale::EnUs);
	h.run();
	let crate::UiEvent::PreviewScene { document_id, revision, reply } = h.state_mut().stores.portfolio.scene_preview.request.take().unwrap() else {
		panic!()
	};
	assert_eq!(document_id, DOC);
	assert_eq!(revision, "rev-1");
	let mut asset: serde_json::Value = serde_json::from_str(include_str!("../../../../../../animation-runtime/samples/swing.json")).unwrap();
	asset["root"] = json!("scene");
	asset["definitions"][0]["id"] = json!("1");
	asset["definitions"][0]["rig"] = json!({"skins":{"winter":{"armArt":"sleeve"}}});
	asset["definitions"].as_array_mut().unwrap().push(json!({
		"id":"scene",
		"instances":[{"id":"10","definition":"1"},{"id":"11","definition":"1","local":{"translation":[100,0]}}],
		"clips":[
			{"name":"scene","duration":24000,"children":[{"instance":"10","clip":"swing"},{"instance":"11","clip":"swing"}]},
			{"name":"10/101","duration":24000,"children":[{"instance":"10","clip":"swing"}]}
		]
	}));
	reply.send(Ok(animation_player::Player::compile(serde_json::from_value(asset).unwrap()).unwrap())).unwrap();
	h.step();
	h.run();
	h.get_by_label("#10/sword · tip   18.00, 3.00");
	h.get_by_label("#11/sword · tip   118.00, 3.00");
	h.get_by_label("winter").click();
	h.run();
	h.get_by_label("Visible slots · back to front").click();
	h.run();
	h.get_by_label("#10 · armArt → sleeve");
	h.get_by_label("#11 · armArt → smear");
	h.state_mut().stores.portfolio.panel_layout.switch_desktop_workspace(DesktopWorkspace::Export).unwrap();
	h.step();
	h.run();
	h.get_by_label("#11/sword · tip   118.00, 3.00");
	h.get_by_label("PNG Sequence").click();
	h.run();
	h.get_by_label("#10/sword · tip   18.00, 3.00");
	assert!(h.query_by_label("#11/sword · tip   118.00, 3.00").is_none());
	h.state_mut().stores.portfolio.animation_views.get_mut(&DOC).unwrap().tick = 1000;
	h.step();
	h.run();
	assert!(h.query_by_label("#10/sword · tip   18.00, 3.00").is_none());
	assert!(h.state().stores.portfolio.scene_preview.request.is_none());
	// A library clip without a visible placement must not hide the rest of the scene.
	let panel = h.state_mut().stores.portfolio.animation_panels.get_mut(&DOC).unwrap();
	let active = panel.active_clip.as_mut().unwrap();
	active.clip_id = ClipId(103);
	active.definition_id = graphite_editor::messages::animation::panel::DefinitionId(3);
	h.step();
	h.run();
	if h.query_by_label("#10 · armArt → sleeve").is_none() {
		h.get_by_label("Visible slots · back to front").click();
		h.run();
	}
	h.get_by_label("#10 · armArt → sleeve");
	h.get_by_label("#11 · armArt → sleeve");
	h.state_mut().stores.portfolio.animation_panels.get_mut(&DOC).unwrap().document_revision = "rev-2".into();
	h.step();
	h.run();
	assert!(matches!(&h.state().stores.portfolio.scene_preview.request, Some(crate::UiEvent::PreviewScene {revision, ..}) if revision == "rev-2"));
}

#[test]
fn export_panel_keeps_the_full_ntsc_fraction_on_the_request() {
	let mut h = harness(DesktopWorkspace::Export, Locale::EnUs);
	h.state_mut().stores.portfolio.animation_panels.get_mut(&DOC).unwrap().timebase = graphite_editor::messages::animation::panel::Timebase::new(24_000, 24_000, 1001).unwrap();
	h.step();
	h.get_by_label("SVG Sequence").click();
	h.run();
	h.get_by_role_and_label(Role::SpinButton, "Step").set_value_accesskit(5.);
	h.run();
	h.get_by_label("5 frames · 4800/1001 fps · Δ 5005 tick");
	h.get_by_label("Choose Folder & Export…").click();
	h.run();
	let request = h.state_mut().stores.portfolio.export_sequence.take().unwrap();
	assert_eq!((request.fps, request.fps_denominator, request.step), (24000, 1001, 5));
}

#[test]
fn batch_export_selects_distinct_placements_with_shared_or_individual_ranges() {
	use graphite_animation_export::sequence::SequencePlan;
	for &locale in Locale::ALL {
		let mut h = harness(DesktopWorkspace::Export, locale);
		let tr = |key| translate(locale, key);
		h.run();
		for key in ["timeline.seq_format_svg", "export.batch"] {
			h.get_by_label(tr(key)).click();
			h.run();
		}
		h.get_by_label(tr("export.select"));
		h.get_by_label(&format!("grip #102 · {}", tr("export.local")));
		for name in ["swing #10", "swing #11"] {
			h.get_by_label(name).click();
			h.run();
		}
		h.get_by_role_and_label(Role::SpinButton, tr("export.step")).set_value_accesskit(5.);
		h.run();
		h.get_by_role_and_label(Role::SpinButton, tr("export.start")).set_value_accesskit(3.);
		h.run();
		h.get_by_label(tr("timeline.seq_choose_folder")).click();
		h.run();
		let SequencePlan::Batch(shared) = h.state_mut().stores.portfolio.export_sequence.take().unwrap().plan() else {
			panic!()
		};
		assert_eq!(shared.len(), 2);
		assert_eq!((&*shared[0].clip, &*shared[1].clip), ("10/101", "11/101"));
		assert!(shared.iter().all(|o| (o.start_frame, o.end_frame, o.step) == (3, 23, 5)));
		h.get_by_label(tr("export.individual")).click();
		h.run();
		h.get_by_role_and_label(Role::SpinButton, &format!("swing #11 · {}", tr("export.end"))).set_value_accesskit(10.);
		h.run();
		h.get_by_label(tr("timeline.seq_choose_folder")).click();
		h.run();
		let SequencePlan::Batch(individual) = h.state_mut().stores.portfolio.export_sequence.take().unwrap().plan() else {
			panic!()
		};
		assert_eq!((individual[0].end_frame, individual[1].end_frame), (23, 10));
		assert!(h.state().commands.is_empty());
	}
}

#[test]
fn rest_tools_offer_blank_and_unclipped_owners_and_create_ik_from_the_selected_effector() {
	use graphite_editor::messages::animation::contract::authoring::{AuthoringEdit, DefinitionId, RigEdit};
	use graphite_editor::messages::animation::view::SymbolEditPath;

	for &locale in Locale::ALL {
		let tr = |key| translate(locale, key);
		let mut h = harness(DesktopWorkspace::Rigging, locale);
		let blank = AnimationPanelState::new(DOC, "empty".into(), &Default::default(), false, None, None);
		h.state_mut().stores.portfolio.animation_panels.insert(DOC, Box::new(blank));
		h.run();
		h.get_by_label(tr("rig.build")).click();
		h.run();
		h.get_by_label(tr("rig.build_help"));
		let animation = serde_json::from_value(serde_json::json!({
			"version":1,"ticksPerSecond":24000,"fps":{"p":24,"q":1},"definitions":{"9":{"name":"角色","origin":[0,0],"rig":{"joints":[
				{"id":"上臂"},{"id":"前臂","parent":"上臂","rest":{"translation":[40,0]}},{"id":"手腕","parent":"前臂","rest":{"translation":[30,0]}}
			]}}},"clips":{},"instances":{}
		}))
		.unwrap();
		let edit = SymbolEditPath {
			definition_id: DefinitionId(9),
			instance_path: vec![],
		};
		let panel = AnimationPanelState::new(DOC, "unclipped".into(), &animation, false, None, Some(edit));
		h.state_mut().stores.portfolio.animation_panels.insert(DOC, Box::new(panel));
		h.run();
		h.get_by_label(tr("rig.rest")).click();
		h.run();
		h.get_by_label(tr("rig.add_ik")).click();
		h.run();
		assert!(h.state().commands.iter().any(|m| {
			let Message::Animation(AnimationMessage::CommitRig { commit }) = m else { return false };
			commit.transaction.revision == "unclipped" && matches!(&commit.edit, AuthoringEdit::Rig { definition_id: DefinitionId(9), operation: RigEdit::CreateIk { chain, target_local: [70.,0.] }} if chain.root == "上臂" && chain.mid == "前臂" && chain.tip == "手腕")
		}));
	}
}

#[test]
fn skin_inspector_binds_the_selection_and_auto_skins_without_sockets_in_both_locales() {
	use graph_craft::document::NodeId;
	use graphite_editor::messages::animation::contract::authoring::{AuthoringEdit, SkinEdit};
	for &locale in Locale::ALL {
		let tr = |key| translate(locale, key);
		let mut h = harness(DesktopWorkspace::Rigging, locale);
		let state = h.state_mut();
		let panel = state.stores.portfolio.animation_panels.get_mut(&DOC).unwrap();
		let rig = std::sync::Arc::make_mut(&mut panel.active_clip.as_mut().unwrap().rig);
		rig.slots[0].attachments.insert("sleeve".into(), Some(52));
		rig.slots[0].default_attachment = Some("sleeve".into());
		rig.meshes.clear();
		state.stores.node_graph.selected.insert(NodeId(52));
		h.run();
		h.get_by_label(tr("skin.mode")).click();
		h.run();
		h.get_by_label(tr("rig.shared"));
		h.get_by_label(tr("skin.default")).click();
		h.run();
		h.get_by_label(tr("skin.bind")).click();
		h.run();
		h.get_by_label(tr("skin.auto")).click();
		h.run();
		let ops = h
			.state()
			.commands
			.iter()
			.filter_map(|msg| {
				let Message::Animation(AnimationMessage::CommitRig { commit }) = msg else { return None };
				let AuthoringEdit::Skin { binding, operation, .. } = &commit.edit else { panic!() };
				assert_eq!((&*binding.slot, &*binding.attachment), ("armArt", "sleeve"));
				assert_eq!(commit.transaction.revision, "rev-1");
				Some(operation)
			})
			.collect::<Vec<_>>();
		let [SkinEdit::BindLayer { layer_id: 52, make_default: false }, SkinEdit::AutoSkin { joints }] = ops.as_slice() else {
			panic!("{ops:?}")
		};
		assert_eq!(joints.len(), 3);
		assert!(!joints.iter().any(|name| name == "tip"));
	}
}
