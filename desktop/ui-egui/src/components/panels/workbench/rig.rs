use super::preview::{Pose, scalar};
use super::{Inspector, Message, Ui, WorkbenchIcon, controls, heading, tokens};
use crate::components::editor::{Cx, Unmount, keep_mounted};
use egui::{DragValue, Id};
use graphite_editor::messages::animation::AnimationMessage;
use graphite_editor::messages::animation::contract::{EditTransactionHeader, RigGizmoCommit, RigGizmoDelta, RigGizmoHandle, RigGizmoMessage};
use graphite_editor::messages::animation::panel::{Parameter, ParameterValue};
use graphite_editor::messages::portfolio::document::overlays::utility_types::OverlaysType;
use graphite_editor::messages::prelude::{DocumentId, DocumentMessage};
use std::collections::BTreeMap;

#[derive(Clone, Default)]
struct Selection {
	joint: String,
	tip: String,
	mesh: bool,
	weights: bool,
}

#[derive(Clone)]
struct Draft<T> {
	revision: String,
	tick: u64,
	value: T,
}

#[derive(Clone)]
struct IkTarget {
	target: [f64; 2],
	weight: f64,
	clockwise: bool,
}

#[derive(Clone)]
struct Highlight(DocumentId);

impl Unmount for Highlight {
	fn unmount(self, _: &Ui, cx: &mut Cx, _: Id) {
		cx.commands.push(AnimationMessage::SetRigGizmoHover { document_id: self.0, target: None }.into());
	}
}

fn commit(inspector: &Inspector, commands: &mut Vec<Message>, delta: RigGizmoDelta) {
	let message = RigGizmoMessage::Commit(RigGizmoCommit {
		transaction: EditTransactionHeader {
			document_id: inspector.panel.document_id.0.to_string(),
			revision: inspector.panel.document_revision.clone(),
			request_id: None,
		},
		instance_path: inspector.path.clone(),
		clip_id: inspector.clip.clip_id,
		tick: inspector.view.tick as u32,
		delta,
		record_keyframe: true,
	});
	commands.push(AnimationMessage::RigGizmo { message }.into());
}

