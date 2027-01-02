use crate::components::editor::Editor;
use crate::i18n::{Locale, context_locale, translate};
use crate::{i18n, theme};
use egui::vec2;
use egui_kittest::{Harness, kittest::Queryable};
use graphite_desktop_ui_types::{AiActivityEntry, AiCandidate, AiCandidateStatus, AiConnectionState, AiGuardOutcome, AiScopeSummary, AiWorkbenchAction, AiWorkbenchSnapshot};
use graphite_editor::messages::animation::panel::{AnimationPanelState, ClipId};
use graphite_editor::messages::animation::view::{AnimationView, AnimationViewOptions};
use graphite_editor::messages::app_window::app_window_message_handler::AppWindowPlatform;
use graphite_editor::messages::frontend::utility_types::DocumentInfo;
use graphite_editor::messages::layout::utility_types::layout_widget::{Layout, LayoutGroup};
use graphite_editor::messages::layout::utility_types::widgets::button_widgets::TextButton;
use graphite_editor::messages::portfolio::history::utility_types::{HistoryPanelState, HistoryRow};
use graphite_editor::messages::portfolio::utility_types::PanelType;
use graphite_editor::messages::portfolio::workspace::DesktopWorkspace;
use graphite_editor::messages::prelude::{DocumentId, DocumentMessage, Message};
use graphite_wasm_wrapper::EditorCommand;

const DOC: DocumentId = DocumentId(1);

fn sample_png() -> Vec<u8> {
	let img = image::RgbaImage::from_pixel(16, 8, image::Rgba([96, 226, 190, 255]));
	let mut bytes = Vec::new();
	let mut cursor = std::io::Cursor::new(&mut bytes);
	image::DynamicImage::ImageRgba8(img).write_to(&mut cursor, image::ImageFormat::Png).unwrap();
	bytes
}

fn sample_snapshot() -> AiWorkbenchSnapshot {
	AiWorkbenchSnapshot {
		connection: AiConnectionState::Connected,
		socket_path: Some("/tmp/graphite-desktop.sock".into()),
		active_document_id: Some("1".into()),
		active_revision: Some("rev_abc1234567".into()),
		editor_busy: false,
		last_guard: AiGuardOutcome::Applied,
		last_guard_message: Some("propose_inbetween succeeded".into()),
		candidates: vec![AiCandidate {
			id: "preview-swing".into(),
			document_id: "1".into(),
			revision: "rev_abc1234567".into(),
			request_id: Some("preview-swing".into()),
			clip_id: 101,
			slot: "armArt".into(),
			start_tick: 11_000,
			tick: 12_000,
			end_tick: 13_000,
			weight: 0.5,
			start_attachment: Some("sleeve".into()),
			original_attachment: Some("smear".into()),
			candidate_attachment: Some("sleeve".into()),
			end_attachment: Some("smear".into()),
			accept_payload_json: r#"{"documentId":"1","revision":"rev_abc1234567","operations":[]}"#.into(),
			preview_png: Some(sample_png()),
			status: AiCandidateStatus::Pending,
			accepted_revision: None,
			last_error: None,
			..Default::default()
		}],
		activities: vec![
			AiActivityEntry {
				sequence: 1,
				method: "edit_layers".into(),
				request_id: Some("busy-1".into()),
				document_id: Some("1".into()),
				revision_before: Some("rev_abc1234567".into()),
				revision_after: Some("rev_abc1234567".into()),
				outcome: AiGuardOutcome::Busy,
				detail: "Busy: Active drag transaction".into(),
				scope: AiScopeSummary {
					layers: vec!["hilt_core".into()],
					..Default::default()
				},
				history_delta: 0,
			},
			AiActivityEntry {
				sequence: 2,
				method: "edit_timeline".into(),
				request_id: Some("glow-rhythm".into()),
				document_id: Some("1".into()),
				revision_before: Some("rev_000".into()),
				revision_after: Some("rev_abc1234567".into()),
				outcome: AiGuardOutcome::Applied,
				detail: "edit_timeline succeeded".into(),
				scope: AiScopeSummary {
					definitions: vec![1],
					instances: vec![10],
					clip_id: Some(101),
					slot: Some("armArt".into()),
					start_tick: Some(11_000),
					tick: Some(12_000),
					end_tick: Some(13_000),
					..Default::default()
				},
				history_delta: 1,
			},
		],
		..Default::default()
	}
}

