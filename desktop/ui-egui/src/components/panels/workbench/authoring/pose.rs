//! Animation stage display and authoritative interactive pose handles.
//! Drafts live in egui, while active drags register a versioned gesture with the
//! kernel so concurrent MCP writes observe `Busy` and release commits atomically.
use super::super::preview::{Pose, scalar};
use super::viewport::{blocked, hint, paint_joints, placement, point, screen};
use super::*;
use crate::components::editor::{Cx, Unmount, keep_mounted};
use animation_player::{PoseOverrides, RigInputs};
use egui::{Align2, Color32, CursorIcon, Key, Pos2, Rect, Stroke, Vec2, pos2, vec2};
use graph_craft::document::value::DVec2;
use graphite_animation_export::preview::Scene;
use graphite_editor::messages::animation::contract::{RigGizmoCommit, RigGizmoDelta, RigGizmoHandle};
use graphite_editor::messages::animation::panel::{ClipId, ClipPanelDetail, InstanceId};
use graphite_editor::messages::prelude::DocumentId;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_GESTURE_ID: AtomicU64 = AtomicU64::new(1);

fn next_gesture_id() -> u64 {
	NEXT_GESTURE_ID.fetch_add(1, Ordering::Relaxed)
}

#[derive(Clone, Debug, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PoseHandleHitbox {
	pub kind: String,
	pub id: String,
	pub screen_pos: [f32; 2],
}

#[derive(Clone, Debug, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PoseUiSnapshot {
	pub document_id: Option<u64>,
	pub revision: String,
	pub workspace: String,
	pub viewport_rect: Option<[f32; 4]>,
	pub scene_ready: bool,
	pub auto_key: bool,
	pub auto_key_button_rect: Option<[f32; 4]>,
	pub trial_pose_active: bool,
	pub trial_record_button_rect: Option<[f32; 4]>,
	pub trial_revert_button_rect: Option<[f32; 4]>,
	pub play_prompt_open: bool,
	pub handles: Vec<PoseHandleHitbox>,
}

static POSE_UI_SNAPSHOT: std::sync::LazyLock<Mutex<PoseUiSnapshot>> = std::sync::LazyLock::new(|| Mutex::new(PoseUiSnapshot::default()));

pub fn snapshot() -> PoseUiSnapshot {
	POSE_UI_SNAPSHOT.lock().map(|guard| guard.clone()).unwrap_or_default()
}

pub(super) fn rect_array(rect: Rect) -> [f32; 4] {
	[rect.min.x, rect.min.y, rect.max.x, rect.max.y]
}

pub(super) fn update_snapshot(update: impl FnOnce(&mut PoseUiSnapshot)) {
	if let Ok(mut guard) = POSE_UI_SNAPSHOT.lock() {
		update(&mut guard);
	}
}

#[derive(Clone)]
struct Drag {
	gesture_id: u64,
	start: Pos2,
	to_local: DAffine2,
	initial: RigGizmoDelta,
	record: bool,
}

#[derive(Clone)]
struct GestureGuard {
	document_id: DocumentId,
	gesture_id: u64,
}

impl Unmount for GestureGuard {
	fn unmount(self, _: &Ui, cx: &mut Cx, _: Id) {
		cx.commands.push(
			AnimationMessage::CancelPoseGesture {
				document_id: self.document_id,
				gesture_id: self.gesture_id,
			}
			.into(),
		);
	}
}

