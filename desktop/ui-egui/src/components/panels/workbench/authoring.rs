//! Shared definition editing. Pose controls remain instance-scoped in rig.rs.
pub(crate) mod guide;
pub(crate) mod pose;
mod viewport;
mod weights;
pub(crate) use viewport::canvas;

use super::{AnimationMessage, AnimationPanelState, Id, Message, Ui, WorkbenchIcon, controls, heading, tokens};
use crate::components::editor;
use crate::i18n::tr_key;
use egui::{ComboBox, DragValue};
use graph_craft::document::value::DAffine2;
use graphite_editor::messages::animation::contract::authoring::{
	AttachmentRef, AuthoringCommit, AuthoringEdit, DefinitionId, EditTransactionHeader, IkTarget, Joint, LocalTransform, RigEdit, SocketBinding, TwoBoneIk,
};
use graphite_editor::messages::animation::panel::{Parameter, RigPanelDetail};
use graphite_editor::messages::animation::view::SymbolEditPath;
use std::collections::BTreeMap;

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) enum Mode {
	#[default]
	Pose,
	Build,
	Rest,
	Skin,
	Place(Joint),
}

#[derive(Clone, Default)]
struct Tool {
	mode: Mode,
	selected: Option<String>,
}

pub(crate) fn current_rig_mode(ui: &Ui, panel: &AnimationPanelState) -> Option<Mode> {
	let (id, _, _) = target(panel)?;
	Some(editor::peek_state::<Tool>(ui, id).unwrap_or_default().mode)
}

pub(crate) fn set_rig_mode(ui: &Ui, panel: &AnimationPanelState, mode: Mode) {
	let Some((id, _, rig)) = target(panel) else { return };
	let mut tool = editor::peek_state::<Tool>(ui, id).unwrap_or_default();
	tool.mode = mode;
	if tool.selected.is_none() {
		tool.selected = rig.joints.iter().rev().find(|j| !rig.sockets.contains(&j.id)).map(|j| j.id.clone());
	}
	editor::keep_state(ui, id, tool);
}

fn target(panel: &AnimationPanelState) -> Option<(Id, DefinitionId, &RigPanelDetail)> {
	static EMPTY: std::sync::LazyLock<RigPanelDetail> = std::sync::LazyLock::new(RigPanelDetail::default);
	let (owner, rig) = panel.authoring_rig().or_else(|| panel.definitions.is_empty().then_some((DefinitionId(1), &*EMPTY)))?;
	Some((Id::unique(("rig-tool", panel.document_id, owner)), owner, rig))
}

fn submit(commands: &mut Vec<Message>, transaction: EditTransactionHeader, definition_id: DefinitionId, operation: RigEdit) {
	let commit = AuthoringCommit {
		transaction,
		edit: AuthoringEdit::Rig { definition_id, operation },
	};
	commands.push(AnimationMessage::CommitRig { commit: Box::new(commit) }.into());
}

fn rest_matrices(joints: &[Joint]) -> BTreeMap<String, DAffine2> {
	let mut world = BTreeMap::new();
	for joint in joints {
		let parent = joint.parent.as_ref().map_or(DAffine2::IDENTITY, |name| world[name]);
		world.insert(
			joint.id.clone(),
			parent * DAffine2::from_scale_angle_translation(joint.rest.scale.into(), joint.rest.rotation, joint.rest.translation.into()),
		);
	}
	world
}

fn unique_name(rig: &RigPanelDetail, prefix: &str) -> String {
	let taken = |id: &str| rig.joints.iter().any(|j| j.id == id);
	if !taken(prefix) {
		return prefix.into();
	}
	(2..).map(|i| format!("{prefix} {i}")).find(|name| !taken(name)).unwrap()
}

