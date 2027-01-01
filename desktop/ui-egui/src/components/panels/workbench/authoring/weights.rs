//! The draft never leaves egui until a single release. The document keeps both
//! original point indices and independent fill-cache indices.
use super::*;
use egui::{Color32, Pos2, Rect, Stroke};
use graph_craft::document::value::DVec2;
use graphite_editor::messages::animation::contract::authoring::{Influence, SkinEdit, WeightPool, WeightRow};
use graphite_editor::messages::animation::panel::{SkinCanvas, SkinRequest};
use std::collections::BTreeSet;

#[derive(Clone)]
struct Settings {
	binding: AttachmentRef,
	make_default: bool,
	excluded: BTreeSet<String>,
	bone: String,
	pool: WeightPool,
	radius: f32,
	value: f64,
}

fn submit_skin(commands: &mut Vec<Message>, transaction: EditTransactionHeader, definition_id: DefinitionId, binding: AttachmentRef, operation: SkinEdit) {
	let commit = AuthoringCommit {
		transaction,
		edit: AuthoringEdit::Skin { definition_id, binding, operation },
	};
	commands.push(AnimationMessage::CommitRig { commit: Box::new(commit) }.into());
}

pub(super) fn inspector(ui: &mut Ui, id: Id, panel: &AnimationPanelState, owner: DefinitionId, rig: &RigPanelDetail, layer: Option<(u64, &str)>, commands: &mut Vec<Message>) {
	let id = id.with("skin");
	let tr_ctx = ui.ctx().clone();
	let tr = |key| tr_key(&tr_ctx, key);
	let mut settings = editor::take_state::<Settings>(ui, id).unwrap_or_else(|| {
		let slot = rig.slots.first();
		let attachment = slot.and_then(|s| s.default_attachment.as_ref().or_else(|| s.attachments.keys().next()));
		Settings {
			binding: AttachmentRef {
				slot: slot.map_or_else(|| tr("skin.slot").into(), |s| s.slot.clone()),
				attachment: attachment
					.cloned()
					.unwrap_or_else(|| layer.map(|(_, name)| name).filter(|s| !s.is_empty()).unwrap_or(tr("skin.attachment")).into()),
			},
			make_default: true,
			excluded: BTreeSet::new(),
			bone: String::new(),
			pool: WeightPool::ControlPoint,
			radius: 24.,
			value: 0.75,
		}
	});
	let mut operation = None;
	let binding = &mut settings.binding;
	controls::group(ui, tokens::SURFACE_HEADER, |ui| {
		ui.horizontal_wrapped(|ui| {
			for slot in &rig.slots {
				for attachment in slot.attachments.keys() {
					let label = format!("{} / {}", slot.slot, attachment);
					if controls::compact_button(ui, &label, binding.slot == slot.slot && binding.attachment == *attachment).clicked() {
						binding.slot.clone_from(&slot.slot);
						binding.attachment.clone_from(attachment);
					}
				}
			}
		});
		for (name, key) in [(&mut binding.slot, "skin.slot"), (&mut binding.attachment, "skin.attachment")] {
			ui.horizontal(|ui| {
				ui.label(tr(key));
				ui.add(egui::TextEdit::singleline(name).desired_width(ui.available_width())).accessible_name(tr(key));
			});
		}
		if panel.definitions.iter().any(|d| d.definition_id == owner && d.layer_id.is_none()) {
			ui.label(tr("skin.source"));
		}
		ui.checkbox(&mut settings.make_default, tr("skin.default"));
		let valid = [&binding.slot, &binding.attachment].iter().all(|s| !s.trim().is_empty() && s.trim() == s.as_str());
		ui.horizontal_wrapped(|ui| {
			if ui.add_enabled_ui(valid && layer.is_some(), |ui| button(ui, "skin.bind")).inner
				&& let Some((layer_id, _)) = layer
			{
				operation = Some(SkinEdit::BindLayer {
					layer_id,
					make_default: settings.make_default,
				});
			}
			ui.label(match layer {
				Some((id, "")) => format!("#{id}"),
				Some((_, name)) => name.into(),
				None => tr("skin.select").into(),
			});
		});
	});
	let bound = rig
		.slots
		.iter()
		.find(|s| s.slot == binding.slot)
		.and_then(|s| s.attachments.get(&binding.attachment))
		.is_some_and(Option::is_some);
	let mesh = rig.meshes.iter().find(|m| m.slot == binding.slot && m.attachment == binding.attachment);
	let bones = rig.joints.iter().filter(|j| !rig.sockets.contains(&j.id));
	controls::group(ui, tokens::SURFACE_PANEL, |ui| {
		ui.label(tr("skin.bones"));
		ui.horizontal_wrapped(|ui| {
			for bone in bones.clone() {
				let mut checked = !settings.excluded.contains(&bone.id);
				if ui.checkbox(&mut checked, &bone.id).changed() {
					if checked {
						settings.excluded.remove(&bone.id);
					} else {
						settings.excluded.insert(bone.id.clone());
					}
				}
			}
		});
		let joints: Vec<_> = bones.filter(|j| !settings.excluded.contains(&j.id)).map(|j| j.id.clone()).collect();
		if ui
			.add_enabled_ui(bound && !joints.is_empty(), |ui| button(ui, if mesh.is_some() { "skin.replace" } else { "skin.auto" }))
			.inner
		{
			operation = Some(SkinEdit::AutoSkin { joints });
		}
	});
	if let Some(mesh) = mesh {
		controls::group(ui, tokens::SURFACE_HEADER, |ui| {
			heading(ui, WorkbenchIcon::Rig, tr("skin.brush"));
			let palette = mesh.joints.iter().filter(|(name, _)| !rig.sockets.contains(name));
			if !palette.clone().any(|(name, _)| *name == settings.bone) {
				settings.bone = palette.clone().next().map(|(name, _)| name.clone()).unwrap_or_default();
			}
			ui.horizontal_wrapped(|ui| {
				for (name, _) in palette {
					ui.selectable_value(&mut settings.bone, name.clone(), name);
				}
			});
			ui.horizontal_wrapped(|ui| {
				ui.selectable_value(&mut settings.pool, WeightPool::ControlPoint, tr("skin.point"));
				if mesh.vertices > 0 {
					ui.selectable_value(&mut settings.pool, WeightPool::MeshVertex, tr("skin.vertex"));
				} else {
					settings.pool = WeightPool::ControlPoint;
				}
			});
			if settings.pool == WeightPool::MeshVertex {
				ui.label(tr("skin.cache"));
			}
			if panel.skin_canvas.as_ref().is_some_and(|c| c.point_weights.is_empty()) {
				ui.label(tr("skin.field"));
			}
			ui.spacing_mut().slider_width = (ui.available_width() - 125.).clamp(48., 165.);
			ui.add(egui::Slider::new(&mut settings.value, 0.0..=1.).fixed_decimals(3).text(tr("skin.target")));
			ui.add(egui::Slider::new(&mut settings.radius, 0.0..=160.).integer().text(tr("skin.radius")));
			ui.label(tr("skin.paint"));
		});
	}
	if let Some(op) = operation
		&& let Some(lock) = panel.authoring_header()
	{
		submit_skin(commands, lock, owner, binding.clone(), op);
	}
	editor::keep_state(ui, id, settings);
}