/// Active unrecorded trial pose for a document, stored in egui temporary memory so
/// timeline transport and F5 playback can prompt the user before playing.
#[derive(Clone)]
struct TrialPoseRecord {
	revision: String,
	tick: u64,
	commit: RigGizmoCommit,
	create_clip: bool,
	clip_name: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct PendingPlayPrompt {
	document_id: DocumentId,
}

fn trial_record_key(doc: DocumentId) -> Id {
	Id::unique(("pose-trial-record", doc))
}

fn play_prompt_key(doc: DocumentId) -> Id {
	Id::unique(("pose-play-prompt", doc))
}

pub(crate) fn has_unrecorded_trial_pose(ctx: &egui::Context, doc: DocumentId, panel: &AnimationPanelState, tick: u64) -> bool {
	ctx.data(|data| data.get_temp::<TrialPoseRecord>(trial_record_key(doc)))
		.is_some_and(|record| record.revision == panel.document_revision && record.tick == tick)
}

/// Request playback for `doc`. If an unrecorded trial pose exists on the current frame,
/// opens the confirmation prompt instead of starting playback immediately.
pub(crate) fn request_play(ctx: &egui::Context, panel: &AnimationPanelState, tick: u64, commands: &mut Vec<Message>) {
	if !panel.playing && has_unrecorded_trial_pose(ctx, panel.document_id, panel, tick) {
		ctx.data_mut(|data| {
			data.insert_temp(
				play_prompt_key(panel.document_id),
				PendingPlayPrompt { document_id: panel.document_id },
			)
		});
		ctx.request_repaint();
	} else {
		commands.push(AnimationMessage::ToggleLivePreview.into());
	}
}

fn clear_trial_record(ui: &Ui, doc: DocumentId) {
	ui.data_mut(|data| {
		data.remove::<TrialPoseRecord>(trial_record_key(doc));
		data.remove::<PendingPlayPrompt>(play_prompt_key(doc));
	});
}

fn store_trial_record(ui: &Ui, doc: DocumentId, record: TrialPoseRecord) {
	ui.data_mut(|data| data.insert_temp(trial_record_key(doc), record));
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

	fn handle(&self) -> RigGizmoHandle {
		match &self.initial {
			RigGizmoDelta::JointRotation { joint_id, .. } => RigGizmoHandle::JointRotation { joint_id: joint_id.clone() },
			RigGizmoDelta::TwoBoneIkTarget { tip_joint_id, .. } => RigGizmoHandle::TwoBoneIkTarget { tip_joint_id: tip_joint_id.clone() },
		}
	}
}

fn matrix(transform: LocalTransform, origin: [f64; 2]) -> DAffine2 {
	let origin = DVec2::from(origin);
	DAffine2::from_scale_angle_translation(transform.scale.into(), transform.rotation, DVec2::from(transform.translation) + origin) * DAffine2::from_translation(-origin)
}

fn handles(
	ui: &Ui,
	viewport: Rect,
	screen_space: DAffine2,
	rig: &RigPanelDetail,
	pose: &Pose,
	params: &super::super::Parameters,
	selected: Option<&str>,
	hitboxes: &mut Vec<PoseHandleHitbox>,
) -> Option<(DAffine2, RigGizmoDelta)> {
	let painter = ui.painter().with_clip_rect(viewport.intersect(ui.clip_rect()));
	paint_joints(ui, &painter, screen_space, &rig.joints, &pose.world, rig, selected);
	let mouse = ui.input(|i| i.pointer.interact_pos());
	let mut hit = None;
	let mut nearest = f32::INFINITY;
	let mut handle = |point: Pos2, radius: f32| {
		let rect = Rect::from_center_size(point, Vec2::splat(2. * radius)).intersect(viewport);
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
		let Some(&world_mat) = pose.world.get(&joint.id) else { continue };
		let world = screen_space * world_mat;
		let pos_screen = screen(world);
		hitboxes.push(PoseHandleHitbox {
			kind: "joint".into(),
			id: joint.id.clone(),
			screen_pos: [pos_screen.x, pos_screen.y],
		});
		if handle(pos_screen, 10.) {
			let Some(&local) = pose.local.get(&joint.id) else { continue };
			let parent = joint.parent.as_ref().and_then(|id| pose.world.get(id).copied()).unwrap_or(DAffine2::IDENTITY);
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
		let Some(&tip_world) = pose.world.get(&ik.tip) else { continue };
		let tip = screen(screen_space * tip_world);
		let target = if ik.weight == 0. {
			tip_world.translation
		} else {
			DVec2::new(scalar(params, &ik.target.x), scalar(params, &ik.target.y))
		};
		let mapped = screen_space.transform_point2(target);
		let mut p = pos2(mapped.x as f32, mapped.y as f32);
		// Keep both the rotation ring and the IK handle reachable at full extension.
		if tip.distance(p) < 24. {
			p += vec2(18., -21.);
		}
		hitboxes.push(PoseHandleHitbox {
			kind: "ikTarget".into(),
			id: ik.tip.clone(),
			screen_pos: [p.x, p.y],
		});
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
	placement: Option<DAffine2>,
}

// Composite sampled scene artwork in the same camera space. When all visible layers
// belong to animated instances, cover the static rest vector stack with the canvas
// background; when static background layers coexist, composite transparently over them
// so mixed scenes remain visible without ghosting or erasing the background.
#[allow(clippy::too_many_arguments)]
fn artwork(
	ui: &Ui,
	viewport: Rect,
	camera: DAffine2,
	player: &animation_player::Player,
	key: Id,
	path: &[InstanceId],
	tick: u64,
	delta: Option<&RigGizmoDelta>,
	background: Option<[[u8; 3]; 2]>,
) -> Option<Option<DAffine2>> {
	let cached = editor::take_state::<Image>(ui, key).filter(|_| delta.is_none());
	let image = if let Some(image) = cached {
		image
	} else {
		let mut overrides = PoseOverrides::default();
		let mut rig = RigInputs::default();
		let ids: Vec<_> = path.iter().map(|i| i.0.to_string()).collect();
		let ids: Vec<_> = ids.iter().map(String::as_str).collect();
		match delta {
			Some(RigGizmoDelta::JointRotation { joint_id, rotation_radians }) if !ids.is_empty() => {
				overrides.rotations.insert(joint_id.clone(), *rotation_radians);
				if let Ok(base) = Scene::sample(player, "scene", tick, &ids, &rig, Default::default())
					&& let Some(def) = base.frame.pose(&ids).map(|p| p.definition)
					&& let Some(definition) = player.asset().definitions.iter().find(|d| d.id == def)
				{
					for chain in &definition.rig.two_bone_ik {
						if chain.root == *joint_id || chain.mid == *joint_id {
							rig.ik_weights.insert(chain.tip.clone(), 0.);
						}
					}
				}
			}
			Some(RigGizmoDelta::TwoBoneIkTarget { tip_joint_id, target_local, .. }) if !ids.is_empty() => {
				if let Ok(base) = Scene::sample(player, "scene", tick, &ids, &rig, Default::default())
					&& let Some(def) = base.frame.pose(&ids).map(|p| p.definition)
					&& let Some(chain) = player
						.asset()
						.definitions
						.iter()
						.find(|d| d.id == def)
						.and_then(|d| d.rig.two_bone_ik.iter().find(|ik| ik.tip == *tip_joint_id))
				{
					for (name, value) in [chain.target.x.clone(), chain.target.y.clone()].into_iter().zip(*target_local) {
						overrides.parameters.insert(name, animation_asset::Value::Scalar(value));
					}
					rig.ik_weights.insert(tip_joint_id.clone(), 1.);
				}
			}
			_ => {}
		}
		let scene = Scene::sample(player, "scene", tick, &ids, &rig, overrides).ok()?;
		let size = (viewport.size() * ui.ctx().pixels_per_point()).min(Vec2::splat(1024.));
		let (view, pixmap) = scene.render(size.x as u32, size.y as u32).ok()?;
		let image = egui::ColorImage::from_rgba_unmultiplied([pixmap.width() as usize, pixmap.height() as usize], &pixmap.take_demultiplied());
		let placement = (!ids.is_empty())
			.then(|| scene.frame.pose(&ids).map(|p| DAffine2::from_cols_array(&p.world.to_cols_array())))
			.flatten();
		Image {
			texture: ui.ctx().load_texture("animation-stage", image, egui::TextureOptions::LINEAR),
			placement,
			view,
		}
	};
	let painter = ui.painter().with_clip_rect(viewport.intersect(ui.clip_rect()));
	if let Some(background) = background {
		let [a, b] = background.map(|[r, g, b]| Color32::from_rgb(r, g, b));
		painter.rect_filled(viewport, 0., a);
		if a != b {
			for y in 0..(viewport.height() / 16.).ceil() as i32 {
				for x in (y % 2..(viewport.width() / 16.).ceil() as i32).step_by(2) {
					painter.rect_filled(Rect::from_min_size(viewport.min + vec2(x as f32, y as f32) * 16., Vec2::splat(16.)), 0., b);
				}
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

/// Composites neighboring onion-skin frames above scene artwork and below interactive pose handles.
#[allow(clippy::too_many_arguments)]
fn onion_skin_layer(
	ui: &Ui,
	viewport: Rect,
	camera: DAffine2,
	player: &animation_player::Player,
	key_base: Id,
	tick: u64,
	timebase: graphite_editor::messages::animation::panel::Timebase,
	onion: &graphite_editor::messages::animation::view::OnionSkin,
) {
	if !onion.enabled || !onion.opacity.is_finite() || onion.opacity <= 0. {
		return;
	}
	let step = u64::from(timebase.ticks_per_frame().max(1));
	let mut samples: Vec<(i16, u64)> = (1..=onion.before)
		.rev()
		.filter_map(|offset| tick.checked_sub(u64::from(offset) * step).map(|t| (-i16::from(offset), t)))
		.chain((1..=onion.after).filter_map(|offset| tick.checked_add(u64::from(offset) * step).map(|t| (i16::from(offset), t))))
		.collect();
	samples.sort_by(|a, b| b.0.unsigned_abs().cmp(&a.0.unsigned_abs()).then_with(|| a.0.cmp(&b.0)));
	let painter = ui.painter().with_clip_rect(viewport.intersect(ui.clip_rect()));
	for (frame_offset, sample_tick) in samples {
		let distance = frame_offset.unsigned_abs().max(1) as f32;
		let alpha = ((onion.opacity / distance).clamp(0.0, 1.0) * 255.0).round() as u8;
		if alpha == 0 {
			continue;
		}
		let cache_key = key_base.with(("onion", sample_tick));
		let image = if let Some(cached) = editor::take_state::<Image>(ui, cache_key) {
			cached
		} else {
			let Ok(scene) = Scene::sample(player, "scene", sample_tick, &[], &RigInputs::default(), PoseOverrides::default()) else {
				continue;
			};
			let size = (viewport.size() * ui.ctx().pixels_per_point()).min(Vec2::splat(1024.));
			let Ok((view, pixmap)) = scene.render(size.x as u32, size.y as u32) else {
				continue;
			};
			let image = egui::ColorImage::from_rgba_unmultiplied([pixmap.width() as usize, pixmap.height() as usize], &pixmap.take_demultiplied());
			Image {
				texture: ui.ctx().load_texture("animation-onion", image, egui::TextureOptions::LINEAR),
				placement: None,
				view,
			}
		};
		let tint = if frame_offset < 0 {
			Color32::from_rgba_unmultiplied(92, 178, 255, alpha)
		} else {
			Color32::from_rgba_unmultiplied(110, 224, 152, alpha)
		};
		let [left, top, width, height] = image.view;
		let mut mesh = egui::Mesh::with_texture(image.texture.id());
		for (u, v) in [(0., 0.), (1., 0.), (1., 1.), (0., 1.)] {
			let pos = camera.transform_point2(DVec2::new(left + u * width, top + v * height));
			mesh.vertices.push(egui::epaint::Vertex {
				pos: pos2(pos.x as f32, pos.y as f32),
				uv: pos2(u as f32, v as f32),
				color: tint,
			});
		}
		mesh.indices.extend([0, 1, 2, 0, 2, 3]);
		painter.add(egui::Shape::mesh(mesh));
		editor::keep_state(ui, cache_key, image);
	}
}

fn scene_background(cx: &Cx, panel: &AnimationPanelState) -> Option<[[u8; 3]; 2]> {
	let all_bound = !cx.stores.portfolio.layer_structure.is_empty()
		&& cx
			.stores
			.portfolio
			.layer_structure
			.iter()
			.all(|l| !l.visible || panel.instances.iter().any(|i| i.layer_id == Some(l.layer_id.0)));
	all_bound.then(|| cx.stores.canvas_background.colors())
}

/// Renders boneless or definition-free animated scene playback in Animation/Export when
/// `target(panel)` has no active rig definition.
pub(super) fn stage_without_rig(ui: &Ui, cx: &mut Cx, viewport: Rect, inset: Vec2, doc: DocumentId) {
	let Some(panel) = cx.stores.portfolio.animation_panels.get(&doc) else { return };
	if panel.instances.is_empty() && panel.clips.is_empty() {
		return;
	}
	let id = Id::unique(("stage-no-rig", doc));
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
	let rev = panel.document_revision.clone();
	let rig_canvas = panel.rig_canvas;
	let bg = scene_background(cx, panel);
	let key = id.with((center.map(f64::to_bits), camera.map(f64::to_bits), &rev)).value();
	let cached = id.with(("camera", key));
	let received = rig_canvas.filter(|(received, _)| *received == key).map(|(_, matrix)| matrix);
	let Some(matrix) = received.or_else(|| editor::peek_state::<[f64; 6]>(ui, cached)) else {
		let request_id = id.with("request");
		if editor::take_state::<u64>(ui, request_id) != Some(key) {
			cx.commands.push(
				AnimationMessage::RequestRigCanvas {
					document_id: doc,
					key,
					center,
					path: vec![],
					skin: None,
				}
				.into(),
			);
		}
		editor::keep_state(ui, request_id, key);
		return;
	};
	editor::keep_state(ui, cached, matrix);
	let to_screen = DAffine2::from_translation(point(viewport.min)) * DAffine2::from_cols_array(&matrix);
	let (tick, onion, timebase, playing, allow_onion) = {
		let view = cx.stores.portfolio.animation_views.get(&doc);
		let panel = cx.stores.portfolio.animation_panels.get(&doc);
		let workspace = cx.stores.portfolio.panel_layout.desktop_workspace();
		(
			view.map_or(0, |v| v.tick),
			view.map(|v| v.options.onion_skin).unwrap_or_default(),
			panel.map(|p| p.timebase).unwrap_or_default(),
			panel.is_some_and(|p| p.playing),
			workspace == graphite_editor::messages::portfolio::workspace::DesktopWorkspace::Animation,
		)
	};
	if let Some(Ok(player)) = cx.stores.portfolio.scene_preview.player(doc, &rev) {
		let art_key = id.with(("art", &rev, tick));
		let _ = artwork(ui, viewport, to_screen, player, art_key, &[], tick, None, bg);
		if allow_onion && !playing {
			onion_skin_layer(ui, viewport, to_screen, player, id.with(("onion-base", &rev)), tick, timebase, &onion);
		}
	}
}

/// Export workspace stage: composites scene playback without any handles, hints, or editing.
pub(super) fn export_canvas(ui: &Ui, cx: &mut Cx, viewport: Rect, camera: DAffine2, doc: DocumentId, tick: u64) {
	let Some(panel) = cx.stores.portfolio.animation_panels.get(&doc) else { return };
	if panel.instances.is_empty() && panel.clips.is_empty() {
		return;
	}
	let bg = scene_background(cx, panel);
	let rev = panel.document_revision.clone();
	let id = Id::unique(("export-stage", doc, &rev, tick));
	if let Some(Ok(player)) = cx.stores.portfolio.scene_preview.player(doc, &rev) {
		let _ = artwork(ui, viewport, camera, player, id.with("art"), &[], tick, None, bg);
	}
}

fn trial_pose_bar(
	ui: &Ui,
	viewport: Rect,
	doc: DocumentId,
	record: &TrialPoseRecord,
	commands: &mut Vec<Message>,
) -> (Option<bool>, Option<[f32; 4]>, Option<[f32; 4]>) {
	let area = egui::Area::new(Id::unique(("pose-trial-bar", doc)))
		.order(egui::Order::Foreground)
		.anchor(Align2::CENTER_BOTTOM, vec2(0., -14.))
		.constrain_to(viewport)
		.show(ui.ctx(), |ui| {
			controls::style_controls(ui);
			egui::Frame::NONE
				.fill(Color32::from_rgba_unmultiplied(18, 22, 32, 232))
				.stroke(Stroke::new(1., tokens::KEYFRAME))
				.corner_radius(6)
				.inner_margin(egui::Margin::symmetric(10, 6))
				.show(ui, |ui| {
					ui.horizontal(|ui| {
						ui.spacing_mut().item_spacing.x = 8.;
						ui.colored_label(tokens::KEYFRAME, tr_key(ui.ctx(), "pose.trial_badge"));
						let record_resp = controls::compact_button(ui, tr_key(ui.ctx(), "pose.record_pose"), true);
						let revert_resp = controls::compact_button(ui, tr_key(ui.ctx(), "pose.revert_pose"), false);
						let action = if record_resp.clicked() {
							commands.push(
								AnimationMessage::AutoKey {
									commit: Box::new(record.commit.clone()),
									create_clip: record.create_clip,
									clip_name: record.clip_name.clone(),
								}
								.into(),
							);
							Some(true)
						} else if revert_resp.clicked() {
							Some(false)
						} else {
							None
						};
						(action, Some(rect_array(record_resp.rect)), Some(rect_array(revert_resp.rect)))
					})
					.inner
				})
				.inner
		});
	editor::frame(ui.ctx(), |frame| {
		frame.kept_presses.push(area.response.rect);
		frame.floating_menus.push(area.response.rect);
	});
	area.inner
}

fn show_play_prompt(ui: &Ui, viewport: Rect, doc: DocumentId, record: &TrialPoseRecord, commands: &mut Vec<Message>) -> Option<bool> {
	if ui.data(|data| data.get_temp::<PendingPlayPrompt>(play_prompt_key(doc))).is_none() {
		return None;
	}
	let area = egui::Area::new(Id::unique(("pose-play-prompt-panel", doc)))
		.order(egui::Order::Foreground)
		.anchor(Align2::CENTER_CENTER, Vec2::ZERO)
		.constrain_to(viewport)
		.show(ui.ctx(), |ui| {
			controls::style_controls(ui);
			egui::Frame::NONE
				.fill(Color32::from_rgba_unmultiplied(20, 24, 34, 246))
				.stroke(Stroke::new(1.5, tokens::ACCENT_PRIMARY))
				.corner_radius(8)
				.inner_margin(egui::Margin::same(14))
				.show(ui, |ui| {
					ui.set_max_width(340.);
					ui.strong(tr_key(ui.ctx(), "pose.play_prompt_title"));
					ui.add_space(4.);
					ui.label(tr_key(ui.ctx(), "pose.play_prompt_body"));
					ui.add_space(10.);
					ui.horizontal(|ui| {
						ui.spacing_mut().item_spacing.x = 8.;
						if controls::compact_button(ui, tr_key(ui.ctx(), "pose.record_and_play"), true).clicked() {
							commands.push(
								AnimationMessage::AutoKey {
									commit: Box::new(record.commit.clone()),
									create_clip: record.create_clip,
									clip_name: record.clip_name.clone(),
								}
								.into(),
							);
							commands.push(AnimationMessage::ToggleLivePreview.into());
							return Some(true);
						}
						if controls::compact_button(ui, tr_key(ui.ctx(), "pose.revert_and_play"), false).clicked() {
							commands.push(AnimationMessage::ToggleLivePreview.into());
							return Some(false);
						}
						if controls::compact_button(ui, tr_key(ui.ctx(), "pose.cancel"), false).clicked() {
							ui.data_mut(|data| data.remove::<PendingPlayPrompt>(play_prompt_key(doc)));
						}
						None
					})
					.inner
				})
				.inner
		});
	editor::frame(ui.ctx(), |frame| {
		frame.kept_presses.push(area.response.rect);
		frame.floating_menus.push(area.response.rect);
	});
	area.inner
}

pub(super) fn canvas(ui: &Ui, cx: &mut Cx, viewport: Rect, camera: DAffine2, doc: DocumentId, tick: u64) {
	let blocked = blocked(ui, cx);
	let onion = cx.stores.portfolio.animation_views.get(&doc).map(|v| v.options.onion_skin).unwrap_or_default();
	let background = {
		let Some(panel) = cx.stores.portfolio.animation_panels.get(&doc) else { return };
		scene_background(cx, panel)
	};
	let portfolio = &mut cx.stores.portfolio;
	let Some(panel) = portfolio.animation_panels.get(&doc) else { return };
	let Some((owner, rig)) = panel.authoring_rig() else {
		// Boneless or no authoring rig: still replay scene artwork without handles.
		let rev = panel.document_revision.clone();
		let id = Id::unique(("pose-stage", doc, &rev, tick));
		if let Some(Ok(player)) = portfolio.scene_preview.player(doc, &rev) {
			let _ = artwork(ui, viewport, camera, player, id.with("art"), &[], tick, None, background);
			if !panel.playing {
				onion_skin_layer(ui, viewport, camera, player, Id::unique(("pose-onion", doc, &rev)), tick, panel.timebase, &onion);
			}
		}
		return;
	};
	let path = placement(ui, panel);
	let placement_info = panel.instances.iter().find(|i| Some(&i.instance_id) == path.last());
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
	let step = u64::from(panel.timebase.ticks_per_frame().max(1));
	let clamped_tick = tick.min(u64::from(clip.duration).saturating_sub(1));
	let frame_tick = clamped_tick / step * step;
	let id = Id::unique(("pose-drag", doc, &panel.document_revision, clip.clip_id, &path, clamped_tick));

	// Boneless or unplaced instance: decouple scene display from interactive handles.
	let has_interactive_handles = !rig.joints.is_empty() && placement_info.is_some();
	if !has_interactive_handles {
		let rev = panel.document_revision.clone();
		if (!panel.instances.is_empty() || !panel.clips.is_empty())
			&& let Some(Ok(player)) = portfolio.scene_preview.player(doc, &rev)
		{
			let _ = artwork(ui, viewport, camera, player, id.with("art"), &path, clamped_tick, None, background);
			if !panel.playing {
				onion_skin_layer(ui, viewport, camera, player, Id::unique(("pose-onion", doc, &rev)), clamped_tick, panel.timebase, &onion);
			}
		}
		clear_trial_record(ui, doc);
		return;
	}
	let placement = placement_info.unwrap();
	let origin = panel.definitions.iter().find(|d| d.definition_id == owner).map_or([0.; 2], |d| d.origin);
	let mut screen_space = camera * matrix(placement.transform, origin);

	let (pos, pressed, released, down, cancel, space_down) = ui.input(|i| {
		(
			i.pointer.interact_pos(),
			i.pointer.primary_pressed(),
			i.pointer.primary_released(),
			i.pointer.primary_down(),
			i.key_pressed(Key::Escape) || i.pointer.secondary_pressed() || !i.focused,
			i.key_down(Key::Space),
		)
	});
	let cancel = blocked || cancel || panel.playing || space_down;
	let prev_drag = editor::take_state::<Drag>(ui, id);
	let mut drag = if cancel {
		if let Some(active) = prev_drag {
			cx.commands.push(
				AnimationMessage::CancelPoseGesture {
					document_id: doc,
					gesture_id: active.gesture_id,
				}
				.into(),
			);
		}
		None
	} else {
		prev_drag
	};
	let pos = pos.filter(|p| viewport.contains(*p) && !editor::last_frame(ui.ctx(), |last| last.in_floating_menu(*p)));
	let mut delta = editor::take_state::<RigGizmoDelta>(ui, id).filter(|_| !cancel);
	if let Some((active, p)) = drag.as_ref().zip(pos).filter(|(drag, p)| drag.start.distance(*p) > 2.) {
		delta = Some(active.delta(p));
	}
	let mut params: super::super::Parameters = rig.parameters.iter().map(|(name, p)| (name.clone(), p.default_value())).collect();
	params.extend(placement.parameter_overrides.clone());
	let mut pose = Pose::sample(clip, &params, clamped_tick, None);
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

	// Schedule scene artwork independently of rig mesh count or static background layers.
	// Only block dragging while a preview compile is actively in flight (None); if compilation
	// returned Err (e.g. boneless/unclipped rig), still allow interactive handle posing.
	let scene_ready = if !panel.instances.is_empty() || !panel.clips.is_empty() {
		let rev = panel.document_revision.clone();
		match portfolio.scene_preview.player(doc, &rev) {
			Some(Ok(player)) => {
				if let Some(world) = artwork(ui, viewport, camera, player, id.with("art"), &path, clamped_tick, delta.as_ref(), background)
					&& let Some(world) = world
				{
					screen_space = camera * world;
				}
				if !panel.playing {
					onion_skin_layer(ui, viewport, camera, player, Id::unique(("pose-onion", doc, &rev)), clamped_tick, panel.timebase, &onion);
				}
				true
			}
			Some(Err(_)) => true,
			None => false,
		}
	} else {
		true
	};

	if panel.playing {
		clear_trial_record(ui, doc);
		let doc_snapshot = PoseUiSnapshot {
			document_id: Some(doc.0),
			revision: panel.document_revision.clone(),
			workspace: "Animation".into(),
			viewport_rect: Some(rect_array(viewport)),
			scene_ready,
			auto_key: guide::recording(ui, panel),
			auto_key_button_rect: None,
			trial_pose_active: false,
			trial_record_button_rect: None,
			trial_revert_button_rect: None,
			play_prompt_open: false,
			handles: Vec::new(),
		};
		ui.data_mut(|data| data.insert_temp(Id::unique(("pose-ui-snapshot", doc)), doc_snapshot.clone()));
		update_snapshot(|snap| {
			let auto_key_button_rect = snap.auto_key_button_rect;
			*snap = doc_snapshot;
			snap.auto_key_button_rect = auto_key_button_rect;
		});
		return;
	}

	let mut hitboxes = Vec::new();
	let hit = handles(ui, viewport, screen_space, rig, &pose, &params, selected, &mut hitboxes);
	let record = guide::recording(ui, panel);
	hint(ui, viewport, if record { "guide.record_hint" } else { "guide.pose_hint" }, "guide.pose_short");

	let can_interact = !cancel && scene_ready && panel.authoring_header().is_some();
	if can_interact {
		if let (Some(p), Some((to_local, initial))) = (pos, hit)
			&& to_local.is_finite()
		{
			ui.ctx().set_cursor_icon(CursorIcon::Grab);
			if pressed {
				// Starting a new handle drag clears any prior trial pose on this frame.
				delta = None;
				let gesture_id = next_gesture_id();
				let started = Drag {
					gesture_id,
					start: p,
					to_local,
					initial,
					record,
				};
				cx.commands.push(
					AnimationMessage::BeginPoseGesture {
						document_id: doc,
						gesture_id,
						instance_path: path.clone(),
						clip_id: clip.clip_id,
						tick: frame_tick as u32,
						handle: started.handle(),
					}
					.into(),
				);
				drag = Some(started);
			}
		} else if pressed && pos.is_some() && drag.is_none() {
			// Empty canvas click only deselects / clears transient highlight; never leaks to drawing tools.
			selected = None;
			let _ = selected;
		}
	}

	let mut kept_trial_delta = None;
	if let Some(active) = drag {
		if released {
			let commit = if pos.is_some()
				&& let Some(delta_val) = delta.clone()
			{
				if active.record
					&& record && let Some(transaction) = panel.authoring_header()
				{
					Some(Box::new(RigGizmoCommit {
						transaction,
						instance_path: path.clone(),
						clip_id: clip.clip_id,
						tick: frame_tick as u32,
						delta: delta_val,
						record_keyframe: true,
					}))
				} else {
					kept_trial_delta = Some(delta_val);
					None
				}
			} else {
				None
			};
			cx.commands.push(
				AnimationMessage::EndPoseGesture {
					document_id: doc,
					gesture_id: active.gesture_id,
					commit,
					create_clip: panel.active_clip.is_none(),
					clip_name: clip.name.clone(),
				}
				.into(),
			);
		} else if down {
			keep_mounted(
				ui,
				id.with(("gesture-guard", active.gesture_id)),
				GestureGuard {
					document_id: doc,
					gesture_id: active.gesture_id,
				},
			);
			editor::keep_state(ui, id, active);
			if let Some(d) = delta {
				editor::keep_state(ui, id, d);
			}
		} else {
			cx.commands.push(
				AnimationMessage::CancelPoseGesture {
					document_id: doc,
					gesture_id: active.gesture_id,
				}
				.into(),
			);
		}
	} else if let Some(d) = delta {
		kept_trial_delta = Some(d);
	}

	// Render trial pose action bar and pending play confirmation prompt when Auto-Key is off
	// and a lossless trial pose exists on this frame.
	let mut trial_pose_active = false;
	let mut trial_record_button_rect = None;
	let mut trial_revert_button_rect = None;
	let mut play_prompt_open = false;
	if let Some(trial_delta) = kept_trial_delta {
		if let Some(transaction) = panel.authoring_header() {
			let trial_record = TrialPoseRecord {
				revision: panel.document_revision.clone(),
				tick,
				commit: RigGizmoCommit {
					transaction,
					instance_path: path,
					clip_id: clip.clip_id,
					tick: frame_tick as u32,
					delta: trial_delta.clone(),
					record_keyframe: true,
				},
				create_clip: panel.active_clip.is_none(),
				clip_name: clip.name.clone(),
			};
			store_trial_record(ui, doc, trial_record.clone());
			play_prompt_open = ui.data(|data| data.get_temp::<PendingPlayPrompt>(play_prompt_key(doc))).is_some();
			let prompt_action = show_play_prompt(ui, viewport, doc, &trial_record, cx.commands);
			let (bar_action, rec_rect, rev_rect) = if prompt_action.is_none() {
				trial_pose_bar(ui, viewport, doc, &trial_record, cx.commands)
			} else {
				(None, None, None)
			};
			if prompt_action.is_some() || bar_action.is_some() {
				clear_trial_record(ui, doc);
				play_prompt_open = false;
			} else {
				trial_pose_active = true;
				trial_record_button_rect = rec_rect;
				trial_revert_button_rect = rev_rect;
				editor::keep_state(ui, id, trial_delta);
			}
		} else {
			editor::keep_state(ui, id, trial_delta);
		}
	} else {
		clear_trial_record(ui, doc);
	}
	let doc_snapshot = PoseUiSnapshot {
		document_id: Some(doc.0),
		revision: panel.document_revision.clone(),
		workspace: "Animation".into(),
		viewport_rect: Some(rect_array(viewport)),
		scene_ready,
		auto_key: record,
		auto_key_button_rect: None,
		trial_pose_active,
		trial_record_button_rect,
		trial_revert_button_rect,
		play_prompt_open,
		handles: hitboxes,
	};
	ui.data_mut(|data| data.insert_temp(Id::unique(("pose-ui-snapshot", doc)), doc_snapshot.clone()));
	update_snapshot(|snap| {
		let auto_key_button_rect = snap.auto_key_button_rect;
		*snap = doc_snapshot;
		snap.auto_key_button_rect = auto_key_button_rect;
	});
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::stores::Stores;
	use egui::{Event, PointerButton, RawInput};
	use graphite_editor::messages::frontend::utility_types::DocumentInfo;
	use graphite_editor::messages::portfolio::workspace::DesktopWorkspace;

	fn setup_arm_stores(doc: DocumentId) -> Stores {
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
		let animation = serde_json::from_value(serde_json::json!({
			"version": 1,
			"ticksPerSecond": 24000,
			"fps": { "p": 24, "q": 1 },
			"definitions": {
				"1": {
					"name": "Arm",
					"origin": [0, 0],
					"rig": {
						"joints": [
							{ "id": "shoulder", "rest": { "translation": [100, 150] } },
							{ "id": "elbow", "parent": "shoulder", "rest": { "translation": [50, 0] } },
							{ "id": "wrist", "parent": "elbow", "rest": { "translation": [50, 0] } }
						],
						"parameters": {
							"X": { "type": "scalar", "default": 200 },
							"Y": { "type": "scalar", "default": 150 }
						},
						"twoBoneIk": [{
							"root": "shoulder",
							"mid": "elbow",
							"tip": "wrist",
							"clockwise": true,
							"weight": 0,
							"target": { "x": "X", "y": "Y" }
						}]
					}
				}
			},
			"clips": {},
			"instances": { "1": { "definitionId": 1, "transform": {} } }
		}))
		.unwrap();
		let panel = AnimationPanelState::new(doc, "revision".into(), &animation, false, None, None);
		stores.portfolio.animation_panels.insert(doc, Box::new(panel));
		stores.portfolio.scene_preview.set_settled_for_test(doc, "revision".into());
		stores
	}

	#[test]
	fn drags_register_versioned_gesture_preview_without_writing_then_key_once_on_release() {
		let ctx = egui::Context::default();
		let doc = DocumentId(9);
		let mut stores = setup_arm_stores(doc);
		let run_pass = |stores: &mut Stores, events| {
			let mut commands = vec![];
			let mut output = ctx.run_ui(RawInput { events, ..Default::default() }, |ui| {
				let mut cx = Cx {
					stores,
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
			let begun = run_pass(&mut stores, vec![press(start, true)]);
			let [Message::Animation(AnimationMessage::BeginPoseGesture { document_id, gesture_id, .. })] = begun.as_slice() else {
				panic!("expected BeginPoseGesture, got {begun:?}");
			};
			assert_eq!(*document_id, doc);
			let started_id = *gesture_id;
			assert!(run_pass(&mut stores, vec![Event::PointerMoved(end)]).is_empty());
			let commands = run_pass(&mut stores, vec![press(end, false)]);
			let [
				Message::Animation(AnimationMessage::EndPoseGesture {
					document_id,
					gesture_id,
					commit,
					create_clip,
					..
				}),
			] = commands.as_slice()
			else {
				panic!("expected EndPoseGesture, got {commands:?}");
			};
			assert_eq!((*document_id, *gesture_id, *create_clip), (doc, started_id, true));
			if !record {
				assert!(commit.is_none(), "Auto-Key OFF must not commit on drag release");
				assert!(has_unrecorded_trial_pose(&ctx, doc, &stores.portfolio.animation_panels[&doc], 7100));
				// Requesting play while an unrecorded trial pose exists prompts instead of toggling playback immediately.
				let mut play_cmds = vec![];
				request_play(&ctx, &stores.portfolio.animation_panels[&doc], 7100, &mut play_cmds);
				assert!(play_cmds.is_empty(), "play must wait for user choice when trial pose is unrecorded");
				// Clear trial pose by cancelling with Escape.
				assert!(
					run_pass(
						&mut stores,
						vec![Event::Key {
							key: Key::Escape,
							physical_key: None,
							pressed: true,
							repeat: false,
							modifiers: Default::default(),
						}]
					)
					.is_empty()
				);
				assert!(!has_unrecorded_trial_pose(&ctx, doc, &stores.portfolio.animation_panels[&doc], 7100));
				continue;
			}
			let commit = commit.as_ref().expect("Auto-Key ON must commit once inside EndPoseGesture");
			assert_eq!(commit.tick, 7000);
			assert_eq!(commit.transaction.revision, "revision");
			assert_eq!(matches!(commit.delta, RigGizmoDelta::TwoBoneIkTarget { .. }), ik);
			assert!(run_pass(&mut stores, vec![]).is_empty());
		}
	}

	#[test]
	fn trial_pose_bar_and_play_prompt_commit_or_revert_cleanly_and_empty_click_is_noop() {
		let ctx = egui::Context::default();
		let doc = DocumentId(12);
		let mut stores = setup_arm_stores(doc);
		let viewport = Rect::from_min_size(Pos2::ZERO, vec2(520., 340.));
		let run_pass = |stores: &mut Stores, events: Vec<Event>| {
			let mut commands = vec![];
			let mut output = ctx.run_ui(
				RawInput {
					screen_rect: Some(viewport),
					events,
					..Default::default()
				},
				|ui| {
					let mut cx = Cx {
						stores,
						commands: &mut commands,
					};
					canvas(ui, &mut cx, viewport, DAffine2::IDENTITY, doc, 7100);
				},
			);
			output.textures_delta.clear();
			commands
		};
		let ctx_snapshot = || ctx.data(|d| d.get_temp::<PoseUiSnapshot>(Id::unique(("pose-ui-snapshot", doc)))).unwrap_or_default();
		let click = |pos: Pos2| {
			vec![
				Event::PointerMoved(pos),
				Event::PointerButton {
					pos,
					button: PointerButton::Primary,
					pressed: true,
					modifiers: Default::default(),
				},
			]
		};
		let release = |pos: Pos2| {
			vec![Event::PointerButton {
				pos,
				button: PointerButton::Primary,
				pressed: false,
				modifiers: Default::default(),
			}]
		};

		// Auto-Key defaults OFF in Animation workspace.
		assert!(!ctx.data(|d| d.get_temp::<bool>(Id::unique(("auto-key", doc)))).unwrap_or(false));

		// Clicking empty canvas emits 0 commands and never starts a gesture or drawing.
		assert!(run_pass(&mut stores, click(pos2(30., 30.))).is_empty());
		assert!(run_pass(&mut stores, release(pos2(30., 30.))).is_empty());
		assert!(!has_unrecorded_trial_pose(&ctx, doc, &stores.portfolio.animation_panels[&doc], 7100));

		// Helper: create a lossless trial pose by dragging the IK handle with Auto-Key OFF.
		let create_trial_pose = |stores: &mut Stores| {
			let start = pos2(218., 129.);
			let end = pos2(204., 154.);
			let begun = run_pass(stores, click(start));
			assert!(matches!(begun.as_slice(), [Message::Animation(AnimationMessage::BeginPoseGesture { .. })]));
			assert!(run_pass(stores, vec![Event::PointerMoved(end)]).is_empty());
			let ended = run_pass(stores, release(end));
			assert!(matches!(ended.as_slice(), [Message::Animation(AnimationMessage::EndPoseGesture { commit: None, .. })]));
			let _ = run_pass(stores, vec![]);
			let snap = ctx_snapshot();
			assert!(snap.trial_pose_active);
			snap
		};

		// 1) Clicking "Record Pose" on the floating trial bar emits 1 AutoKey and clears the trial pose.
		let snap = create_trial_pose(&mut stores);
		let rec_rect = snap.trial_record_button_rect.expect("record button rect");
		let rec_center = pos2((rec_rect[0] + rec_rect[2]) * 0.5, (rec_rect[1] + rec_rect[3]) * 0.5);
		let _ = run_pass(&mut stores, click(rec_center));
		let rec_cmds = run_pass(&mut stores, release(rec_center));
		assert!(
			matches!(rec_cmds.as_slice(), [Message::Animation(AnimationMessage::AutoKey { .. })]),
			"expected single AutoKey command, got {rec_cmds:?}"
		);
		assert!(!has_unrecorded_trial_pose(&ctx, doc, &stores.portfolio.animation_panels[&doc], 7100));

		// 2) Clicking "Revert" discards the trial pose with 0 document writes.
		let snap = create_trial_pose(&mut stores);
		let rev_rect = snap.trial_revert_button_rect.expect("revert button rect");
		let rev_center = pos2((rev_rect[0] + rev_rect[2]) * 0.5, (rev_rect[1] + rev_rect[3]) * 0.5);
		let _ = run_pass(&mut stores, click(rev_center));
		let rev_cmds = run_pass(&mut stores, release(rev_center));
		assert!(rev_cmds.is_empty(), "Revert must produce 0 commands, got {rev_cmds:?}");
		assert!(!has_unrecorded_trial_pose(&ctx, doc, &stores.portfolio.animation_panels[&doc], 7100));

		// 3) Requesting play with an unrecorded trial pose opens the play confirmation prompt instead of playing immediately.
		let _ = create_trial_pose(&mut stores);
		let mut play_cmds = vec![];
		request_play(&ctx, &stores.portfolio.animation_panels[&doc], 7100, &mut play_cmds);
		assert!(play_cmds.is_empty());
		let _ = run_pass(&mut stores, vec![]);
		assert!(ctx_snapshot().play_prompt_open, "play prompt must be shown when unrecorded trial pose exists");

		// 4) While playing, handles are suppressed (0 hitboxes) and clicks do nothing.
		stores.portfolio.animation_panels.get_mut(&doc).unwrap().playing = true;
		let _ = run_pass(&mut stores, vec![]);
		assert!(ctx_snapshot().handles.is_empty(), "handles must be hidden during playback");
	}
}