fn transform_fields(ui: &mut Ui, rest: &mut LocalTransform) {
	ui.horizontal_wrapped(|ui| {
		for (axis, label) in rest.translation.iter_mut().zip(["X", "Y"]).chain(rest.scale.iter_mut().zip(["Sx", "Sy"])) {
			ui.add(DragValue::new(axis).speed(if label.starts_with('S') { 0.01 } else { 0.25 }).prefix(format!("{label} ")))
				.accessible_name(label);
		}
		let mut angle = rest.rotation.to_degrees();
		if ui.add(DragValue::new(&mut angle).speed(0.5).suffix("°")).accessible_name(tr_key(ui.ctx(), "rig.rotation")).changed() {
			rest.rotation = angle.to_radians();
		}
	});
}

fn button(ui: &mut Ui, key: &'static str) -> bool {
	controls::compact_button(ui, tr_key(ui.ctx(), key), false).clicked()
}

fn joint_fields(ui: &mut Ui, rig: &RigPanelDetail, joint: &Joint, draft: &mut Joint) -> Option<RigEdit> {
	let mut edit = None;
	let key = || joint.id.clone();
	ui.horizontal_wrapped(|ui| {
		ui.add(egui::TextEdit::singleline(&mut draft.id).desired_width(105.)).accessible_name(tr_key(ui.ctx(), "rig.name"));
		if button(ui, "rig.rename") {
			edit = Some(RigEdit::RenameJoint { joint: key(), name: draft.id.clone() });
		}
	});
	ui.horizontal_wrapped(|ui| {
		ui.label(tr_key(ui.ctx(), "rig.parent"));
		ComboBox::from_id_salt("parent")
			.selected_text(draft.parent.as_deref().unwrap_or("—"))
			.show_ui(ui, |ui| {
				ui.selectable_value(&mut draft.parent, None, "—");
				for j in rig.joints.iter().filter(|j| j.id != joint.id && !rig.sockets.contains(&j.id)) {
					ui.selectable_value(&mut draft.parent, Some(j.id.clone()), &j.id);
				}
			})
			.response
			.accessible_name(tr_key(ui.ctx(), "rig.parent"));
		if button(ui, "rig.connect") {
			edit = Some(RigEdit::ConnectJoint {
				joint: key(),
				parent: draft.parent.clone(),
			});
		}
	});
	transform_fields(ui, &mut draft.rest);
	ui.horizontal_wrapped(|ui| {
		if button(ui, "rig.set_rest") {
			edit = Some(RigEdit::SetRestPose { joint: key(), rest: draft.rest });
		}
		if button(ui, "rig.remove") {
			edit = Some(RigEdit::DeleteJoint { joint: key() });
		}
	});
	edit
}

// The effector uniquely determines the two consecutive parent links.
fn chain(rig: &RigPanelDetail, tip: &str) -> Option<(String, String)> {
	let parent = |id: &str| rig.joints.iter().find(|j| j.id == id)?.parent.clone();
	let mid = parent(tip)?;
	Some((parent(&mid)?, mid))
}