pub(super) fn show(ui: &mut Ui, inspector: &Inspector, commands: &mut Vec<Message>) {
	let tr = |key| inspector.tr(key);
	let clip = inspector.clip;
	let rig = &clip.rig;
	let id = inspector.id;
	let doc = inspector.panel.document_id;
	let tick = inspector.view.tick;
	let mut selection = ui.data(|data| data.get_temp::<Selection>(id)).unwrap_or_default();
	if !rig.joints.iter().any(|j| j.id == selection.joint) {
		selection.joint = rig.joints.first().map(|j| j.id.clone()).unwrap_or_default();
	}
	let mut highlight = None;
	controls::group(ui, tokens::SURFACE_PANEL, |ui| {
		ui.horizontal_wrapped(|ui| {
			heading(ui, WorkbenchIcon::Rig, tr("rig.hierarchy"));
			for (key, visible) in [("rig.show", true), ("rig.hide", false)] {
				if controls::compact_button(ui, tr(key), false).clicked() {
					commands.push(
						DocumentMessage::SetOverlaysVisibility {
							visible,
							overlays_type: Some(OverlaysType::AnimationRig),
						}
						.into(),
					);
				}
			}
		});
		if rig.joints.is_empty() {
			ui.label(tr("rig.none"));
		}
		let mut depths = BTreeMap::new();
		for joint in &rig.joints {
			let depth = joint.parent.as_ref().and_then(|p| depths.get(p)).map_or(0, |d| d + 1);
			depths.insert(&joint.id, depth);
			let socket = rig.sockets.contains(&joint.id);
			ui.horizontal(|ui| {
				ui.add_space(depth.min(5) as f32 * tokens::INDENT_STEP);
				let icon = if socket { WorkbenchIcon::Symbol } else { WorkbenchIcon::Rig };
				let badge = if socket { tr("rig.socket") } else { "" };
				let row = controls::list_row(ui, icon, &joint.id, badge, selection.joint == joint.id, tokens::ACCENT_PRIMARY);
				if row.clicked() {
					selection.joint = joint.id.clone();
					if rig.ik.iter().any(|ik| ik.tip == joint.id) {
						selection.tip = joint.id.clone();
					}
				}
				if !socket && (row.hovered() || row.clicked()) {
					highlight = Some(RigGizmoHandle::JointRotation { joint_id: joint.id.clone() });
				}
			});
		}
	});

	let mut live = super::scene::controls(ui, inspector, true);
	let mut params = inspector.parameters();
	params.extend(live.params.clone());
	let mut pose = Pose::sample(clip, &params, tick, live.skin.as_deref());
	let can_write = !inspector.path.is_empty() && !inspector.panel.playing && tick <= u64::from(clip.duration) && !inspector.panel.document_revision.is_empty();
	if !can_write && !rig.joints.is_empty() {
		ui.colored_label(tokens::WARNING, tr("rig.readonly"));
	}
	let joint = &selection.joint;
	let base_rotation = pose.local.get(joint).map_or(0., |t| t.rotation.to_degrees());
	let joint_id = id.with(("rotation", joint, base_rotation.to_bits()));
	let mut draft = ui
		.data(|data| data.get_temp::<Draft<f64>>(joint_id))
		.filter(|d| d.tick == tick && d.revision == inspector.panel.document_revision)
		.unwrap_or_else(|| Draft {
			revision: inspector.panel.document_revision.clone(),
			tick,
			value: base_rotation,
		});
	if let Some(transform) = pose.local.get_mut(joint)
		&& !rig.sockets.contains(joint)
	{
		controls::group(ui, tokens::SURFACE_HEADER, |ui| {
			ui.horizontal_wrapped(|ui| {
				ui.strong(joint);
				ui.add(DragValue::new(&mut draft.value).speed(0.5).suffix("°").fixed_decimals(2)).accessible_name(tr("rig.rotation"));
				if draft.value != base_rotation {
					transform.rotation = draft.value.to_radians();
					live.pose.rotations.insert(joint.clone(), transform.rotation);
				}
				if ui.add_enabled_ui(can_write, |ui| controls::compact_button(ui, tr("rig.key"), false)).inner.clicked() {
					commit(
						inspector,
						commands,
						RigGizmoDelta::JointRotation {
							joint_id: joint.clone(),
							rotation_radians: transform.rotation,
						},
					);
				}
			});
		});
	}
	ui.data_mut(|data| data.insert_temp(joint_id, draft));

	let mut override_ik = None;
	if !rig.ik.is_empty() {
		controls::group(ui, tokens::SURFACE_PANEL, |ui| {
			heading(ui, WorkbenchIcon::Keyframe, tr("rig.ik"));
			ui.horizontal_wrapped(|ui| {
				for ik in &rig.ik {
					let response = controls::compact_button(ui, &format!("{} → {} → {}", ik.root, ik.mid, ik.tip), selection.tip == ik.tip);
					if response.clicked() {
						selection.tip = ik.tip.clone();
					}
					if response.hovered() || response.clicked() {
						highlight = Some(RigGizmoHandle::TwoBoneIkTarget { tip_joint_id: ik.tip.clone() });
					}
				}
			});
			let ik = rig.ik.iter().find(|ik| ik.tip == selection.tip).unwrap_or(&rig.ik[0]);
			selection.tip = ik.tip.clone();
			let key = id.with(("target", &ik.tip));
			let mut draft = ui
				.data(|data| data.get_temp::<Draft<IkTarget>>(key))
				.filter(|d| d.tick == tick && d.revision == inspector.panel.document_revision)
				.unwrap_or_else(|| Draft {
					revision: inspector.panel.document_revision.clone(),
					tick,
					value: IkTarget {
						target: [scalar(&params, &ik.target.x), scalar(&params, &ik.target.y)],
						weight: ik.weight,
						clockwise: ik.clockwise,
					},
				});
			ui.horizontal_wrapped(|ui| {
				for (i, name) in [&ik.target.x, &ik.target.y].into_iter().enumerate() {
					let mut drag = DragValue::new(&mut draft.value.target[i]).speed(0.25).prefix(if i == 0 { "X " } else { "Y " }).fixed_decimals(2);
					if let Some(Parameter::Scalar { range: Some([lo, hi]), .. }) = rig.parameters.get(name) {
						drag = drag.range(*lo..=*hi);
					}
					ui.add(drag).accessible_name(name).on_hover_text(name);
					if draft.value.target[i] != scalar(&params, name) {
						let value = ParameterValue::Scalar(draft.value.target[i]);
						params.insert(name.clone(), value);
						live.params.insert(name.clone(), value);
					}
				}
				ui.label(tr("rig.weight"));
				ui.add(DragValue::new(&mut draft.value.weight).range(0.0..=1.).speed(0.01).fixed_decimals(2))
					.accessible_name(tr("rig.weight"));
			});
			ui.horizontal_wrapped(|ui| {
				ui.label(tr("rig.pole"));
				for (clockwise, key) in [(true, "rig.cw"), (false, "rig.ccw")] {
					if controls::compact_button(ui, tr(key), draft.value.clockwise == clockwise).clicked() {
						draft.value.clockwise = clockwise;
					}
				}
			});
			// The gizmo contract can write target and weight. Keep the alternate bend local.
			if draft.value.clockwise != ik.clockwise {
				ui.colored_label(tokens::WARNING, tr("rig.pole_preview"));
			}
			if ui
				.add_enabled_ui(can_write && draft.value.clockwise == ik.clockwise, |ui| controls::compact_button(ui, tr("rig.apply"), false))
				.inner
				.clicked()
			{
				commit(
					inspector,
					commands,
					RigGizmoDelta::TwoBoneIkTarget {
						tip_joint_id: ik.tip.clone(),
						target_local: draft.value.target,
						weight: Some(draft.value.weight),
					},
				);
			}
			if draft.value.clockwise != ik.clockwise {
				live.pose.ik_clockwise.insert(ik.tip.clone(), draft.value.clockwise);
			}
			if draft.value.weight != ik.weight {
				live.weights.insert(ik.tip.clone(), draft.value.weight);
			}
			override_ik = Some((ik.tip.as_str(), draft.value.clockwise, draft.value.weight));
			ui.data_mut(|data| data.insert_temp(key, draft));
		});
	}

	if !inspector.path.is_empty()
		&& let Some(handle) = highlight
	{
		let key = id.with("highlight");
		if ui.data(|data| data.get_temp::<RigGizmoHandle>(key)) != Some(handle.clone()) {
			commands.push(
				AnimationMessage::SetRigGizmoHover {
					document_id: doc,
					target: Some((inspector.path.clone(), handle.clone())),
				}
				.into(),
			);
		}
		ui.data_mut(|data| data.insert_temp(key, handle));
		keep_mounted(ui, key.with("mount"), Highlight(doc));
	} else {
		ui.data_mut(|data| data.remove::<RigGizmoHandle>(id.with("highlight")));
	}
	pose.solve(clip, &params, override_ik);
	controls::group(ui, tokens::SURFACE_HEADER, |ui| {
		ui.horizontal_wrapped(|ui| {
			heading(ui, WorkbenchIcon::Rig, tr("rig.preview"));
			ui.checkbox(&mut selection.mesh, tr("rig.mesh"));
			ui.checkbox(&mut selection.weights, tr("rig.weights"));
		});
		let rendered = super::scene::paint(ui, inspector, live, true, Some(&mut pose));
		if !rendered || selection.mesh || selection.weights {
			pose.paint(ui, clip, joint, selection.mesh, selection.weights);
		}
		if let Some(world) = pose.world.get(joint) {
			ui.horizontal_wrapped(|ui| {
				ui.label(joint);
				ui.monospace(format!("X {:.2}   Y {:.2}", world.translation.x, world.translation.y));
			});
		}
		for binding in &rig.meshes {
			let color = if pose.visible(binding) { tokens::TEXT_PRIMARY } else { tokens::TEXT_MUTED };
			ui.colored_label(color, format!("{} / {}", binding.slot, binding.attachment));
			if selection.mesh {
				if binding.vertices == 0 {
					ui.monospace(format!("{} {}", binding.points, tr("rig.points")));
				} else {
					ui.monospace(format!("{} {} · {} {}", binding.vertices, tr("rig.vertices"), binding.triangles, tr("rig.triangles")));
				}
			}
			if selection.weights {
				let weights = binding
					.sample
					.iter()
					.map(|(_, row)| row.iter().find(|w| binding.joints.get(w.joint as usize).is_some_and(|(id, _)| id == joint)).map_or(0., |w| w.weight));
				if binding.weight_strip && !binding.sample.is_empty() {
					let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), tokens::ROW_HEIGHT), egui::Sense::hover());
					let step = rect.width() / binding.sample.len() as f32;
					for (i, weight) in weights.clone().enumerate() {
						let bar = rect.with_min_x(rect.left() + step * i as f32).with_max_x(rect.left() + step * (i + 1) as f32);
						ui.painter().rect_filled(bar, 0., crate::theme::with_alpha(tokens::KEYFRAME, weight as f32));
					}
				}
				let max = weights.fold(0., f64::max);
				ui.monospace(format!("{} · {} {:.1}%", joint, tr("rig.peak"), max * 100.));
			}
		}
	});
	controls::group(ui, tokens::SURFACE_PANEL, |ui| {
		heading(ui, WorkbenchIcon::Symbol, tr("rig.slots"));
		for (slot, attachment) in &pose.slots {
			let visible = attachment.unwrap_or(tr("timeline.hidden"));
			ui.label(format!("{} · {} → {visible}", slot.slot, slot.joint.as_deref().unwrap_or("—")));
		}
		for child in &clip.children {
			if let Some(parent) = &child.joint {
				ui.label(format!("{parent} → {}", child.definition_name));
			}
		}
		for socket in &rig.sockets {
			if let Some(world) = pose.world.get(socket) {
				ui.monospace(format!("{socket}   {:.2}, {:.2}", world.translation.x, world.translation.y));
			}
		}
	});
	ui.data_mut(|data| data.insert_temp(id, selection));
}
