//! Animation handles own pointer presses only over the displayed controls.
//! Drafts live in egui, so neither cancel nor preview-only drags touch history.
use super::super::preview::{Pose, scalar};
use super::viewport::{blocked, hint, paint_joints, placement, point, screen};
use super::*;
use crate::components::editor::Cx;
use animation_player::{PoseOverrides, RigInputs};
use egui::{Color32, CursorIcon, Key, Pos2, Rect, Stroke, Vec2, pos2, vec2};
use graph_craft::document::value::DVec2;
use graphite_animation_export::preview::Scene;
use graphite_editor::messages::animation::contract::{RigGizmoCommit, RigGizmoDelta};
use graphite_editor::messages::animation::panel::{ClipId, ClipPanelDetail, InstanceId};
use graphite_editor::messages::prelude::DocumentId;

#[derive(Clone)]
struct Drag {
	start: Pos2,
	to_local: DAffine2,
	initial: RigGizmoDelta,
	record: bool,
}

impl Drag {
	fn delta(&self, pos: Pos2) -> RigGizmoDelta {
		let from = self.to_local.transform_point2(point(self.start));
		let to = self.to_local.transform_point2(point(pos));
		let mut delta = self.initial.clone();
		match &mut delta {
			RigGizmoDelta::JointRotation { rotation_radians, .. } => {
				// A press near the pivot has no stable polar angle. Drag a virtual
				// lever from the joint's local X axis to avoid a jump on the first pixel.
				let lever = DVec2::from_angle(*rotation_radians) * self.to_local.transform_vector2(DVec2::X * 42.).length();
				*rotation_radians += lever.angle_to(lever + to - from);
			}
			RigGizmoDelta::TwoBoneIkTarget { target_local, .. } => *target_local = (DVec2::from(*target_local) + to - from).to_array(),
		}
		delta
	}
}

fn matrix(transform: LocalTransform, origin: [f64; 2]) -> DAffine2 {
	let origin = DVec2::from(origin);
	DAffine2::from_scale_angle_translation(transform.scale.into(), transform.rotation, DVec2::from(transform.translation) + origin) * DAffine2::from_translation(-origin)
}

fn handles(ui: &Ui, viewport: Rect, screen_space: DAffine2, rig: &RigPanelDetail, pose: &Pose, params: &super::super::Parameters, selected: Option<&str>) -> Option<(DAffine2, RigGizmoDelta)> {
	let painter = ui.painter().with_clip_rect(viewport.intersect(ui.clip_rect()));
	paint_joints(ui, &painter, screen_space, &rig.joints, &pose.world, rig, selected);
	let mouse = ui.input(|i| i.pointer.interact_pos());
	let mut hit = None;
	let mut nearest = f32::INFINITY;
	let mut handle = |point: Pos2, radius: f32| {
		let rect = Rect::from_center_size(point, Vec2::splat(2. * radius)).intersect(viewport);
		editor::frame(ui.ctx(), |frame| frame.kept_presses.push(rect));
		let Some(mouse) = mouse.filter(|p| rect.contains(*p)) else { return false };
		let distance = point.distance(mouse);
		if distance > nearest {
			return false;
		}
		nearest = distance;
		true
	};
	for joint in &rig.joints {
		if rig.sockets.contains(&joint.id) || rig.ik.iter().any(|ik| joint.id == format!("IK · {}", ik.tip)) {
			continue;
		}
		let world = screen_space * pose.world[&joint.id];
		if handle(screen(world), 10.) {
			let local = pose.local[&joint.id];
			let parent = joint.parent.as_ref().map_or(DAffine2::IDENTITY, |id| pose.world[id]);
			let pivot = screen_space * parent * DAffine2::from_translation(local.translation.into());
			hit = Some((
				pivot.inverse(),
				RigGizmoDelta::JointRotation {
					joint_id: joint.id.clone(),
					rotation_radians: local.rotation,
				},
			));
		}
	}
	for ik in &rig.ik {
		let tip = screen(screen_space * pose.world[&ik.tip]);
		let target = if ik.weight == 0. {
			pose.world[&ik.tip].translation
		} else {
			DVec2::new(scalar(params, &ik.target.x), scalar(params, &ik.target.y))
		};
		let mapped = screen_space.transform_point2(target);
		let mut p = pos2(mapped.x as f32, mapped.y as f32);
		// Keep both the rotation ring and the IK handle reachable at full extension.
		if tip.distance(p) < 24. {
			p += vec2(18., -21.);
		}
		let hover = handle(p, 12.);
		let blue = Color32::from_rgb(52, 168, 255);
		painter.line_segment([tip, p], Stroke::new(2., blue));
		painter.circle(p, if hover { 12. } else { 10. }, Color32::from_rgb(11, 34, 70), Stroke::new(3., blue));
		painter.circle_filled(p, 4., if hover { Color32::WHITE } else { blue });
		for axis in [Vec2::X, Vec2::Y] {
			for sign in [-1., 1.] {
				painter.line_segment([p + axis * (sign * 7.), p + axis * (sign * 15.)], Stroke::new(2., Color32::WHITE));
			}
		}
		if hover {
			hit = Some((
				screen_space.inverse(),
				RigGizmoDelta::TwoBoneIkTarget {
					tip_joint_id: ik.tip.clone(),
					target_local: target.to_array(),
					weight: None,
				},
			));
		}
	}
	hit
}

