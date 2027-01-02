use super::*;
use crate::components::editor::Cx;
use egui::{Align2, CursorIcon, FontId, Key, Pos2, Rect, Stroke, Vec2, pos2, vec2};
use graph_craft::document::value::DVec2;
use graphite_editor::messages::animation::panel::{InstanceId, SkinRequest};
use graphite_editor::messages::portfolio::workspace::DesktopWorkspace;

#[derive(Clone)]
struct Gesture {
	lock: EditTransactionHeader,
	start: Pos2,
	to_parent: DAffine2,
	joint: Joint,
	mode: Mode,
	moving: bool,
}

pub(super) fn point(pos: Pos2) -> DVec2 {
	DVec2::new(f64::from(pos.x), f64::from(pos.y))
}

pub(super) fn screen(matrix: DAffine2) -> Pos2 {
	pos2(matrix.translation.x as f32, matrix.translation.y as f32)
}

impl Gesture {
	fn begin(tool: &mut Tool, panel: &AnimationPanelState, rig: &RigPanelDetail, to_screen: DAffine2, pos: Pos2) -> Option<Self> {
		let world = rest_matrices(&rig.joints);
		let hit = rig
			.joints
			.iter()
			.filter(|j| !rig.sockets.contains(&j.id))
			.filter_map(|j| {
				let d = screen(to_screen * world[&j.id]).distance(pos);
				(d <= 9.).then_some((d, j))
			})
			.min_by(|a, b| a.0.total_cmp(&b.0));
		let (joint, moving) = if let Mode::Place(socket) = &tool.mode {
			// A concurrent edit may already have claimed the draft name.
			if world.contains_key(&socket.id) {
				return None;
			}
			(socket.clone(), false)
		} else if let Some((_, hit)) = hit {
			tool.selected = Some(hit.id.clone());
			(hit.clone(), true)
		} else if tool.mode == Mode::Build {
			let parent = tool.selected.clone().filter(|id| world.contains_key(id));
			(
				Joint {
					id: unique_name(rig, if parent.is_some() { "Bone" } else { "Root" }),
					parent,
					rest: LocalTransform::default(),
				},
				false,
			)
		} else {
			return None;
		};
		let parent = joint.parent.as_ref().map_or(Some(DAffine2::IDENTITY), |name| world.get(name).copied())?;
		let to_parent = (to_screen * parent).inverse();
		if !to_parent.is_finite() {
			return None;
		}
		Some(Self {
			lock: panel.authoring_header()?,
			start: pos,
			to_parent,
			joint,
			mode: tool.mode.clone(),
			moving,
		})
	}

	fn preview(&self, pos: Pos2) -> Joint {
		let mut joint = self.joint.clone();
		if self.moving {
			if pos.distance(self.start) > 2. {
				let delta = self.to_parent.transform_vector2(point(pos) - point(self.start));
				joint.rest.translation = (DVec2::from(joint.rest.translation) + delta).to_array();
			}
		} else {
			joint.rest.translation = self.to_parent.transform_point2(point(pos)).to_array();
		}
		joint
	}

	fn finish(self, tool: &mut Tool, pos: Pos2, owner: DefinitionId, commands: &mut Vec<Message>) {
		let joint = self.preview(pos);
		let operation = if self.moving {
			if joint == self.joint {
				return;
			}
			RigEdit::SetRestPose { joint: joint.id, rest: joint.rest }
		} else if let Mode::Place(_) = self.mode {
			tool.mode = Mode::Rest;
			RigEdit::CreateSocket {
				name: joint.id,
				binding: SocketBinding::Transform {
					joint: joint.parent.unwrap(),
					local: joint.rest,
				},
			}
		} else {
			tool.selected = Some(joint.id.clone());
			RigEdit::CreateJoint { joint }
		};
		submit(commands, self.lock, owner, operation);
	}
}

fn paint(ui: &Ui, viewport: Rect, to_screen: DAffine2, rig: &RigPanelDetail, tool: &Tool, preview: Option<Joint>) {
	let painter = ui.painter().with_clip_rect(viewport.intersect(ui.clip_rect()));
	let mut joints = rig.joints.clone();
	if let Some(draft) = preview {
		if let Some(old) = joints.iter_mut().find(|j| j.id == draft.id) {
			*old = draft;
		} else {
			joints.push(draft);
		}
	}
	let world = rest_matrices(&joints);
	paint_joints(ui, &painter, to_screen, &joints, &world, rig, tool.selected.as_deref());
}