fn ik_fields(ui: &mut Ui, id: Id, rig: &RigPanelDetail, joint: &Joint) -> Option<RigEdit> {
	heading(ui, WorkbenchIcon::Keyframe, tr_key(ui.ctx(), "rig.ik"));
	let Some((root, mid)) = chain(rig, &joint.id) else {
		ui.label(tr_key(ui.ctx(), "rig.ik_hint"));
		return None;
	};
	let existing = rig.ik.iter().find(|ik| ik.tip == joint.id);
	let (mut ik, mut target) = editor::take_state::<(TwoBoneIk, [f64; 2])>(ui, id).unwrap_or_else(|| {
		if let Some(ik) = existing {
			let scalar = |axis: &str| match rig.parameters.get(axis) {
				Some(Parameter::Scalar { default, .. }) => *default,
				_ => 0.,
			};
			return (ik.clone(), [scalar(&ik.target.x), scalar(&ik.target.y)]);
		}
		let target = rest_matrices(&rig.joints)[&joint.id].translation.to_array();
		let axis = |suffix| (1..).map(|i| format!("ik_{}_{}_{}", joint.id, i, suffix)).find(|key| !rig.parameters.contains_key(key)).unwrap();
		(
			TwoBoneIk {
				root,
				mid,
				tip: joint.id.clone(),
				target: IkTarget { x: axis("x"), y: axis("y") },
				weight: 1.,
				clockwise: true,
			},
			target,
		)
	});
	if existing.is_some() {
		ComboBox::from_id_salt("ik-tip")
			.selected_text(&ik.tip)
			.show_ui(ui, |ui| {
				for tip in rig.joints.iter().filter(|j| !rig.sockets.contains(&j.id)) {
					if let Some((root, mid)) = chain(rig, &tip.id)
						&& ui.selectable_value(&mut ik.tip, tip.id.clone(), &tip.id).changed()
					{
						ik.root = root;
						ik.mid = mid;
						target = rest_matrices(&rig.joints)[&tip.id].translation.to_array();
					}
				}
			})
			.response
			.accessible_name(tr_key(ui.ctx(), "rig.tip"));
	}
	ui.label(format!("{} → {} → {}", ik.root, ik.mid, ik.tip));
	ui.horizontal_wrapped(|ui| {
		for ((value, name), axis) in target.iter_mut().zip([&ik.target.x, &ik.target.y]).zip(["X ", "Y "]) {
			ui.add(DragValue::new(value).speed(0.25).prefix(axis)).accessible_name(name).on_hover_text(name);
		}
		ui.checkbox(&mut ik.clockwise, tr_key(ui.ctx(), "rig.cw"));
		ui.add(DragValue::new(&mut ik.weight).range(0.0..=1.).speed(0.01).prefix("w "))
			.accessible_name(tr_key(ui.ctx(), "rig.weight"));
	});
	editor::keep_state(ui, id, (ik.clone(), target));
	ui.horizontal_wrapped(|ui| {
		if let Some(existing) = existing {
			let tip = existing.tip.clone();
			if button(ui, "rig.edit_ik") {
				return Some(RigEdit::EditIk { tip, chain: ik, target_local: target });
			}
			if button(ui, "rig.remove_ik") {
				return Some(RigEdit::DeleteIk { tip });
			}
		} else if button(ui, "rig.add_ik") {
			return Some(RigEdit::CreateIk { chain: ik, target_local: target });
		}
		None
	})
	.inner
}