#[derive(Clone)]
struct Image {
	texture: egui::TextureHandle,
	view: [f64; 4],
	placement: DAffine2,
}

// The ordinary graph displays the original vector stack. For a fully bound
// scene, composite the sampled artwork in the same camera as the handles.
fn artwork(
	ui: &Ui,
	viewport: Rect,
	camera: DAffine2,
	player: &animation_player::Player,
	key: Id,
	path: &[InstanceId],
	tick: u64,
	delta: Option<&RigGizmoDelta>,
	background: [[u8; 3]; 2],
) -> Option<DAffine2> {
	let cached = editor::take_state::<Image>(ui, key).filter(|_| delta.is_none());
	let image = if let Some(image) = cached {
		image
	} else {
		let mut overrides = PoseOverrides::default();
		let mut rig = RigInputs::default();
		let ids: Vec<_> = path.iter().map(|i| i.0.to_string()).collect();
		let ids: Vec<_> = ids.iter().map(String::as_str).collect();
		match delta {
			Some(RigGizmoDelta::JointRotation { joint_id, rotation_radians }) => {
				overrides.rotations.insert(joint_id.clone(), *rotation_radians);
				let base = Scene::sample(player, "scene", tick, &ids, &rig, Default::default()).ok()?;
				let def = base.frame.pose(&ids)?.definition;
				for chain in &player.asset().definitions.iter().find(|d| d.id == def)?.rig.two_bone_ik {
					if chain.root == *joint_id || chain.mid == *joint_id {
						rig.ik_weights.insert(chain.tip.clone(), 0.);
					}
				}
			}
			Some(RigGizmoDelta::TwoBoneIkTarget { tip_joint_id, target_local, .. }) => {
				let base = Scene::sample(player, "scene", tick, &ids, &rig, Default::default()).ok()?;
				let def = base.frame.pose(&ids)?.definition;
				let chain = player.asset().definitions.iter().find(|d| d.id == def)?.rig.two_bone_ik.iter().find(|ik| ik.tip == *tip_joint_id)?;
				for (name, value) in [chain.target.x.clone(), chain.target.y.clone()].into_iter().zip(*target_local) {
					overrides.parameters.insert(name, animation_asset::Value::Scalar(value));
				}
				rig.ik_weights.insert(tip_joint_id.clone(), 1.);
			}
			None => {}
		}
		let scene = Scene::sample(player, "scene", tick, &ids, &rig, overrides).ok()?;
		let size = (viewport.size() * ui.ctx().pixels_per_point()).min(Vec2::splat(1024.));
		let (view, pixmap) = scene.render(size.x as u32, size.y as u32).ok()?;
		let image = egui::ColorImage::from_rgba_unmultiplied([pixmap.width() as usize, pixmap.height() as usize], &pixmap.take_demultiplied());
		Image {
			texture: ui.ctx().load_texture("animation-stage", image, egui::TextureOptions::LINEAR),
			placement: DAffine2::from_cols_array(&scene.frame.pose(&ids)?.world.to_cols_array()),
			view,
		}
	};
	let painter = ui.painter().with_clip_rect(viewport.intersect(ui.clip_rect()));
	let [a, b] = background.map(|[r, g, b]| Color32::from_rgb(r, g, b));
	painter.rect_filled(viewport, 0., a);
	if a != b {
		for y in 0..(viewport.height() / 16.).ceil() as i32 {
			for x in (y % 2..(viewport.width() / 16.).ceil() as i32).step_by(2) {
				painter.rect_filled(Rect::from_min_size(viewport.min + vec2(x as f32, y as f32) * 16., Vec2::splat(16.)), 0., b);
			}
		}
	}
	let [left, top, width, height] = image.view;
	let mut mesh = egui::Mesh::with_texture(image.texture.id());
	for (u, v) in [(0., 0.), (1., 0.), (1., 1.), (0., 1.)] {
		let pos = camera.transform_point2(DVec2::new(left + u * width, top + v * height));
		mesh.vertices.push(egui::epaint::Vertex {
			pos: pos2(pos.x as f32, pos.y as f32),
			uv: pos2(u as f32, v as f32),
			color: Color32::WHITE,
		});
	}
	mesh.indices.extend([0, 1, 2, 0, 2, 3]);
	painter.add(egui::Shape::mesh(mesh));
	let placement = image.placement;
	if delta.is_none() {
		editor::keep_state(ui, key, image);
	}
	Some(placement)
}