pub(super) fn paint_joints(ui: &Ui, painter: &egui::Painter, to_screen: DAffine2, joints: &[Joint], world: &BTreeMap<String, DAffine2>, rig: &RigPanelDetail, selected: Option<&str>) {
	let position = |id: &str| screen(to_screen * world[id]);
	let ink = egui::Color32::from_rgb(14, 21, 36);
	let mouse = ui.input(|input| input.pointer.hover_pos());
	let hot = |j: &Joint| selected == Some(j.id.as_str()) || mouse.is_some_and(|p| p.distance(position(&j.id)) <= 10.);
	for joint in joints {
		let Some(parent) = &joint.parent else { continue };
		let a = position(parent);
		let b = position(&joint.id);
		let color = if hot(joint) { egui::Color32::WHITE } else { tokens::KEYFRAME };
		let offset = (b - a).normalized().rot90() * 5.;
		let base = a.lerp(b, 0.2);
		painter.add(egui::Shape::convex_polygon(vec![a, base + offset, b, base - offset], color, Stroke::new(2., ink)));
		painter.line_segment([a, b], Stroke::new(2., color));
	}
	for joint in joints {
		if rig.ik.iter().any(|ik| joint.id == format!("IK · {}", ik.tip)) {
			continue;
		}
		let p = position(&joint.id);
		let selected = hot(joint);
		let socket = rig.sockets.contains(&joint.id);
		let color = if selected { egui::Color32::WHITE } else { tokens::KEYFRAME };
		if socket {
			painter.rect_filled(Rect::from_center_size(p, Vec2::splat(9.)), 1., color);
		} else {
			let r = if selected { 8. } else { 6. };
			painter.circle_filled(p, r + 3., ink);
			painter.circle(p, r, if selected { tokens::ACCENT_PRIMARY } else { ink }, Stroke::new(2.5, color));
		}
		if selected || socket {
			let text = painter.layout_no_wrap(joint.id.clone(), FontId::proportional(14.), color);
			let rect = Align2::LEFT_BOTTOM.anchor_size(p + vec2(11., -10.), text.size());
			painter.rect_filled(rect.expand(3.), 3., ink);
			painter.galley(rect.min, text, color);
		}
	}
}

pub(super) fn placement(ui: &Ui, panel: &AnimationPanelState) -> Vec<InstanceId> {
	if let Some(edit) = &panel.editing
		&& !edit.instance_path.is_empty()
	{
		return edit.instance_path.clone();
	}
	let Some((owner, _)) = panel.authoring_rig() else { return vec![] };
	let Some(clip) = &panel.active_clip else {
		return panel
			.instances
			.iter()
			.find(|i| i.definition_id == owner && i.parent_definition_id.is_none())
			.map(|i| vec![i.instance_id])
			.unwrap_or_default();
	};
	let key = Id::unique(("animation-placement", panel.document_id, clip.clip_id));
	let saved = ui.data(|data| data.get_temp::<InstanceId>(key));
	let roots = panel.instances.iter().filter(|i| i.parent_definition_id.is_none() && i.clip_id == Some(clip.clip_id));
	roots
		.clone()
		.find(|i| Some(i.instance_id) == saved)
		.or_else(|| roots.into_iter().next())
		.or_else(|| panel.instances.iter().find(|i| i.definition_id == owner && i.parent_definition_id.is_none()))
		.map(|i| vec![i.instance_id])
		.unwrap_or_default()
}

