//! Live controls and a single cached inspector thumbnail, shared by both workspaces.
use super::{Inspector, Parameters, Ui, WorkbenchIcon, controls, heading, tokens};
use animation_asset::Value;
use animation_player::{LayerInput, Player, PoseOverrides, RigInputs};
use egui::{DragValue, Id, TextureHandle, vec2};
use graphite_animation_export::preview::Scene;
use graphite_editor::messages::animation::panel::{Parameter, ParameterValue};
use std::collections::BTreeMap;
use std::sync::Arc;

#[derive(Clone, Default, PartialEq)]
pub(super) struct Live {
	pub params: Parameters,
	pub skin: Option<String>,
	pub pose: PoseOverrides,
	pub weights: BTreeMap<String, f64>,
	layers: BTreeMap<String, (f64, bool)>,
}

pub(super) fn controls(ui: &mut Ui, inspector: &Inspector, rigging: bool) -> Live {
	let tr = |key| inspector.tr(key);
	let clip = inspector.clip;
	let id = inspector.id.with("runtime");
	let mut preview = ui.data(|data| data.get_temp::<Live>(id)).unwrap_or_default();
	let params = inspector.parameters();
	preview.params.retain(|name, value| clip.rig.parameters.get(name).is_some_and(|p| p.accepts(*value)));
	preview.pose.ik_clockwise.retain(|tip, _| clip.rig.ik.iter().any(|ik| &ik.tip == tip));
	preview.skin = preview.skin.filter(|skin| clip.rig.skins.contains_key(skin));
	controls::group(ui, tokens::SURFACE_HEADER, |ui| {
		ui.horizontal_wrapped(|ui| {
			heading(ui, WorkbenchIcon::Play, tr("export.preview"));
			if controls::compact_button(ui, tr("export.reset"), false).clicked() {
				preview = Live::default();
			}
		});
		for (name, parameter) in &clip.rig.parameters {
			// IK targets in Rigging are already editable in the keyframe controls.
			if rigging && clip.rig.ik.iter().any(|ik| &ik.target.x == name || &ik.target.y == name) {
				continue;
			}
			ui.push_id(name, |ui| {
				let mut value = preview.params.get(name).copied().unwrap_or(params[name]);
				let changed = match (&mut value, parameter) {
					(ParameterValue::Scalar(v), Parameter::Scalar { range, .. }) => {
						ui.horizontal_wrapped(|ui| {
							ui.add_sized([ui.available_width().min(64.), tokens::ROW_HEIGHT], egui::Label::new(name).truncate()).on_hover_text(name);
							if let Some([start, end]) = range {
								ui.spacing_mut().slider_width = (ui.available_width() - 80.).clamp(48., 140.);
								let response = ui.add(egui::Slider::new(v, *start..=*end).show_value(false).max_decimals(3)).accessible_name(name);
								let number = ui.add(DragValue::new(v).range(*start..=*end).speed(0.01)).accessible_name(name);
								response.changed() || number.changed()
							} else {
								ui.add(DragValue::new(v).speed(0.05)).accessible_name(name).changed()
							}
						})
						.inner
					}
					(ParameterValue::Bool(v), _) => ui.checkbox(v, name).changed(),
					_ => false,
				};
				if changed {
					preview.params.insert(name.clone(), value);
				}
			});
		}
		if !clip.rig.skins.is_empty() {
			ui.horizontal_wrapped(|ui| {
				ui.label(tr("export.skin"));
				if controls::compact_button(ui, tr("export.base"), preview.skin.is_none()).clicked() {
					preview.skin = None;
				}
				for skin in clip.rig.skins.keys() {
					if controls::compact_button(ui, skin, preview.skin.as_ref() == Some(skin)).clicked() {
						preview.skin = Some(skin.clone());
					}
				}
			});
		}
		if !rigging {
			for ik in &clip.rig.ik {
				ui.horizontal_wrapped(|ui| {
					ui.label(format!("{} · {}", ik.tip, tr("rig.pole")));
					for (clockwise, key) in [(true, "rig.cw"), (false, "rig.ccw")] {
						let current = preview.pose.ik_clockwise.get(&ik.tip).copied().unwrap_or(ik.clockwise);
						if controls::compact_button(ui, tr(key), current == clockwise).clicked() {
							preview.pose.ik_clockwise.insert(ik.tip.clone(), clockwise);
						}
					}
				});
			}
		}
		let definition_id = clip.definition_id.0.to_string();
		if let Some(Ok(player)) = inspector.player
			&& let Some(definition) = player.asset().definitions.iter().find(|d| d.id == definition_id)
		{
			preview.layers.retain(|id, _| definition.rig.layers.iter().any(|layer| layer.id == *id));
			for layer in &definition.rig.layers {
				ui.horizontal_wrapped(|ui| {
					let mut current = preview.layers.get(&layer.id).copied().unwrap_or((layer.weight, false));
					ui.label(&layer.id);
					let weight = ui.add(DragValue::new(&mut current.0).speed(0.01).range(0.0..=1.).fixed_decimals(2)).accessible_name(&layer.id);
					let looping = ui.checkbox(&mut current.1, tr("scene.loop"));
					if weight.changed() || looping.changed() {
						preview.layers.insert(layer.id.clone(), current);
					}
				});
			}
		}
		if !clip.rig.parameters.is_empty() || !clip.rig.skins.is_empty() || !preview.layers.is_empty() {
			ui.colored_label(tokens::TEXT_MUTED, tr("export.preview_hint"));
		}
	});
	ui.data_mut(|data| data.insert_temp(id, preview.clone()));
	preview
}