fn socket_fields(ui: &mut Ui, id: Id, rig: &RigPanelDetail, joint: &Joint, tool: &mut Tool) -> Option<RigEdit> {
	heading(ui, WorkbenchIcon::Symbol, tr_key(ui.ctx(), "rig.socket"));
	let default = || SocketBinding::Transform {
		joint: joint.id.clone(),
		local: LocalTransform::default(),
	};
	let (mut name, mut binding, mut editing) = editor::take_state::<(String, SocketBinding, bool)>(ui, id).unwrap_or_else(|| (unique_name(rig, "tip"), default(), false));
	let mut edit = None;
	ui.horizontal_wrapped(|ui| {
		if controls::compact_button(ui, "+", !editing).clicked() {
			name = unique_name(rig, "tip");
			binding = default();
			editing = false;
		}
		for (key, existing) in &rig.socket_bindings {
			if controls::compact_button(ui, key, editing && *key == name).clicked() {
				name = key.clone();
				binding = existing.clone();
				editing = true;
			}
		}
	});
	if !editing {
		ui.add(egui::TextEdit::singleline(&mut name).desired_width(130.)).accessible_name(tr_key(ui.ctx(), "rig.socket_name"));
	}
	let valid_name = !name.trim().is_empty() && name.trim() == name && !name.chars().any(char::is_control) && !rig.joints.iter().any(|j| j.id == name);
	if !editing && !valid_name {
		ui.colored_label(tokens::WARNING, tr_key(ui.ctx(), "rig.unique_name"));
	}
	let drawings = || {
		rig.slots.iter().flat_map(|slot| {
			slot.attachments.iter().filter(|(_, layer)| layer.is_some()).map(|(key, _)| AttachmentRef {
				slot: slot.slot.clone(),
				attachment: key.clone(),
			})
		})
	};
	ui.horizontal_wrapped(|ui| {
		let surface = matches!(binding, SocketBinding::Surface { .. });
		if controls::compact_button(ui, tr_key(ui.ctx(), "rig.transform"), !surface).clicked() {
			binding = default();
		}
		let first = drawings().next();
		if ui
			.add_enabled_ui(first.is_some(), |ui| controls::compact_button(ui, tr_key(ui.ctx(), "rig.surface"), surface))
			.inner
			.on_disabled_hover_text(tr_key(ui.ctx(), "rig.surface_hint"))
			.clicked()
			&& let Some(first) = first
		{
			binding = SocketBinding::Surface {
				binding: first,
				path: 0,
				contour: 0,
				segment: 0,
				t: 0.5,
			};
		}
	});
	match &mut binding {
		SocketBinding::Transform { joint: parent, local } => {
			ComboBox::from_id_salt("socket-joint")
				.selected_text(&*parent)
				.show_ui(ui, |ui| {
					for j in rig.joints.iter().filter(|j| !rig.sockets.contains(&j.id)) {
						ui.selectable_value(parent, j.id.clone(), &j.id);
					}
				})
				.response
				.accessible_name(tr_key(ui.ctx(), "rig.parent"));
			transform_fields(ui, local);
			if !editing && ui.add_enabled_ui(valid_name, |ui| button(ui, "rig.place")).inner {
				tool.mode = Mode::Place(Joint {
					id: name.clone(),
					parent: Some(parent.clone()),
					rest: *local,
				});
				tool.selected = Some(parent.clone());
			}
		}
		SocketBinding::Surface {
			binding: drawing,
			contour,
			segment,
			t,
			..
		} => {
			ComboBox::from_id_salt("socket-art")
				.selected_text(format!("{} / {}", drawing.slot, drawing.attachment))
				.show_ui(ui, |ui| {
					for item in drawings() {
						let label = format!("{} / {}", item.slot, item.attachment);
						ui.selectable_value(drawing, item, label);
					}
				})
				.response
				.accessible_name(tr_key(ui.ctx(), "rig.surface"));
			ui.horizontal_wrapped(|ui| {
				for (value, key) in [(contour, "rig.contour"), (segment, "rig.segment")] {
					let label = tr_key(ui.ctx(), key);
					ui.add(DragValue::new(value).prefix(format!("{label} "))).accessible_name(label);
				}
				ui.add(DragValue::new(t).range(0.0..=1.).speed(0.01).prefix("t ")).accessible_name("t");
			});
		}
	}
	ui.horizontal_wrapped(|ui| {
		if editing {
			if button(ui, "rig.edit_socket") {
				edit = Some(RigEdit::EditSocket {
					name: name.clone(),
					binding: binding.clone(),
				});
			}
			if button(ui, "rig.remove_socket") {
				edit = Some(RigEdit::DeleteSocket { name: name.clone() });
			}
		} else if ui.add_enabled_ui(valid_name, |ui| button(ui, "rig.add_socket")).inner {
			edit = Some(RigEdit::CreateSocket {
				name: name.clone(),
				binding: binding.clone(),
			});
		}
	});
	editor::keep_state(ui, id, (name, binding, editing));
	edit
}