fn harness(snapshot: AiWorkbenchSnapshot, check_accessibility: bool) -> Harness<'static, Editor> {
	let mut editor = Editor::default();
	editor.stores.app_window.platform = AppWindowPlatform::Windows;
	let menus = ["File", "Edit", "View", "Window"].map(|name| TextButton::new(name).widget_instance());
	editor.stores.menu_bar_layout = Layout(vec![LayoutGroup::row(menus.to_vec())]);
	editor.stores.portfolio.documents.push(DocumentInfo {
		id: DOC,
		name: "swing".into(),
		path: None,
		is_saved: true,
		session: None,
		session_token: None,
	});
	let project: serde_json::Value = serde_json::from_str(include_str!("../../../../../../editor/src/messages/portfolio/document/storage_tests/fixtures/swing.graphite")).unwrap();
	let animation = serde_json::from_value(project["animation"].clone()).unwrap();
	let panel = AnimationPanelState::new(DOC, String::new(), &animation, false, Some(ClipId(101)), None);
	let view = AnimationView {
		document_id: DOC,
		timebase: panel.timebase,
		tick: 12_000,
		options: AnimationViewOptions::default(),
		total_tracks: 0,
		tracks: Vec::new(),
	};
	editor.stores.portfolio.animation_panels.insert(DOC, Box::new(panel));
	editor.stores.portfolio.animation_views.insert(DOC, Box::new(view));
	editor.stores.history.state = HistoryPanelState {
		rows: vec![HistoryRow {
			id: "hist-step-42".into(),
			label: "AI Timeline Edit".into(),
			named: false,
			tags: Vec::new(),
			author: "AI".into(),
			anonymous: false,
			mine: true,
			color: "#7bc3ff".into(),
			time: None,
			deltas: 1,
			branches: Vec::new(),
			undone: false,
			abandoned: false,
			head: true,
			expanded: false,
			details: Vec::new(),
		}],
		..Default::default()
	};
	editor.stores.ai_workbench.update_snapshot(snapshot);

	Harness::builder()
		.with_size(vec2(1200., 820.))
		.with_accessibility_check(check_accessibility)
		.with_context_setup(|ctx| {
			ctx.set_fonts(theme::font_definitions());
			theme::register(ctx);
			i18n::set_context_locale(ctx, Locale::EnUs);
		})
		.build_ui_state(|ui, editor: &mut Editor| editor.ui(ui), editor)
}

#[test]
fn ai_workbench_toggles_across_workspaces_and_handles_candidate_and_history_actions() {
	let mut h = harness(sample_snapshot(), false);
	h.run();
	h.check_accessibility();
	assert!(!h.state().stores.ai_workbench.open);

	// Expand on demand from the status bar button.
	h.get_by_label(translate(Locale::EnUs, "ai.toggle_tooltip")).click();
	h.run();
	h.check_accessibility();
	assert!(h.state().stores.ai_workbench.open);
	h.get_by_label(translate(Locale::EnUs, "ai.panel_title"));
	h.get_by_label(translate(Locale::EnUs, "ai.status.connected"));
	h.get_by_label(translate(Locale::EnUs, "ai.candidates.accept"));
	h.get_by_label(translate(Locale::EnUs, "ai.candidates.reject"));

	for preset in [DesktopWorkspace::Animation, DesktopWorkspace::Rigging, DesktopWorkspace::Export, DesktopWorkspace::Drawing] {
		h.state_mut().stores.portfolio.panel_layout.switch_desktop_workspace(preset).unwrap();
		h.step();
		h.run();
		assert!(h.state().stores.ai_workbench.open);
		h.get_by_label(translate(Locale::EnUs, "ai.candidates.accept"));
	}

	// Clicking Accept queues AcceptCandidate with the candidate ID.
	h.get_by_label(translate(Locale::EnUs, "ai.candidates.accept")).click();
	h.run();
	assert_eq!(
		h.state().stores.ai_workbench.pending_actions,
		vec![AiWorkbenchAction::AcceptCandidate {
			candidate_id: "preview-swing".into(),
		}]
	);
	h.state_mut().stores.ai_workbench.pending_actions.clear();

	// Clicking Reject queues RejectCandidate.
	h.get_by_label(translate(Locale::EnUs, "ai.candidates.reject")).click();
	h.run();
	assert_eq!(
		h.state().stores.ai_workbench.pending_actions,
		vec![AiWorkbenchAction::RejectCandidate {
			candidate_id: "preview-swing".into(),
		}]
	);
	h.state_mut().stores.ai_workbench.pending_actions.clear();

	// History actions emit Undo, Redo, FocusPanel(History), and PreviewHistoryInteraction.
	h.state_mut().commands.clear();
	h.get_by_label(translate(Locale::EnUs, "ai.history.undo")).click();
	h.run();
	assert_eq!(h.state().commands, vec![Message::from(DocumentMessage::Undo)]);

	h.state_mut().commands.clear();
	h.get_by_label(translate(Locale::EnUs, "ai.history.redo")).click();
	h.run();
	assert_eq!(h.state().commands, vec![Message::from(DocumentMessage::Redo)]);

	h.state_mut().commands.clear();
	h.get_by_label(translate(Locale::EnUs, "ai.history.locate")).click();
	h.run();
	assert_eq!(
		h.state().commands,
		vec![
			Message::from(EditorCommand::FocusPanel { panel_type: PanelType::History }),
			Message::from(EditorCommand::PreviewHistoryInteraction { id: Some("hist-step-42".into()) }),
		]
	);

	// Collapsing closes the drawer cleanly.
	h.get_by_label(translate(Locale::EnUs, "ai.collapse")).click();
	h.run();
	assert!(!h.state().stores.ai_workbench.open);
}

