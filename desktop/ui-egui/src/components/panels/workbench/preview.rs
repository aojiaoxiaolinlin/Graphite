//! Editable rig drafts and mesh diagnostics. The scene sampler supplies the final placement transforms.
use super::{Parameters, tokens};
use egui::{Stroke, Ui, vec2};
use graph_craft::document::value::{DAffine2, DVec2};
use graphite_editor::messages::animation::panel::{Bone, ClipPanelDetail, LocalTransform, MeshSummary, ParameterValue, Property, SlotTrackDetail, Target, solve_two_bone};
use std::collections::BTreeMap;

pub(super) struct Pose<'a> {
	pub slots: Vec<(&'a SlotTrackDetail, Option<&'a str>)>,
	pub local: BTreeMap<String, LocalTransform>,
	pub world: BTreeMap<String, DAffine2>,
	pub outputs: Vec<(String, f64)>,
}

pub(super) fn scalar(params: &Parameters, name: &str) -> f64 {
	match params.get(name) {
		Some(ParameterValue::Scalar(value)) => *value,
		_ => 0.,
	}
}

impl<'a> Pose<'a> {
	pub fn sample(clip: &'a ClipPanelDetail, params: &Parameters, tick: u64, skin: Option<&str>) -> Self {
		let skin = skin.and_then(|name| clip.rig.skins.get(name));
		let visible_tick = (tick as f64).min(f64::from(clip.duration).next_down());
		let slots = clip
			.slots
			.iter()
			.map(|slot| {
				// As in the timeline sampler, an explicit blank exposure wins over a skin.
				let hidden = slot
					.exposures
					.iter()
					.any(|span| span.attachment.is_none() && (f64::from(span.start)..f64::from(span.end)).contains(&visible_tick));
				let attachment = if hidden {
					None
				} else {
					skin.and_then(|s| s.get(&slot.slot)).map(String::as_str).or_else(|| slot.active_attachment(visible_tick))
				};
				(slot, attachment)
			})
			.collect();
		let mut pose = Self {
			slots,
			local: clip.rig.joints.iter().map(|j| (j.id.clone(), j.rest)).collect(),
			world: BTreeMap::new(),
			outputs: Vec::new(),
		};
		let mut apply = |target: &Target, value: f64, driven: bool| {
			if let Target::Joint { joint, property } = target
				&& let Some(transform) = pose.local.get_mut(joint)
			{
				match property {
					Property::X => transform.translation[0] = value,
					Property::Y => transform.translation[1] = value,
					Property::ScaleX => transform.scale[0] = value,
					Property::ScaleY => transform.scale[1] = value,
					Property::Rotation => transform.rotation = value,
				}
			}
			if driven {
				let name = match target {
					Target::Joint { joint, .. } => joint.clone(),
					Target::Instance { instance, .. } => format!("#{}", instance.0),
					Target::Parameter { instance, name } => format!("#{} · {name}", instance.0),
					Target::Morph { slot, name } => format!("{slot} · {name}"),
				};
				pose.outputs.push((name, value));
			}
		};
		let scale = |name: &Option<String>| name.as_ref().map_or(1., |name| scalar(params, name));
		for curve in &clip.curves {
			apply(&curve.target, curve.evaluate(tick as f64) * scale(&curve.scale_by), curve.scale_by.is_some());
		}
		for (source, target, scale_by) in &clip.rig.parameter_channels {
			apply(target, scalar(params, source) * scale(scale_by), true);
		}
		pose
	}

	fn transforms(&mut self, clip: &ClipPanelDetail) {
		for joint in &clip.rig.joints {
			let parent = joint.parent.as_ref().and_then(|id| self.world.get(id)).copied().unwrap_or_default();
			let local = self.local[&joint.id];
			self.world.insert(
				joint.id.clone(),
				parent * DAffine2::from_scale_angle_translation(local.scale.into(), local.rotation, local.translation.into()),
			);
		}
	}