pub(super) fn request(ui: &Ui, id: Id, rig: &RigPanelDetail) -> Option<SkinRequest> {
	let settings = editor::peek_state::<Settings>(ui, id.with("skin"))?;
	rig.meshes
		.iter()
		.any(|m| m.slot == settings.binding.slot && m.attachment == settings.binding.attachment)
		.then_some(SkinRequest::Weights(settings.binding))
}

fn weight(row: &[Influence], joint: u32) -> f64 {
	row.iter().find(|i| i.joint == joint).map_or(0., |i| i.weight)
}

fn adjusted(row: &[Influence], joint: u32, value: f64, fallback: Option<u32>) -> Vec<Influence> {
	let mut out = Vec::new();
	let other: f64 = row.iter().filter(|i| i.joint != joint).map(|i| i.weight).sum();
	if other > 0. {
		out.extend(row.iter().filter(|i| i.joint != joint && value < 1.).map(|i| Influence {
			joint: i.joint,
			weight: (1. - value) * (i.weight / other),
		}));
	} else if value < 1. {
		let Some(joint) = fallback else { return row.to_vec() };
		out.push(Influence { joint, weight: 1. - value });
	}
	if value > 0. {
		out.push(Influence { joint, weight: value });
	}
	out.sort_by_key(|i| i.joint);
	out
}

#[derive(Clone)]
struct StrokeDraft {
	lock: EditTransactionHeader,
	last: Pos2,
	// Maximum coverage along the stroke. Repeated events at rest never compound.
	coverage: BTreeMap<u32, f64>,
}