#[test]
fn ai_workbench_blocks_accept_when_busy_or_stale_and_supports_zh_cn() {
	let mut snap = sample_snapshot();
	snap.editor_busy = true;
	snap.last_guard = AiGuardOutcome::Busy;
	let mut h = harness(snap, true);
	h.state_mut().stores.ai_workbench.open = true;
	h.run();

	// While editor is busy, clicking Accept must NOT queue an accept action.
	h.state_mut().stores.ai_workbench.pending_actions.clear();
	h.get_by_label(translate(Locale::EnUs, "ai.candidates.accept")).click();
	h.run();
	assert!(h.state().stores.ai_workbench.pending_actions.is_empty());

	// Switch to zh-CN via the status bar locale switcher and verify localized labels.
	h.get_by_label(translate(Locale::EnUs, "locale.switch_tooltip")).click();
	h.run();
	assert_eq!(context_locale(&h.ctx), Locale::ZhCn);
	h.get_by_label(translate(Locale::ZhCn, "ai.panel_title"));
	h.get_by_label(translate(Locale::ZhCn, "ai.status.busy"));
	h.get_by_label(translate(Locale::ZhCn, "ai.candidates.accept"));
	h.get_by_label(translate(Locale::ZhCn, "ai.candidates.reject"));
	h.get_by_label(translate(Locale::ZhCn, "ai.history.locate"));

	// Mark active revision different -> candidate becomes stale and Accept stays disabled.
	let mut stale_snap = sample_snapshot();
	stale_snap.active_revision = Some("rev_newer_999".into());
	stale_snap.last_guard = AiGuardOutcome::StaleDocument;
	h.state_mut().stores.ai_workbench.update_snapshot(stale_snap);
	h.run();
	assert!(h.get_all_by_label(translate(Locale::ZhCn, "ai.candidates.stale")).count() >= 2);
	h.state_mut().stores.ai_workbench.pending_actions.clear();
	h.get_by_label(translate(Locale::ZhCn, "ai.candidates.accept")).click();
	h.run();
	assert!(h.state().stores.ai_workbench.pending_actions.is_empty());
}