#[derive(PartialEq)]
struct Key {
	inspector: Id,
	revision: String,
	tick: u64,
	whole_scene: bool,
	size: [u32; 2],
	live: Live,
}

struct Thumbnail {
	key: Key,
	texture: TextureHandle,
	view: [f64; 4],
	sockets: Vec<(String, [f64; 2])>,
	slots: Vec<String>,
	joints: BTreeMap<String, animation_player::DAffine2>,
	attachments: BTreeMap<String, String>,
}

impl Thumbnail {
	fn render(ui: &Ui, inspector: &Inspector, player: &Player, key: Key) -> graphite_animation_export::Result<Self> {
		let live = &key.live;
		let mut pose = live.pose.clone();
		for (name, value) in &live.params {
			pose.parameters.insert(
				name.clone(),
				match value {
					ParameterValue::Scalar(v) => Value::Scalar(*v),
					ParameterValue::Bool(v) => Value::Bool(*v),
				},
			);
		}
		let mut rig = RigInputs {
			skin: live.skin.clone(),
			ik_weights: live.weights.clone(),
			..Default::default()
		};
		for (id, &(weight, looping)) in &live.layers {
			rig.layers.insert(
				id.clone(),
				LayerInput {
					weight: Some(weight),
					looping,
					..Default::default()
				},
			);
		}
		let path = inspector.path.iter().map(|id| id.0.to_string()).collect::<Vec<_>>();
		let path = path.iter().map(String::as_str).collect::<Vec<_>>();
		let clip = if player.asset().root != "scene" {
			inspector.clip.clip_id.0.to_string()
		} else if !key.whole_scene && path.len() == 1 {
			format!("{}/{}", path[0], inspector.clip.clip_id.0)
		} else {
			"scene".into()
		};
		// A library selection has no edit path. Find a visible placement, honoring
		// the current clip, child activation windows and hidden layers.
		let (scene, selected_path) = if path.is_empty() && player.asset().root == "scene" {
			let target = inspector.clip.definition_id.0.to_string();
			let base = Scene::sample(player, &clip, key.tick, &[], &RigInputs::default(), PoseOverrides::default())?;
			let index = base.frame.poses().position(|pose| pose.definition == target);
			if let Some(index) = index {
				let placement = base.paths[index].clone();
				(Scene::sample(player, &clip, key.tick, &placement, &rig, pose)?, Some(placement))
			} else {
				// No live target at this tick. Keep displaying the other placements.
				(base, None)
			}
		} else {
			(Scene::sample(player, &clip, key.tick, &path, &rig, pose)?, Some(path))
		};
		let selected = selected_path.and_then(|path| scene.frame.pose(&path));
		let joints = inspector
			.clip
			.rig
			.joints
			.iter()
			.filter_map(|joint| Some((joint.id.clone(), selected?.transform(&joint.id)?.world)))
			.collect();
		let attachments = selected
			.into_iter()
			.flat_map(|p| p.slots())
			.filter_map(|slot| Some((slot.id.to_owned(), slot.attachment?.to_owned())))
			.collect();
		let [width, height] = key.size;
		let (view, pixmap) = scene.render(width, height)?;
		let image = egui::ColorImage::from_rgba_unmultiplied([width as usize, height as usize], &pixmap.take_demultiplied());
		let texture = ui.ctx().load_texture("scene-preview", image, egui::TextureOptions::LINEAR);
		let labels = scene
			.paths
			.iter()
			.map(|path| if path.is_empty() { String::new() } else { format!("#{} · ", path.join("/")) })
			.collect::<Vec<_>>();
		let sockets = scene.sockets.iter().map(|s| (format!("{}{}", labels[s.pose_index], s.id), s.position.to_array())).collect();
		let mut slots = Vec::new();
		for (label, pose) in labels.iter().zip(scene.frame.poses()) {
			for slot in pose.slots() {
				if let Some(name) = slot.attachment {
					slots.push(format!("{label}{} → {name}", slot.id));
				}
			}
		}
		Ok(Self {
			key,
			texture,
			view,
			sockets,
			slots,
			joints,
			attachments,
		})
	}
}