pub(crate) fn canvas(ui: &Ui, cx: &mut Cx, viewport: Rect, inset: Vec2) {
	let portfolio = &cx.stores.portfolio;
	let workspace = portfolio.panel_layout.desktop_workspace();
	let workspace_name = format!("{workspace:?}");
	if workspace == DesktopWorkspace::Drawing || cx.stores.document.graph_view_overlay_open || cx.stores.document.editable_textbox.is_some() {
		pose::update_snapshot(|snap| {
			snap.workspace = workspace_name;
			snap.viewport_rect = Some(pose::rect_array(viewport));
			snap.trial_pose_active = false;
			snap.trial_record_button_rect = None;
			snap.trial_revert_button_rect = None;
			snap.play_prompt_open = false;
			snap.handles.clear();
		});
		return;
	}
	// Non-Drawing workspaces always capture canvas primary/stylus presses inside egui
	// so empty clicks, loading frames, boneless rigs, or playback can never leak into
	// native drawing tools. Middle-click and Space+drag pan bypass kept_presses in InputManager.
	editor::frame(ui.ctx(), |frame| frame.kept_presses.push(viewport));
	if workspace != DesktopWorkspace::Animation {
		pose::update_snapshot(|snap| {
			snap.workspace = workspace_name;
			snap.viewport_rect = Some(pose::rect_array(viewport));
			snap.trial_pose_active = false;
			snap.trial_record_button_rect = None;
			snap.trial_revert_button_rect = None;
			snap.play_prompt_open = false;
			snap.handles.clear();
		});
	}

	let Some(doc) = portfolio.documents.get(portfolio.active_document_index).map(|d| d.id) else {
		return;
	};
	let Some(panel) = portfolio.animation_panels.get(&doc) else { return };
	let animated = workspace == DesktopWorkspace::Animation;
	let export_stage = workspace == DesktopWorkspace::Export;
	if panel.playing && !animated && !export_stage {
		return;
	}
	let rig_target = target(panel);
	let Some((id, owner, rig)) = rig_target else {
		if animated || export_stage {
			pose::stage_without_rig(ui, cx, viewport, inset, doc);
		}
		return;
	};
	let mut tool = editor::peek_state::<Tool>(ui, id).unwrap_or_default();
	if animated || export_stage {
		tool.mode = Mode::Pose;
	}
	let skin = match tool.mode {
		Mode::Pose if animated || export_stage => None,
		Mode::Pose if rig.meshes.iter().any(|m| m.vertices > 0) => Some(SkinRequest::Pose),
		Mode::Pose => None,
		Mode::Skin => weights::request(ui, id, rig),
		_ => None,
	};
	let path = if animated || export_stage { vec![] } else { placement(ui, panel) };
	let center = (viewport.size() - inset) * 0.5;
	let center = [f64::from(center.x), f64::from(center.y)];
	let rulers = &cx.stores.document.rulers;
	let direction = rulers.rulers[0].measured_direction;
	let camera = [
		rulers.origin.0,
		rulers.origin.1,
		rulers.spacing,
		rulers.interval,
		direction.0,
		direction.1,
		rulers.rulers[0].sign,
		rulers.rulers[1].sign,
	];
	let tick = portfolio.animation_views.get(&doc).map(|view| view.tick);
	let binding = match &skin {
		Some(SkinRequest::Weights(b)) => Some((&b.slot, &b.attachment)),
		_ => None,
	};
	let key = id
		.with((
			animated || export_stage,
			binding,
			tool.mode == Mode::Pose,
			center.map(f64::to_bits),
			camera.map(f64::to_bits),
			&path,
			tick.filter(|_| !animated && !export_stage),
			&panel.document_revision,
		))
		.value();
	let cached = id.with(("camera", key));
	let received = panel.rig_canvas.filter(|(received, _)| *received == key).map(|(_, matrix)| matrix);
	let Some(matrix) = received.or_else(|| editor::peek_state::<[f64; 6]>(ui, cached).filter(|_| animated || export_stage)) else {
		let request_id = id.with("request");
		if editor::take_state::<u64>(ui, request_id) != Some(key) {
			cx.commands.push(
				AnimationMessage::RequestRigCanvas {
					document_id: doc,
					key,
					center,
					path,
					skin,
				}
				.into(),
			);
		}
		editor::keep_state(ui, request_id, key);
		return;
	};
	let to_screen = DAffine2::from_translation(point(viewport.min)) * DAffine2::from_cols_array(&matrix);
	if export_stage {
		editor::keep_state(ui, cached, matrix);
		pose::export_canvas(ui, cx, viewport, to_screen, doc, tick.unwrap_or(0));
		return;
	}
	if animated {
		editor::keep_state(ui, cached, matrix);
		pose::canvas(ui, cx, viewport, to_screen, doc, tick.unwrap_or(0));
		return;
	}
	if tool.mode == Mode::Pose {
		if let Some(canvas) = panel.skin_canvas.as_deref() {
			weights::geometry(ui, viewport, to_screen, canvas, true);
		}
		paint(ui, viewport, to_screen, rig, &tool, None);
		return;
	}
	let gesture_id = id.with(("drag", key));
	let mut gesture = editor::take_state::<Gesture>(ui, gesture_id).filter(|g| g.mode == tool.mode);
	let (pos, pressed, released, cancel, space_down) = ui.input(|i| {
		(
			i.pointer.interact_pos(),
			i.pointer.primary_pressed(),
			i.pointer.primary_released(),
			i.key_pressed(Key::Escape) || i.pointer.secondary_pressed() || !i.focused,
			i.key_down(Key::Space),
		)
	});
	let blocked = blocked(ui, cx) || space_down;
	if matches!(tool.mode, Mode::Build | Mode::Rest | Mode::Place(_)) {
		let key = match tool.mode {
			Mode::Build => "guide.build_hint",
			Mode::Place(_) => "rig.socket_help",
			_ => "rig.rest_help",
		};
		hint(ui, viewport, key, "guide.build_short");
	}
	let inside = |pos: Pos2| viewport.contains(pos) && editor::last_frame(ui.ctx(), |last| !last.in_floating_menu(pos));
	if tool.mode == Mode::Skin {
		paint(ui, viewport, to_screen, rig, &tool, None);
		let pointer = weights::Pointer {
			pos: pos.filter(|&p| inside(p)),
			pressed,
			released,
			cancel: cancel || blocked,
		};
		weights::paint(ui, viewport, id, panel, to_screen, pointer, cx.commands);
		return;
	}
	if blocked || cancel {
		gesture = None;
		if cancel && !blocked && matches!(tool.mode, Mode::Place(_) | Mode::Build) {
			tool.mode = Mode::Rest;
		}
	} else if let Some(pos) = pos {
		if inside(pos) {
			ui.ctx().set_cursor_icon(CursorIcon::Crosshair);
			if pressed {
				gesture = Gesture::begin(&mut tool, panel, rig, to_screen, pos);
			}
		}
		if released
			&& let Some(drag) = gesture.take()
			&& inside(pos)
		{
			drag.finish(&mut tool, pos, owner, cx.commands);
		}
	}
	let preview = gesture.as_ref().zip(pos).map(|(drag, pos)| drag.preview(pos));
	paint(ui, viewport, to_screen, rig, &tool, preview);
	if let Some(drag) = gesture.filter(|_| ui.input(|i| i.pointer.primary_down())) {
		editor::keep_state(ui, gesture_id, drag);
	}
	editor::keep_state(ui, id, tool);
}