impl StrokeDraft {
	fn dab(&mut self, pos: Pos2, radius: f32, points: &[Pos2]) {
		let delta = pos - self.last;
		let mut nearest = None;
		let mut best = 9.;
		for (i, &p) in points.iter().enumerate() {
			if radius == 0. {
				let d = pos.distance(p);
				if d < best {
					best = d;
					nearest = Some(i);
				}
				continue;
			}
			let t = if delta.length_sq() > 0. {
				((p - self.last).dot(delta) / delta.length_sq()).clamp(0., 1.)
			} else {
				0.
			};
			let d = p.distance(self.last + delta * t);
			if d < radius {
				let amount = f64::from(1. - (d / radius).powi(2));
				let entry = self.coverage.entry(i as u32).or_default();
				*entry = entry.max(amount);
			}
		}
		if let Some(i) = nearest {
			self.coverage.clear();
			self.coverage.insert(i as u32, 1.);
		}
		self.last = pos;
	}

	fn value(&self, index: u32, initial: f64, target: f64) -> f64 {
		let coverage = self.coverage.get(&index).copied().unwrap_or_default();
		(initial * (1. - coverage) + target * coverage).clamp(0., 1.)
	}
}

pub(super) fn geometry(ui: &Ui, viewport: Rect, matrix: DAffine2, canvas: &SkinCanvas, pose: bool) {
	let painter = ui.painter().with_clip_rect(viewport.intersect(ui.clip_rect()));
	let screen = |p: &[f64; 2]| {
		let p = matrix.transform_point2(DVec2::from(*p));
		egui::pos2(p.x as f32, p.y as f32)
	};
	let color = tokens::ACCENT_PRIMARY;
	let vertices = canvas.vertices.iter().map(screen).collect::<Vec<_>>();
	let mut mesh = egui::Mesh::default();
	for &p in &vertices {
		mesh.colored_vertex(p, color.gamma_multiply(0.18));
	}
	for face in &canvas.faces {
		if face.iter().any(|&i| i as usize >= vertices.len()) {
			continue;
		}
		mesh.add_triangle(face[0], face[1], face[2]);
		let points = face.map(|i| vertices[i as usize]);
		painter.add(egui::Shape::closed_line(points.to_vec(), Stroke::new(0.65, color.gamma_multiply(0.42))));
	}
	painter.add(egui::Shape::mesh(mesh));
	for contour in &canvas.contours {
		painter.add(egui::Shape::line(contour.iter().map(screen).collect(), Stroke::new(if pose { 2. } else { 1. }, color)));
	}
}

pub(super) struct Pointer {
	pub pos: Option<Pos2>,
	pub pressed: bool,
	pub released: bool,
	pub cancel: bool,
}