pub(super) fn paint(ui: &mut Ui, inspector: &Inspector, live: Live, whole_scene: bool, rig_pose: Option<&mut super::preview::Pose>) -> bool {
	let player = match inspector.player {
		Some(Ok(player)) => player,
		Some(Err(message)) => {
			ui.colored_label(tokens::WARNING, message);
			return false;
		}
		None => {
			ui.label(inspector.tr("scene.loading"));
			return false;
		}
	};
	let size = vec2(ui.available_width().max(1.), 160.);
	let pixels = size * ui.ctx().pixels_per_point();
	let key = Key {
		inspector: inspector.id,
		revision: inspector.panel.document_revision.clone(),
		tick: inspector.view.tick,
		whole_scene,
		size: [pixels.x.clamp(1., 1280.) as u32, pixels.y.clamp(1., 640.) as u32],
		live,
	};
	let cache = Id::unique("workbench-scene-texture");
	let thumbnail = match ui.data(|d| d.get_temp::<Arc<Thumbnail>>(cache)).filter(|image| image.key == key) {
		Some(image) => image,
		None => match Thumbnail::render(ui, inspector, player, key) {
			Ok(image) => {
				let image = Arc::new(image);
				ui.data_mut(|d| d.insert_temp(cache, image.clone()));
				image
			}
			Err(error) => {
				ui.colored_label(tokens::WARNING, error.to_string());
				return false;
			}
		},
	};
	// Keep the rig inspector's mesh, weights, coordinates and slot list in the
	// sampled placement space, including masked layers and inherited parameters.
	if let Some(pose) = rig_pose {
		pose.world.clone_from(&thumbnail.joints);
		for (slot, attachment) in &mut pose.slots {
			*attachment = thumbnail.attachments.get(&slot.slot).and_then(|name| slot.attachments.iter().find(|a| *a == name)).map(String::as_str);
		}
	}
	let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
	let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
	painter.rect_filled(rect, tokens::RADIUS_MD, tokens::SURFACE_INPUT);
	painter.image(thumbnail.texture.id(), rect, egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1., 1.)), egui::Color32::WHITE);
	let [left, top, w, h] = thumbnail.view;
	for (name, [x, y]) in &thumbnail.sockets {
		let point = rect.min + size * vec2(((x - left) / w) as f32, ((y - top) / h) as f32);
		painter.circle_filled(point, 4., tokens::SURFACE_INPUT);
		painter.circle_stroke(point, 3., egui::Stroke::new(1.5, tokens::KEYFRAME));
		ui.monospace(format!("{name}   {x:.2}, {y:.2}"));
	}
	if !thumbnail.slots.is_empty() {
		ui.collapsing(inspector.tr("scene.order"), |ui| {
			for slot in &thumbnail.slots {
				ui.label(slot);
			}
		});
	}
	true
}