pub(super) fn show(ui: &mut Ui, panel: &AnimationPanelState, layer: Option<(u64, &str)>, commands: &mut Vec<Message>) -> bool {
	let Some((id, owner, rig)) = target(panel) else {
		for definition in &panel.definitions {
			if controls::compact_button(ui, &definition.name, false).clicked() {
				commands.push(
					AnimationMessage::EnterSymbolEdit {
						document_id: panel.document_id,
						path: SymbolEditPath {
							definition_id: definition.definition_id,
							instance_path: vec![],
						},
					}
					.into(),
				);
			}
		}
		return false;
	};
	let Some(lock) = panel.authoring_header() else { return false };
	let mut tool = editor::peek_state::<Tool>(ui, id).unwrap_or_default();
	// The acknowledgement can arrive a frame after the release. Preserve the
	// requested selection until the corresponding panel snapshot arrives.
	ui.add_enabled_ui(!panel.playing, |ui| {
		ui.horizontal_wrapped(|ui| {
			for (mode, key) in [(Mode::Build, "rig.build"), (Mode::Rest, "rig.rest"), (Mode::Skin, "skin.mode"), (Mode::Pose, "rig.pose")] {
				if controls::compact_button(ui, tr_key(ui.ctx(), key), tool.mode == mode).clicked() {
					tool.mode = mode;
					if tool.selected.is_none() {
						tool.selected = rig.joints.iter().rev().find(|j| !rig.sockets.contains(&j.id)).map(|j| j.id.clone());
					}
				}
			}
		});
		let help = match tool.mode {
			Mode::Pose => return,
			Mode::Build => "rig.build_help",
			Mode::Skin => "skin.help",
			Mode::Rest => "rig.rest_help",
			Mode::Place(_) => "rig.socket_help",
		};
		ui.label(tr_key(ui.ctx(), help));
		if panel.definitions.iter().any(|d| d.definition_id == owner && d.instance_count > 1) {
			ui.colored_label(tokens::WARNING, tr_key(ui.ctx(), "rig.shared"));
		}
		if tool.mode == Mode::Skin {
			weights::inspector(ui, id, panel, owner, rig, layer, commands);
			return;
		}
		controls::group(ui, tokens::SURFACE_PANEL, |ui| {
			if button(ui, "rig.new_root") {
				tool.selected = None;
				tool.mode = Mode::Build;
			}
			for joint in rig.joints.iter().filter(|j| !rig.sockets.contains(&j.id)) {
				if controls::list_row(
					ui,
					WorkbenchIcon::Rig,
					&joint.id,
					joint.parent.as_deref().unwrap_or("—"),
					tool.selected.as_ref() == Some(&joint.id),
					tokens::ACCENT_PRIMARY,
				)
				.clicked()
				{
					tool.selected = Some(joint.id.clone());
				}
			}
		});
		let Some(joint) = rig.joints.iter().find(|j| tool.selected.as_ref() == Some(&j.id)) else { return };
		let draft_id = id.with((&joint.id, &lock.revision));
		let mut draft = editor::take_state::<Joint>(ui, draft_id).unwrap_or_else(|| joint.clone());
		let mut edit = None;
		controls::group(ui, tokens::SURFACE_HEADER, |ui| edit = joint_fields(ui, rig, joint, &mut draft));
		editor::keep_state(ui, draft_id, draft);
		controls::group(ui, tokens::SURFACE_PANEL, |ui| edit = ik_fields(ui, draft_id.with("ik"), rig, joint).or(edit.take()));
		controls::group(ui, tokens::SURFACE_HEADER, |ui| {
			edit = socket_fields(ui, draft_id.with("socket"), rig, joint, &mut tool).or(edit.take())
		});
		if let Some(edit) = edit {
			if let RigEdit::RenameJoint { name, .. } = &edit {
				tool.selected = Some(name.clone());
			}
			submit(commands, lock, owner, edit);
		}
	});
	editor::frame(ui.ctx(), |frame| frame.text_field_focused |= ui.ctx().text_edit_focused());
	let editing = tool.mode != Mode::Pose;
	editor::keep_state(ui, id, tool);
	editing
}