pub(super) fn canvas(ui: &Ui, cx: &mut Cx, viewport: Rect, camera: DAffine2, doc: DocumentId, tick: u64) {
	let blocked = blocked(ui, cx);
	let portfolio = &mut cx.stores.portfolio;
	let panel = &portfolio.animation_panels[&doc];
	let Some((owner, rig)) = panel.authoring_rig() else { return };
	let path = placement(ui, panel);
	let Some(placement) = panel.instances.iter().find(|i| Some(&i.instance_id) == path.last()) else {
		return;
	};
	let origin = panel.definitions.iter().find(|d| d.definition_id == owner).map_or([0.; 2], |d| d.origin);
	let mut screen_space = camera * matrix(placement.transform, origin);
	let draft;
	let clip = if let Some(clip) = panel.active_clip.as_ref() {
		clip
	} else {
		draft = ClipPanelDetail {
			clip_id: (1..).map(ClipId).find(|id| panel.clips.iter().all(|c| c.clip_id != *id)).unwrap(),
			definition_id: owner,
			name: tr_key(ui.ctx(), "guide.clip").into(),
			duration: panel.timebase.ticks_per_frame().saturating_mul(24),
			rig: panel.unclipped_rig.clone().unwrap_or_default(),
			slots: vec![],
			children: vec![],
			markers: vec![],
			curves: vec![],
		};
		&draft
	};
	let step = u64::from(panel.timebase.ticks_per_frame());
	let tick = tick.min(u64::from(clip.duration).saturating_sub(1));
	let frame_tick = tick / step * step;
	let id = Id::unique(("pose-drag", doc, &panel.document_revision, clip.clip_id, &path, tick));
	let (pos, pressed, released, down, cancel) = ui.input(|i| {
		(
			i.pointer.interact_pos(),
			i.pointer.primary_pressed(),
			i.pointer.primary_released(),
			i.pointer.primary_down(),
			i.key_pressed(Key::Escape) || i.pointer.secondary_pressed() || !i.focused,
		)
	});
	let cancel = blocked || cancel || panel.playing;
	let mut drag = editor::take_state::<Drag>(ui, id).filter(|_| !cancel);
	let pos = pos.filter(|p| viewport.contains(*p) && !editor::last_frame(ui.ctx(), |last| last.in_floating_menu(*p)));
	let mut delta = editor::take_state::<RigGizmoDelta>(ui, id).filter(|_| !cancel && !pressed);
	if let Some((active, p)) = drag.as_ref().zip(pos).filter(|(drag, p)| drag.start.distance(*p) > 2.) {
		delta = Some(active.delta(p));
	}
	let mut params: super::super::Parameters = rig.parameters.iter().map(|(name, p)| (name.clone(), p.default_value())).collect();
	params.extend(placement.parameter_overrides.clone());
	let mut pose = Pose::sample(clip, &params, tick, None);
	let mut override_ik = None;
	let mut selected = None;
	match &delta {
		Some(RigGizmoDelta::JointRotation { joint_id, rotation_radians }) => {
			selected = Some(joint_id.as_str());
			if let Some(chain) = rig.ik.iter().find(|ik| ik.root == *joint_id || ik.mid == *joint_id) {
				override_ik = Some((chain.tip.as_str(), chain.clockwise, 0.));
			}
			if let Some(local) = pose.local.get_mut(joint_id) {
				local.rotation = *rotation_radians;
			}
		}
		Some(RigGizmoDelta::TwoBoneIkTarget { tip_joint_id, target_local, .. }) => {
			if let Some(ik) = rig.ik.iter().find(|ik| ik.tip == *tip_joint_id) {
				params.insert(ik.target.x.clone(), graphite_editor::messages::animation::panel::ParameterValue::Scalar(target_local[0]));
				params.insert(ik.target.y.clone(), graphite_editor::messages::animation::panel::ParameterValue::Scalar(target_local[1]));
				override_ik = Some((ik.tip.as_str(), ik.clockwise, 1.));
				selected = Some(ik.tip.as_str());
			}
		}
		None => {}
	}
	pose.solve(clip, &params, override_ik);
	if !rig.meshes.is_empty()
		&& portfolio.layer_structure.iter().all(|l| !l.visible || panel.instances.iter().any(|i| i.layer_id == Some(l.layer_id.0)))
		&& let Some(Ok(player)) = portfolio.scene_preview.player(doc, &panel.document_revision)
		&& let Some(world) = artwork(ui, viewport, camera, player, id.with("art"), &path, tick, delta.as_ref(), cx.stores.canvas_background.colors())
	{
		screen_space = camera * world;
	}
	if panel.playing {
		return;
	}
	let hit = handles(ui, viewport, screen_space, rig, &pose, &params, selected);
	let record = guide::recording(ui, panel);
	hint(ui, viewport, if record { "guide.record_hint" } else { "guide.pose_hint" }, "guide.pose_short");
	if !cancel
		&& let (Some(p), Some((to_local, initial))) = (pos, hit)
		&& to_local.is_finite()
	{
		ui.ctx().set_cursor_icon(CursorIcon::Grab);
		if pressed {
			drag = Some(Drag { start: p, to_local, initial, record });
		}
	}
	if let Some(active) = drag {
		if released
			&& pos.is_some()
			&& let Some(delta) = delta
		{
			if active.record
				&& record && let Some(transaction) = panel.authoring_header()
			{
				let commit = RigGizmoCommit {
					transaction,
					instance_path: path,
					clip_id: clip.clip_id,
					tick: frame_tick as u32,
					delta,
					record_keyframe: true,
				};
				cx.commands.push(
					AnimationMessage::AutoKey {
						commit: Box::new(commit),
						create_clip: panel.active_clip.is_none(),
						clip_name: clip.name.clone(),
					}
					.into(),
				);
			} else {
				editor::keep_state(ui, id, delta);
			}
		} else if down {
			editor::keep_state(ui, id, active);
		}
	} else if let Some(delta) = delta {
		editor::keep_state(ui, id, delta);
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::stores::Stores;
	use egui::{Event, PointerButton, RawInput};
	use graphite_editor::messages::frontend::utility_types::DocumentInfo;
	use graphite_editor::messages::portfolio::workspace::DesktopWorkspace;

	#[test]
	fn drags_preview_without_writing_then_key_rotation_and_ik_once_on_release() {
		let ctx = egui::Context::default();
		let doc = DocumentId(9);
		let mut stores = Stores::default();
		stores.portfolio.documents.push(DocumentInfo {
			id: doc,
			name: "Arm".into(),
			path: None,
			is_saved: false,
			session: None,
			session_token: None,
		});
		stores.portfolio.panel_layout.switch_desktop_workspace(DesktopWorkspace::Animation).unwrap();
		let animation=serde_json::from_value(serde_json::json!({"version":1,"ticksPerSecond":24000,"fps":{"p":24,"q":1},
			"definitions":{"1":{"name":"Arm","origin":[0,0],"rig":{"joints":[{"id":"shoulder","rest":{"translation":[100,150]}},{"id":"elbow","parent":"shoulder","rest":{"translation":[50,0]}},{"id":"wrist","parent":"elbow","rest":{"translation":[50,0]}}],
			"parameters":{"X":{"type":"scalar","default":200},"Y":{"type":"scalar","default":150}},"twoBoneIk":[{"root":"shoulder","mid":"elbow","tip":"wrist","clockwise":true,"weight":0,"target":{"x":"X","y":"Y"}}]}}},
			"clips":{},"instances":{"1":{"definitionId":1,"transform":{}}}})).unwrap();
		let panel = AnimationPanelState::new(doc, "revision".into(), &animation, false, None, None);
		stores.portfolio.animation_panels.insert(doc, Box::new(panel));
		let mut pass = |events| {
			let mut commands = vec![];
			let mut output = ctx.run_ui(RawInput { events, ..Default::default() }, |ui| {
				let mut cx = Cx {
					stores: &mut stores,
					commands: &mut commands,
				};
				canvas(ui, &mut cx, Rect::from_min_size(Pos2::ZERO, vec2(520., 340.)), DAffine2::IDENTITY, doc, 7100);
			});
			output.textures_delta.clear();
			commands
		};
		let press = |pos, pressed| Event::PointerButton {
			pos,
			button: PointerButton::Primary,
			pressed,
			modifiers: Default::default(),
		};
		for (record, ik) in [(false, false), (false, true), (true, false), (true, true)] {
			ctx.data_mut(|d| d.insert_temp(Id::unique(("auto-key", doc)), record));
			let (start, end) = if ik { (pos2(218., 129.), pos2(205., 152.)) } else { (pos2(205., 150.), pos2(200., 168.)) };
			assert!(pass(vec![press(start, true)]).is_empty());
			assert!(pass(vec![Event::PointerMoved(end)]).is_empty());
			let commands = pass(vec![press(end, false)]);
			if !record {
				assert!(commands.is_empty());
				continue;
			}
			let [Message::Animation(AnimationMessage::AutoKey { commit, create_clip: true, .. })] = commands.as_slice() else {
				panic!("{commands:?}")
			};
			assert_eq!(commit.tick, 7000);
			assert_eq!(commit.transaction.revision, "revision");
			assert_eq!(matches!(commit.delta, RigGizmoDelta::TwoBoneIkTarget { .. }), ik);
			assert!(pass(vec![]).is_empty());
		}
	}
}