pub(super) fn paint(ui: &Ui, viewport: Rect, id: Id, panel: &AnimationPanelState, matrix: DAffine2, pointer: Pointer, commands: &mut Vec<Message>) {
	let Some((owner, rig)) = panel.authoring_rig() else { return };
	let Some(canvas) = panel.skin_canvas.as_deref() else { return };
	let Some(settings) = editor::peek_state::<Settings>(ui, id.with("skin")) else { return };
	let Some(mesh) = rig.meshes.iter().find(|m| m.slot == settings.binding.slot && m.attachment == settings.binding.attachment) else {
		return;
	};
	let Some(joint) = mesh.joints.iter().position(|(name, _)| name == &settings.bone).map(|i| i as u32) else {
		return;
	};
	let fallback = mesh
		.joints
		.iter()
		.enumerate()
		.find(|(i, (name, _))| *i != joint as usize && !rig.sockets.contains(name))
		.map(|(i, _)| i as u32);
	let (coords, rows) = match settings.pool {
		WeightPool::ControlPoint => (&canvas.points, &canvas.point_weights),
		WeightPool::MeshVertex => (&canvas.vertices, &canvas.mesh_weights),
	};
	geometry(ui, viewport, matrix, canvas, false);
	if coords.len() != rows.len() {
		return;
	}
	let points: Vec<_> = coords
		.iter()
		.map(|p| {
			let p = matrix.transform_point2(DVec2::from(*p));
			egui::pos2(p.x as f32, p.y as f32)
		})
		.collect();
	let key = id.with(("brush", panel.rig_canvas.map(|(key, _)| key), joint, settings.pool as u8));
	let mut draft = editor::take_state::<StrokeDraft>(ui, key);
	let painter = ui.painter().with_clip_rect(viewport.intersect(ui.clip_rect()));
	if pointer.cancel || pointer.pos.is_none() {
		draft = None;
	} else if let Some(pos) = pointer.pos {
		ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
		painter.circle_stroke(pos, settings.radius.max(5.), Stroke::new(1., Color32::WHITE));
		if pointer.pressed
			&& let Some(lock) = panel.authoring_header()
		{
			draft = Some(StrokeDraft {
				lock,
				last: pos,
				coverage: Default::default(),
			});
		}
		if let Some(stroke) = &mut draft {
			stroke.dab(pos, settings.radius, &points);
		}
	}
	let mut nearest = None;
	let mut best = 10.;
	for (index, (p, row)) in points.iter().zip(rows).enumerate() {
		let original = weight(row, joint);
		let w = draft.as_ref().map_or(original, |stroke| stroke.value(index as u32, original, settings.value));
		let color = Color32::from_rgb((40. + 215. * w) as u8, (115. + 100. * (1. - (2. * w - 1.).abs())) as u8, (245. - 195. * w) as u8);
		painter.circle(*p, 4., color, Stroke::new(1., tokens::SURFACE_CANVAS));
		if let Some(pos) = pointer.pos
			&& pos.distance(*p) < best
		{
			best = pos.distance(*p);
			nearest = Some((p, w, index));
		}
	}
	if let Some((p, w, index)) = nearest {
		painter.text(
			*p + egui::vec2(7., -8.),
			egui::Align2::LEFT_BOTTOM,
			format!("#{index}  {:.1}%", 100. * w),
			egui::FontId::proportional(13.),
			tokens::KEYFRAME,
		);
	}
	let Some(stroke) = draft else { return };
	if pointer.released {
		let rows = stroke
			.coverage
			.keys()
			.filter_map(|&index| {
				let row = &rows[index as usize];
				let original = weight(row, joint);
				let value = stroke.value(index, original, settings.value);
				let influences = adjusted(row, joint, value, fallback);
				((weight(&influences, joint) - original).abs() > 1e-12).then_some(WeightRow { index, influences })
			})
			.collect::<Vec<_>>();
		if !rows.is_empty() {
			submit_skin(commands, stroke.lock, owner, settings.binding, SkinEdit::SetWeights { pool: settings.pool, rows });
		}
	} else if ui.input(|i| i.pointer.primary_down()) {
		editor::keep_state(ui, key, stroke);
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::components::editor::Cx;
	use crate::stores::Stores;
	use egui::{Event, Key, PointerButton, RawInput, Vec2, pos2, vec2};
	use graphite_editor::messages::animation::panel::ClipId;
	use graphite_editor::messages::frontend::utility_types::DocumentInfo;
	use graphite_editor::messages::portfolio::workspace::DesktopWorkspace;
	use graphite_editor::messages::prelude::DocumentId;

	#[test]
	fn editing_one_influence_preserves_ratios_and_handles_a_rigid_row() {
		let row = [Influence { joint: 1, weight: 0.2 }, Influence { joint: 2, weight: 0.6 }, Influence { joint: 0, weight: 0.2 }];
		let edited = adjusted(&row, 0, 0.6, None);
		assert!((weight(&edited, 1) - 0.1).abs() < 1e-12);
		assert!((weight(&edited, 2) - 0.3).abs() < 1e-12);
		let rigid = adjusted(&row, 0, 1., None);
		assert_eq!(rigid, vec![Influence { joint: 0, weight: 1. }]);
		assert_eq!(adjusted(&rigid, 0, 0., Some(2)), vec![Influence { joint: 2, weight: 1. }]);
		assert_eq!(adjusted(&rigid, 0, 0., None), rigid);
	}

	#[test]
	fn canvas_brush_sweeps_skipped_points_and_cancels_on_escape_ime_or_stale_revision() {
		let ctx = egui::Context::default();
		let doc = DocumentId(24);
		let mut stores = Stores::default();
		stores.portfolio.documents.push(DocumentInfo {
			id: doc,
			name: "skin".into(),
			path: None,
			is_saved: true,
			session: None,
			session_token: None,
		});
		stores.portfolio.panel_layout.switch_desktop_workspace(DesktopWorkspace::Rigging).unwrap();
		let animation = serde_json::from_value(serde_json::json!({
			"version":1,"ticksPerSecond":24000,"fps":{"p":24,"q":1},
			"definitions":{"1":{"name":"arm","origin":[0,0],"rig":{"joints":[{"id":"child","parent":"root"},{"id":"root"}],
			"slots":[{"id":"art","attachments":{"blue":5},"defaultAttachment":"blue","deformations":{"blue":{"pointCount":3,"skin":{
				"inverseBind":[[1,0,0,1,0,0],[1,0,0,1,0,0]],
				"weights":[[{"joint":0,"weight":1}],[{"joint":0,"weight":1}],[{"joint":0,"weight":1}]]
			}}}}]}}},
			"clips":{"1":{"definitionId":1,"name":"pose","duration":24000,"timeline":{}}},"instances":{}
		}))
		.unwrap();
		let panel = AnimationPanelState::new(doc, "rev".into(), &animation, false, Some(ClipId(1)), None);
		let (id, _, _) = target(&panel).unwrap();
		stores.portfolio.animation_panels.insert(doc, Box::new(panel));
		let view = Rect::from_min_size(pos2(10., 20.), vec2(600., 400.));
		let pass = |stores: &mut Stores, events, radius| {
			let mut commands = Vec::new();
			let mut output = ctx.run_ui(RawInput { events, ..Default::default() }, |ui| {
				editor::keep_state(ui, id, Tool { mode: Mode::Skin, selected: None });
				editor::keep_state(
					ui,
					id.with("skin"),
					Settings {
						binding: AttachmentRef {
							slot: "art".into(),
							attachment: "blue".into(),
						},
						make_default: true,
						excluded: BTreeSet::new(),
						bone: "root".into(),
						pool: WeightPool::ControlPoint,
						radius,
						value: 0.75,
					},
				);
				canvas(ui, &mut Cx { stores, commands: &mut commands }, view, Vec2::ZERO);
			});
			output.textures_delta.clear();
			commands
		};
		let request = pass(&mut stores, vec![], 10.);
		let [
			Message::Animation(AnimationMessage::RequestRigCanvas {
				key,
				skin: Some(SkinRequest::Weights(_)),
				..
			}),
		] = request.as_slice()
		else {
			panic!("{request:?}")
		};
		let p = stores.portfolio.animation_panels.get_mut(&doc).unwrap();
		p.rig_canvas = Some((*key, DAffine2::IDENTITY.to_cols_array()));
		p.skin_canvas = Some(
			SkinCanvas {
				points: vec![[50., 80.], [150., 80.], [250., 80.]],
				point_weights: vec![vec![Influence { joint: 0, weight: 1. }]; 3],
				..Default::default()
			}
			.into(),
		);
		let press = |x, pressed| Event::PointerButton {
			pos: pos2(x, 100.),
			button: PointerButton::Primary,
			pressed,
			modifiers: Default::default(),
		};
		let escape = Event::Key {
			key: Key::Escape,
			physical_key: None,
			pressed: true,
			repeat: false,
			modifiers: Default::default(),
		};
		for ime in [false, true] {
			assert!(pass(&mut stores, vec![press(60., true)], 10.).is_empty());
			ctx.data_mut(|d| d.insert_temp(Id::unique("workbench-preedit"), ime));
			assert!(pass(&mut stores, if ime { vec![] } else { vec![escape.clone()] }, 10.).is_empty());
			ctx.data_mut(|d| d.insert_temp(Id::unique("workbench-preedit"), false));
			assert!(pass(&mut stores, vec![press(260., false)], 10.).is_empty());
		}
		for radius in [10., 0.] {
			assert!(pass(&mut stores, vec![press(60., true)], radius).is_empty());
			assert!(pass(&mut stores, vec![Event::PointerMoved(pos2(259., 100.))], radius).is_empty());
			let commands = pass(&mut stores, vec![press(260., false)], radius);
			let [Message::Animation(AnimationMessage::CommitRig { commit })] = commands.as_slice() else {
				panic!("{commands:?}")
			};
			assert_eq!(commit.transaction.revision, "rev");
			let AuthoringEdit::Skin {
				operation: SkinEdit::SetWeights { pool: WeightPool::ControlPoint, rows },
				..
			} = &commit.edit
			else {
				panic!()
			};
			assert_eq!(rows.len(), if radius == 0. { 1 } else { 3 });
			assert_eq!(rows.last().unwrap().index, 2);
			for row in rows {
				assert_eq!(weight(&row.influences, 1), 0.75);
				assert_eq!(weight(&row.influences, 0), 0.25);
			}
			assert!(pass(&mut stores, vec![], radius).is_empty());
		}
		assert!(pass(&mut stores, vec![press(60., true)], 10.).is_empty());
		stores.portfolio.animation_panels.get_mut(&doc).unwrap().document_revision = "changed".into();
		let messages = pass(&mut stores, vec![press(260., false)], 10.);
		assert!(matches!(messages.as_slice(), [Message::Animation(AnimationMessage::RequestRigCanvas { .. })]));
	}
}