#[test]
fn ai_workbench_ipc_controls_svg_import_candidates_and_quick_authoring_actions() {
	use graphite_editor::messages::animation::contract::authoring::{AuthoringEdit, SymbolEdit, TimelineEdit};
	use graphite_editor::messages::prelude::AnimationMessage;

	let mut snap = AiWorkbenchSnapshot {
		connection: AiConnectionState::Offline,
		active_document_id: Some("1".into()),
		active_revision: Some("rev_svg_001".into()),
		last_svg_root_layer_id: Some("501".into()),
		last_svg_root_name: Some("骑士短剑".into()),
		last_svg_created_count: 3,
		last_svg_path_count: 2,
		last_svg_open_path_count: 0,
		last_svg_skinning_friendly: true,
		candidates: vec![
			AiCandidate {
				id: "svg-draft-1".into(),
				title: Some("短剑·方案A".into()),
				svg_source: Some("<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 80 80'><path d='M10 10 L70 10 L40 70 Z' fill='#8cb8e0'/></svg>".into()),
				svg_path_count: 1,
				svg_group_count: 1,
				svg_open_path_count: 0,
				svg_skinning_friendly: true,
				status: AiCandidateStatus::Pending,
				..Default::default()
			},
			AiCandidate {
				id: "svg-draft-2".into(),
				title: Some("短剑·草图B".into()),
				svg_source: Some("<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 80 80'><path d='M10 10 L70 70' stroke='#ffaa00'/></svg>".into()),
				svg_path_count: 1,
				svg_group_count: 0,
				svg_open_path_count: 1,
				svg_skinning_friendly: false,
				status: AiCandidateStatus::Pending,
				..Default::default()
			},
		],
		..Default::default()
	};

	let mut h = harness(snap.clone(), false);
	h.set_size(vec2(1280., 1100.));
	h.state_mut().stores.ai_workbench.open = true;
	h.state_mut().stores.ai_workbench.svg_name = "导入盾牌".into();
	h.state_mut().stores.ai_workbench.svg_input = "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 64 64'><rect width='40' height='40' fill='#44aa88'/></svg>".into();
	// Ensure panel has non-empty document_revision so authoring_header() is available.
	h.state_mut().stores.portfolio.animation_panels.get_mut(&DOC).unwrap().document_revision = "rev_svg_001".into();
	h.run();

	// 1. Offline state exposes Start AI Collaboration and Copy MCP Config.
	h.get_by_label(translate(Locale::EnUs, "ai.ipc.start")).click();
	h.run();
	assert_eq!(h.state().stores.ai_workbench.pending_actions, vec![AiWorkbenchAction::StartMcpIpc]);
	h.state_mut().stores.ai_workbench.pending_actions.clear();

	h.get_by_label(translate(Locale::EnUs, "ai.ipc.copy_config")).click();
	h.run();
	assert_eq!(h.state().stores.ai_workbench.pending_actions, vec![AiWorkbenchAction::CopyMcpConfig]);
	h.state_mut().stores.ai_workbench.pending_actions.clear();

	// 2. Listening state exposes Stop AI Collaboration and copied feedback.
	snap.connection = AiConnectionState::Listening;
	snap.status_notice = Some("copied".into());
	h.state_mut().stores.ai_workbench.update_snapshot(snap);
	h.run();
	h.get_by_label(translate(Locale::EnUs, "ai.ipc.copied"));
	h.get_by_label(translate(Locale::EnUs, "ai.ipc.stop")).click();
	h.run();
	assert_eq!(h.state().stores.ai_workbench.pending_actions, vec![AiWorkbenchAction::StopMcpIpc]);
	h.state_mut().stores.ai_workbench.pending_actions.clear();

	// 3. Import pasted SVG queues AiWorkbenchAction::ImportSvg with trimmed markup and name.
	h.get_by_label(translate(Locale::EnUs, "ai.svg.import")).click();
	h.run();
	assert_eq!(
		h.state().stores.ai_workbench.pending_actions,
		vec![AiWorkbenchAction::ImportSvg {
			svg: "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 64 64'><rect width='40' height='40' fill='#44aa88'/></svg>".into(),
			name: Some("导入盾牌".into()),
		}]
	);
	h.state_mut().stores.ai_workbench.pending_actions.clear();

	// 4. SVG draft cards render diagnostics and clicking Adopt queues AcceptCandidate.
	assert_eq!(h.get_all_by_label(translate(Locale::EnUs, "ai.svg.adopt")).count(), 2);
	h.get_all_by_label(translate(Locale::EnUs, "ai.svg.adopt")).next().unwrap().click();
	h.run();
	assert_eq!(
		h.state().stores.ai_workbench.pending_actions,
		vec![AiWorkbenchAction::AcceptCandidate {
			candidate_id: "svg-draft-1".into(),
		}]
	);
	h.state_mut().stores.ai_workbench.pending_actions.clear();

	// 5. One-click Convert to Shared Symbol & Set as Current Exposure emit AuthoringCommit transactions.
	h.state_mut().commands.clear();
	h.get_by_label(translate(Locale::EnUs, "ai.svg.convert_symbol")).click();
	h.run();
	assert!(h.state().commands.iter().any(|msg| matches!(
		msg,
		Message::Animation(AnimationMessage::CommitAuthoring { commit })
			if matches!(&commit.edit, AuthoringEdit::Symbol { operation: SymbolEdit::ConvertToSymbol { layer_ids, name, .. } } if layer_ids == &[501] && name == "骑士短剑")
	)));

	h.state_mut().commands.clear();
	h.get_by_label(translate(Locale::EnUs, "ai.svg.set_exposure")).click();
	h.run();
	assert!(h.state().commands.iter().any(|msg| matches!(
		msg,
		Message::Animation(AnimationMessage::CommitAuthoring { commit })
			if matches!(&commit.edit, AuthoringEdit::Timeline { operation: TimelineEdit::SetExposure { clip_id, .. } } if *clip_id == ClipId(101))
	)));

	// 6. Switch to zh-CN and verify localized rendering under narrow width & high DPI.
	h.get_by_label(translate(Locale::EnUs, "locale.switch_tooltip")).click();
	h.run();
	assert_eq!(context_locale(&h.ctx), Locale::ZhCn);
	h.set_size(vec2(640., 760.));
	h.ctx.set_pixels_per_point(1.5);
	h.run();
	h.get_by_label(translate(Locale::ZhCn, "ai.ipc.stop"));
	h.get_by_label(translate(Locale::ZhCn, "ai.ipc.copy_config"));
	h.get_by_label(translate(Locale::ZhCn, "ai.svg.import"));
	h.get_by_label(translate(Locale::ZhCn, "ai.svg.convert_symbol"));
	h.get_by_label(translate(Locale::ZhCn, "ai.svg.set_exposure"));
	assert_eq!(h.get_all_by_label(translate(Locale::ZhCn, "ai.svg.adopt")).count(), 2);
}