pub(super) fn blocked(ui: &Ui, cx: &Cx) -> bool {
	cx.stores.dialog.visible
		|| cx.stores.context_menu.open
		|| ui.ctx().text_edit_focused()
		|| egui::Popup::is_any_open(ui.ctx())
		|| editor::last_frame(ui.ctx(), |frame| frame.text_field_focused || frame.menu_takes_keys || frame.viewport_covered)
		|| ui.data(|data| data.get_temp::<bool>(Id::unique("workbench-preedit"))).unwrap_or_default()
}

pub(super) fn hint(ui: &Ui, viewport: Rect, long: &str, short: &str) {
	let painter = ui.painter().with_clip_rect(viewport.intersect(ui.clip_rect()));
	for key in [long, short] {
		let text = painter.layout_no_wrap(tr_key(ui.ctx(), key).into(), FontId::proportional(13.), egui::Color32::WHITE);
		if text.size().x + 24. > viewport.width() {
			continue;
		}
		let rect = Align2::CENTER_TOP.anchor_size(viewport.center_top() + vec2(0., 10.), text.size());
		painter.rect_filled(rect.expand2(vec2(8., 4.)), 5., egui::Color32::from_black_alpha(185));
		painter.galley(rect.min, text, egui::Color32::WHITE);
		break;
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use graphite_editor::messages::prelude::DocumentId;

	/// Feed the viewport's actual click results to the cross-workspace export test.
	#[test]
	fn click_arm_and_sword_socket() {
		let mut tool = Tool { mode: Mode::Build, selected: None };
		let panel = AnimationPanelState::new(DocumentId(1), "canvas".into(), &Default::default(), false, None, None);
		let mut rig = RigPanelDetail::default();
		let screen = DAffine2::from_scale(DVec2::splat(16.));
		let mut edits = Vec::new();
		let click = |tool: &mut Tool, rig: &RigPanelDetail, x| {
			let pos = pos2(x, 0.);
			let mut commands = Vec::new();
			Gesture::begin(tool, &panel, rig, screen, pos).unwrap().finish(tool, pos, DefinitionId(1), &mut commands);
			let [Message::Animation(AnimationMessage::CommitRig { commit })] = commands.as_slice() else {
				panic!("expected one commit")
			};
			let AuthoringEdit::Rig { operation, .. } = &commit.edit else { panic!("expected a rig operation") };
			operation.clone()
		};
		for (x, name) in [(0., "根骨"), (32., "上臂"), (112., "前臂"), (176., "手腕")] {
			let operation = click(&mut tool, &rig, x);
			let RigEdit::CreateJoint { mut joint } = operation.clone() else { panic!("expected a new joint") };
			assert_eq!(joint.parent.as_ref(), rig.joints.last().map(|j| &j.id));
			edits.push(operation);
			edits.push(RigEdit::RenameJoint { joint: joint.id, name: name.into() });
			joint.id = name.into();
			tool.selected = Some(joint.id.clone());
			rig.joints.push(joint);
		}
		tool.mode = Mode::Place(Joint {
			id: "剑尖".into(),
			parent: tool.selected.clone(),
			rest: Default::default(),
		});
		let socket = click(&mut tool, &rig, 432.);
		let RigEdit::CreateSocket {
			binding: SocketBinding::Transform { joint, local },
			..
		} = &socket
		else {
			panic!("expected a socket")
		};
		assert_eq!(joint, "手腕");
		assert_eq!(local.translation, [16., 0.]);
		edits.push(socket);
		if let Some(file) = std::env::var_os("GRAPHITE_RIG_GESTURES") {
			std::fs::write(file, serde_json::to_vec(&edits).unwrap()).unwrap();
		}
	}

	#[test]
	fn click_chain_and_rotated_parent_drag_capture_the_original_revision() {
		let mut tool = Tool { mode: Mode::Build, selected: None };
		let mut source = AnimationPanelState::new(DocumentId(11), "start".into(), &Default::default(), false, None, None);
		let mut rig = RigPanelDetail::default();
		let screen = DAffine2::from_scale_angle_translation(DVec2::new(-2., 2.), 0.32, DVec2::new(300., 400.));
		let points = [pos2(230., 54.), pos2(230., 110.), pos2(330., 110.), pos2(420., 110.)];
		for pos in points {
			let mut commands = vec![];
			let gesture = Gesture::begin(&mut tool, &source, &rig, screen, pos).unwrap();
			gesture.finish(&mut tool, pos, DefinitionId(1), &mut commands);
			let [Message::Animation(AnimationMessage::CommitRig { commit })] = commands.as_slice() else {
				panic!()
			};
			let AuthoringEdit::Rig {
				operation: RigEdit::CreateJoint { joint },
				..
			} = &commit.edit
			else {
				panic!()
			};
			assert_eq!(joint.parent.as_ref(), rig.joints.last().map(|j| &j.id));
			rig.joints.push(joint.clone());
			assert!((screen * rest_matrices(&rig.joints)[&joint.id]).translation.distance(point(pos)) < 1e-5);
		}
		let mut socket = Joint {
			id: "Root".into(),
			parent: tool.selected.clone(),
			rest: LocalTransform { rotation: 0.4, ..Default::default() },
		};
		tool.mode = Mode::Place(socket.clone());
		assert!(Gesture::begin(&mut tool, &source, &rig, screen, points[0]).is_none());
		socket.id = "剑尖".into();
		tool.mode = Mode::Place(socket);
		let mut commands = vec![];
		let pos = pos2(480., 132.);
		let gesture = Gesture::begin(&mut tool, &source, &rig, screen, pos).unwrap();
		gesture.finish(&mut tool, pos, DefinitionId(1), &mut commands);
		let Some(Message::Animation(AnimationMessage::CommitRig { commit })) = commands.pop() else {
			panic!()
		};
		let AuthoringEdit::Rig {
			operation: RigEdit::CreateSocket {
				binding: SocketBinding::Transform { joint, local },
				..
			},
			..
		} = &commit.edit
		else {
			panic!()
		};
		assert_eq!(local.rotation, 0.4);
		assert!((screen * rest_matrices(&rig.joints)[joint]).transform_point2(local.translation.into()).distance(point(pos)) < 1e-5);
		assert!(tool.mode == Mode::Rest);
		let gesture = Gesture::begin(&mut tool, &source, &rig, screen, points[2]).unwrap();
		let end = points[2] + vec2(28., 45.);
		for pos in [points[2], end] {
			gesture.preview(pos);
		}
		assert!(commands.is_empty());
		source.document_revision = "remote".into();
		gesture.finish(&mut tool, end, DefinitionId(1), &mut commands);
		let [Message::Animation(AnimationMessage::CommitRig { commit })] = commands.as_slice() else {
			panic!()
		};
		assert_ne!(commit.transaction, source.authoring_header().unwrap());
		assert_eq!(commit.transaction.revision, "start");
		let AuthoringEdit::Rig {
			operation: RigEdit::SetRestPose { joint, rest },
			..
		} = &commit.edit
		else {
			panic!()
		};
		rig.joints[2].rest = *rest;
		assert!((screen * rest_matrices(&rig.joints)[joint]).translation.distance(point(end)) < 1e-5);
	}

	#[test]
	fn viewport_captures_presses_cancels_without_history_and_commits_once_on_release() {
		use crate::stores::Stores;
		use egui::{Event, PointerButton, RawInput};
		use graphite_editor::messages::frontend::utility_types::DocumentInfo;

		let ctx = egui::Context::default();
		let mut stores = Stores::default();
		let doc = DocumentId(17);
		let panel = AnimationPanelState::new(doc, "rev".into(), &Default::default(), false, None, None);
		let (id, _, _) = target(&panel).unwrap();
		stores.portfolio.documents.push(DocumentInfo {
			id: doc,
			name: "Blank".into(),
			path: None,
			is_saved: true,
			session: None,
			session_token: None,
		});
		stores.portfolio.panel_layout.switch_desktop_workspace(DesktopWorkspace::Rigging).unwrap();
		stores.portfolio.animation_panels.insert(doc, Box::new(panel));
		let viewport = Rect::from_min_size(pos2(10., 20.), vec2(600., 400.));
		let pass = |stores: &mut Stores, events| {
			let mut commands = vec![];
			let mut output = ctx.run_ui(RawInput { events, ..Default::default() }, |ui| {
				let mut cx = Cx { stores, commands: &mut commands };
				editor::keep_state(ui, id, Tool { mode: Mode::Build, selected: None });
				canvas(ui, &mut cx, viewport, Vec2::ZERO);
			});
			output.textures_delta.clear();
			commands
		};
		let request = pass(&mut stores, vec![]);
		let [Message::Animation(AnimationMessage::RequestRigCanvas { key, .. })] = request.as_slice() else {
			panic!()
		};
		stores.portfolio.animation_panels.get_mut(&doc).unwrap().rig_canvas = Some((*key, DAffine2::IDENTITY.to_cols_array()));
		let start = pos2(100., 110.);
		let end = pos2(130., 145.);
		let press = |pos, pressed| Event::PointerButton {
			pos,
			button: PointerButton::Primary,
			pressed,
			modifiers: Default::default(),
		};
		assert!(pass(&mut stores, vec![press(start, true)]).is_empty());
		assert!(editor::frame(&ctx, |frame| frame.kept_presses.contains(&viewport)));
		assert!(pass(&mut stores, vec![Event::PointerMoved(end)]).is_empty());
		let escape = Event::Key {
			key: Key::Escape,
			physical_key: None,
			pressed: true,
			repeat: false,
			modifiers: Default::default(),
		};
		assert!(pass(&mut stores, vec![escape]).is_empty());
		assert!(pass(&mut stores, vec![press(end, false)]).is_empty());
		assert!(pass(&mut stores, vec![press(start, true)]).is_empty());
		let commands = pass(&mut stores, vec![press(end, false)]);
		let [Message::Animation(AnimationMessage::CommitRig { commit })] = commands.as_slice() else {
			panic!("{commands:?}")
		};
		let AuthoringEdit::Rig {
			operation: RigEdit::CreateJoint { joint },
			..
		} = &commit.edit
		else {
			panic!()
		};
		assert_eq!(joint.rest.translation, [120., 125.]);
		assert!(pass(&mut stores, vec![]).is_empty());
	}
}