	pub fn solve(&mut self, clip: &ClipPanelDetail, params: &Parameters, override_ik: Option<(&str, bool, f64)>) {
		self.transforms(clip);
		for ik in &clip.rig.ik {
			let Some(root) = clip.rig.joints.iter().find(|j| j.id == ik.root) else { continue };
			let parent = root.parent.as_ref().and_then(|id| self.world.get(id)).copied().unwrap_or_default();
			let bone = |t: LocalTransform| Bone {
				translation: t.translation.into(),
				rotation: t.rotation,
				scale: t.scale.into(),
			};
			let target = DVec2::new(scalar(params, &ik.target.x), scalar(params, &ik.target.y));
			let (_, clockwise, weight) = override_ik.filter(|(tip, _, _)| *tip == ik.tip).unwrap_or((&ik.tip, ik.clockwise, ik.weight));
			let [a, b] = solve_two_bone(
				parent,
				bone(self.local[&ik.root]),
				bone(self.local[&ik.mid]),
				self.local[&ik.tip].translation.into(),
				target,
				clockwise,
				weight,
			);
			self.local.get_mut(&ik.root).unwrap().rotation = a;
			self.local.get_mut(&ik.mid).unwrap().rotation = b;
			self.transforms(clip);
		}
	}

	pub fn visible(&self, mesh: &MeshSummary) -> bool {
		self.slots.iter().any(|(slot, attachment)| slot.slot == mesh.slot && *attachment == Some(mesh.attachment.as_str()))
	}

	pub fn paint(&self, ui: &mut Ui, clip: &ClipPanelDetail, selected: &str, mesh: bool, weights: bool) {
		if self.world.is_empty() {
			return;
		}
		let mut samples = Vec::new();
		for binding in &clip.rig.meshes {
			if !mesh && !weights {
				break;
			}
			if binding.weight_strip || !self.visible(binding) {
				continue;
			}
			let points: Vec<_> = binding
				.sample
				.iter()
				.map(|(point, row)| {
					let mut position = DVec2::ZERO;
					let mut weight = 0.;
					for influence in row {
						let Some((joint, inverse)) = binding.joints.get(influence.joint as usize) else { continue };
						if let Some(transform) = self.world.get(joint) {
							position += influence.weight * (*transform * DAffine2::from_cols_array(inverse)).transform_point2((*point).into());
							if joint == selected {
								weight = influence.weight;
							}
						}
					}
					(if row.is_empty() { DVec2::from(*point) } else { position }, weight)
				})
				.collect();
			samples.push((binding, points));
		}
		let mut min = DVec2::splat(f64::INFINITY);
		let mut max = DVec2::splat(f64::NEG_INFINITY);
		for p in self.world.values().map(|m| m.translation).chain(samples.iter().flat_map(|(_, points)| points.iter().map(|p| p.0))) {
			min = min.min(p);
			max = max.max(p);
		}
		let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 112.), egui::Sense::hover());
		let painter = ui.painter().with_clip_rect(ui.clip_rect().intersect(rect));
		painter.rect_filled(rect, tokens::RADIUS_MD, tokens::SURFACE_INPUT);
		let scale = ((rect.width() - 24.) as f64 / (max.x - min.x).max(1.)).min(88. / (max.y - min.y).max(1.)).max(0.);
		let project = |p: DVec2| {
			let v = (p - (max + min) * 0.5) * scale;
			rect.center() + vec2(v.x as f32, v.y as f32)
		};
		for (binding, points) in samples {
			if mesh {
				if binding.vertices == 0 {
					// A procedural bend supplies an axis, without a triangulated mesh.
					painter.line(points.iter().map(|(point, _)| project(*point)).collect(), Stroke::new(1., tokens::TEXT_MUTED));
				}
				for face in &binding.faces {
					let [a, b, c] = face.map(|i| project(points[i as usize].0));
					painter.line(vec![a, b, c, a], Stroke::new(1., tokens::TEXT_MUTED));
				}
			}
			if weights {
				for (point, weight) in points {
					painter.circle_filled(project(point), 2. + 2. * weight as f32, if weight > 0. { tokens::KEYFRAME } else { tokens::TEXT_MUTED });
				}
			}
		}
		for joint in &clip.rig.joints {
			let Some(transform) = self.world.get(&joint.id) else { continue };
			let end = project(transform.translation);
			let color = if joint.id == selected { tokens::KEYFRAME } else { tokens::ACCENT_PRIMARY };
			if let Some(parent) = joint.parent.as_ref().and_then(|p| self.world.get(p)) {
				painter.line_segment([project(parent.translation), end], Stroke::new(2., color));
			}
			painter.circle_filled(end, 4., color);
		}
	}
}
