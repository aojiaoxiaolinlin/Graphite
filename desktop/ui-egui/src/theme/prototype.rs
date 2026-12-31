//! Opt-in design review window. Keep trial edits local to the fixture, independent of the open document.
//! Open Timeline or Symbols in a debug build with the following environment.
//! GRAPHITE_DESIGN_REVIEW=1 cargo run -p graphite-desktop --no-default-features --features ui_egui
use super::{controls, tokens};
use crate::i18n::{Locale, context_locale, translate};
use crate::icons::WorkbenchIcon as Icon;
use egui::{Align2, FontId, Rect, RichText, Sense, Stroke, Ui, Vec2, pos2, vec2};
use graphite_editor::messages::animation::panel::{AnimationPanelState, ChildTrackDetail, ClipId, DefinitionId, InstanceId, OffsetOverride, SymbolInstanceEntry};
use graphite_editor::messages::animation::view::SymbolEditPath;
use graphite_editor::messages::prelude::DocumentId;

const SWING: &str = include_str!("../../../../editor/src/messages/portfolio/document/storage_tests/fixtures/swing.graphite");

/// An instance nested in a definition is placed once per occurrence of its parent.
/// Count paths through the validated definition DAG, without materializing every scene path.
fn affected_roots(panel: &AnimationPanelState, target: DefinitionId) -> Vec<(InstanceId, usize)> {
	use std::collections::BTreeMap;
	fn count(panel: &AnimationPanelState, definition: DefinitionId, counts: &mut BTreeMap<DefinitionId, usize>) -> usize {
		if let Some(&known) = counts.get(&definition) {
			return known;
		}
		counts.insert(definition, 0);
		let paths = panel
			.instances
			.iter()
			.filter(|i| i.parent_definition_id == Some(definition))
			.map(|i| count(panel, i.definition_id, counts))
			.fold(0, usize::saturating_add);
		counts.insert(definition, paths);
		paths
	}
	let mut counts = BTreeMap::from([(target, 1)]);
	panel
		.instances
		.iter()
		.filter(|i| i.parent_definition_id.is_none())
		.filter_map(|root| {
			let paths = count(panel, root.definition_id, &mut counts);
			(paths > 0).then_some((root.instance_id, paths))
		})
		.collect()
}

fn instance(panel: &AnimationPanelState, id: InstanceId) -> &SymbolInstanceEntry {
	panel.instances.iter().find(|i| i.instance_id == id).expect("fixture path is valid")
}

fn offset(root: &SymbolInstanceEntry, path: &[InstanceId]) -> Option<i32> {
	root.offset_overrides.iter().find(|binding| binding.path == path).map(|binding| binding.offset)
}

/// The active scene clip and the edited definition are independent. Switching scope only changes the path.
#[derive(Clone)]
struct Review {
	last_pass: Option<u64>,
	panel: AnimationPanelState,
	roots: Vec<(InstanceId, usize)>,
	frame: u64,
	started: Option<f64>,
	onion: bool,
}

fn review_id() -> egui::Id {
	egui::Id::unique("animation-workbench-review")
}

pub(super) fn install(ctx: &egui::Context) {
	let review = Review::swing();
	ctx.data_mut(|data| data.insert_temp(review_id(), Some(review)));
}

/// Both panels can draw multiple toolbars. Show the window only once each pass and
/// release the context data lock before creating interactive widgets.
pub(super) fn show_if_requested(ctx: &egui::Context) {
	let Some(mut review) = ctx.data_mut(|data| data.remove_temp::<Option<Review>>(review_id())).flatten() else {
		return;
	};
	let pass = ctx.cumulative_pass_nr();
	let mut open = true;
	if review.last_pass != Some(pass) {
		review.last_pass = Some(pass);
		egui::Window::new(translate(context_locale(ctx), "workbench.review"))
			.id(review_id())
			.default_size(vec2(900., 310.))
			.min_width(288.)
			.vscroll(true)
			.open(&mut open)
			.show(ctx, |ui| review.show(ui));
	}
	if open {
		ctx.data_mut(|data| data.insert_temp(review_id(), Some(review)));
	}
}

impl Review {
	fn swing() -> Self {
		let fixture: serde_json::Value = serde_json::from_str(SWING).unwrap();
		Self::from_animation(fixture["animation"].clone())
	}

	fn from_animation(data: serde_json::Value) -> Self {
		let animation = serde_json::from_value(data).expect("swing animation");
		let mut panel = AnimationPanelState::new(DocumentId(1), String::new(), &animation, false, Some(ClipId(101)), None);
		let sword = &panel.active_clip.as_ref().unwrap().children[0].children[0];
		let roots = affected_roots(&panel, sword.definition_id);
		panel.editing = Some(edit_path(roots[0].0, sword));
		Self {
			panel,
			roots,
			frame: 12,
			started: None,
			onion: false,
			last_pass: None,
		}
	}

	fn actor(&self, locale: Locale, root: InstanceId) -> String {
		let index = self.roots.iter().position(|(id, _)| *id == root).unwrap();
		format!("{} {}", translate(locale, "workbench.actor"), (b'A' + index as u8) as char)
	}

	fn selected(&self) -> InstanceId {
		self.panel.editing.as_ref().unwrap().instance_path[0]
	}

	fn sword(&self) -> &ChildTrackDetail {
		&self.panel.active_clip.as_ref().unwrap().children[0].children[0]
	}

	fn glow(&self) -> &ChildTrackDetail {
		&self.sword().children[0]
	}

	fn select_actor(&mut self, root: InstanceId) {
		let value = offset(instance(&self.panel, root), &self.glow().path);
		self.panel.editing = Some(edit_path(root, if value.is_some() { self.glow() } else { self.sword() }));
		let clip = self.panel.active_clip.as_mut().unwrap();
		clip.children[0].children[0].children[0].override_offset = value;
	}

	fn show(&mut self, ui: &mut Ui) {
		let locale = context_locale(ui.ctx());
		controls::style_controls(ui);
		ui.spacing_mut().item_spacing = Vec2::splat(tokens::BORDER_WIDTH);
		controls::group(ui, tokens::SURFACE_PANEL, |ui| self.breadcrumb(ui, locale));
		controls::group(ui, tokens::SURFACE_TOOLBAR, |ui| self.transport(ui, locale));
		if ui.available_width() >= 720. {
			ui.horizontal_top(|ui| {
				const LIBRARY_WIDTH: f32 = 268.;
				let width = ui.available_width() - LIBRARY_WIDTH - tokens::BORDER_WIDTH;
				ui.vertical(|ui| {
					ui.set_width(width);
					self.tracks(ui, locale);
				});
				ui.vertical(|ui| {
					ui.set_width(LIBRARY_WIDTH);
					self.symbols(ui, locale);
				});
			});
		} else {
			self.tracks(ui, locale);
			self.symbols(ui, locale);
		}
	}

	fn breadcrumb(&self, ui: &mut Ui, locale: Locale) {
		let edit = self.panel.editing.as_ref().unwrap();
		let root = self.selected();
		let mut path = vec![translate(locale, "workbench.scene").to_owned(), self.actor(locale, root)];
		for &id in &edit.instance_path[1..] {
			path.push(instance(&self.panel, id).definition_name.clone());
		}
		ui.label(RichText::new(path.join("   /   ")).size(tokens::FONT_EMPHASIS).color(tokens::TEXT_PRIMARY));
		ui.horizontal_wrapped(|ui| {
			if let Some(value) = offset(instance(&self.panel, root), &edit.instance_path[1..]) {
				controls::status(ui, translate(locale, "workbench.override"), tokens::INSTANCE_OVERRIDE);
				ui.label(format!("{} {}", translate(locale, "workbench.only"), self.actor(locale, root)));
				controls::readout(ui, &format!("{value} tick"), "0000 tick", tokens::FONT_MD, tokens::INSTANCE_OVERRIDE);
			} else {
				let total = self.roots.iter().map(|(_, count)| *count).sum::<usize>();
				let label = format!("{}  × {total}", translate(locale, "workbench.shared"));
				controls::status(ui, &label, tokens::SHARED);
				let actors = self.roots.iter().map(|(id, _)| self.actor(locale, *id)).collect::<Vec<_>>();
				ui.label(format!("{} {}", translate(locale, "workbench.affected"), actors.join(" + ")));
			}
		});
	}

	fn transport(&mut self, ui: &mut Ui, locale: Locale) {
		let time = self.panel.timebase;
		let clip = self.panel.active_clip.as_ref().unwrap();
		let last = time.tick_to_frame(clip.duration - 1);
		let fps = time.fps();
		let rate = f64::from(fps.p) / f64::from(fps.q);
		let now = ui.input(|input| input.time);
		if let Some(start) = self.started {
			self.frame = ((now - start) * rate).round() as u64 % (last + 1);
			ui.ctx().request_repaint();
		}
		ui.horizontal_wrapped(|ui| {
			let tr = |key| translate(locale, key);
			ui.spacing_mut().item_spacing.x = tokens::SPACE_XS;
			let playing = self.started.is_some();
			let (play, label) = if playing { (Icon::Pause, "timeline.pause") } else { (Icon::Play, "timeline.play") };
			if controls::icon_button(ui, Icon::Start, tr("timeline.restart_tooltip"), false).clicked() {
				self.started = None;
				self.frame = 0;
			}
			if controls::icon_button(ui, Icon::Previous, tr("timeline.prev_frame_tooltip"), false).clicked() {
				self.started = None;
				self.frame = self.frame.saturating_sub(1);
			}
			if controls::icon_button(ui, play, tr(label), playing).clicked() {
				self.started = (!playing).then_some(now - self.frame as f64 / rate);
			}
			if controls::icon_button(ui, Icon::Next, tr("timeline.next_frame_tooltip"), false).clicked() {
				self.started = None;
				self.frame = (self.frame + 1).min(last);
			}
			ui.separator();
			controls::readout(ui, &format!("F{}", self.frame), &format!("F{last}"), tokens::FONT_EMPHASIS, tokens::PLAYHEAD);
			if controls::icon_button(ui, Icon::Onion, tr("workbench.onion"), self.onion).clicked() {
				self.onion = !self.onion;
			}
			ui.add_space(tokens::SPACE_MD);
			let tick = time.frame_to_tick(self.frame).unwrap();
			controls::readout(ui, &format!("{tick} tick"), &format!("{} tick", clip.duration), tokens::FONT_MD, tokens::TEXT_SECONDARY);
			let fps_text = if fps.q == 1 { format!("{} fps", fps.p) } else { format!("{}/{} fps", fps.p, fps.q) };
			ui.add_space(tokens::SPACE_SM);
			ui.label(RichText::new(fps_text).font(tokens::numerals(tokens::FONT_MD)).color(tokens::TEXT_MUTED));
			ui.add_space(tokens::SPACE_MD);
			ui.label(RichText::new(&clip.name).color(tokens::TEXT_PRIMARY));
		});
	}

	fn symbols(&mut self, ui: &mut Ui, locale: Locale) {
		let tr = |key| translate(locale, key);
		header(ui, tr("panel.symbols"));
		let selected = self.selected();
		let shared = self.panel.editing.as_ref().unwrap().definition_id == self.sword().definition_id;
		if controls::list_row(ui, Icon::Symbol, &self.sword().definition_name, tr("workbench.shared"), shared, tokens::SHARED).clicked() {
			self.panel.editing = Some(edit_path(selected, self.sword()));
		}
		let mut clicked = None;
		for &(root, _) in &self.roots {
			let local = offset(instance(&self.panel, root), &self.glow().path).is_some();
			let (label, color) = if local {
				(tr("workbench.override"), tokens::INSTANCE_OVERRIDE)
			} else {
				(tr("workbench.inherited"), tokens::TEXT_MUTED)
			};
			let name = format!("{}  /  {}", self.actor(locale, root), self.glow().definition_name);
			if controls::list_row(ui, Icon::Override, &name, label, root == selected && !shared, color).clicked() {
				clicked = Some(root);
			}
		}
		if let Some(root) = clicked {
			self.select_actor(root);
		}
		controls::group(ui, tokens::SURFACE_PANEL, |ui| {
			let selected = self.selected();
			let local = self.glow().override_offset.is_some();
			let action = if local { tr("workbench.restore") } else { tr("workbench.set_offset") };
			ui.horizontal_wrapped(|ui| {
				ui.label(format!("{}  /  {}", self.actor(locale, selected), self.glow().definition_name));
				if controls::compact_button(ui, action, false).clicked() {
					let path = self.glow().path.clone();
					let actor = self.panel.instances.iter_mut().find(|i| i.instance_id == selected).unwrap();
					if local {
						actor.offset_overrides.retain(|o| o.path != path);
					} else {
						actor.offset_overrides.push(OffsetOverride { path, offset: 0 });
					}
					self.select_actor(selected);
				}
			});
		});
	}

	fn tracks(&mut self, ui: &mut Ui, locale: Locale) {
		let tr = |key| translate(locale, key);
		let time = self.panel.timebase;
		let clip = self.panel.active_clip.as_ref().unwrap();
		let step = time.ticks_per_frame();
		let last = time.tick_to_frame(clip.duration - 1);
		let height = tokens::BUTTON_SIZE;
		let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), height * 4.), Sense::click_and_drag());
		let start = rect.left() + 104.;
		let width = rect.right() - tokens::SPACE_XL - start;
		let x = |tick: u32| start + width * tick as f32 / clip.duration as f32;
		let y = |row: f32| rect.top() + row * height;
		if (response.clicked() || response.dragged())
			&& let Some(pointer) = response.interact_pointer_pos()
			&& pointer.x >= start
		{
			self.started = None;
			self.frame = (((pointer.x - start) / width * clip.duration as f32 / step as f32).round() as u64).min(last);
		}
		let current = time.frame_to_tick(self.frame).unwrap();
		let painter = ui.painter();
		painter.rect_filled(rect, 0., tokens::SURFACE_CANVAS);
		painter.rect_filled(Rect::from_min_max(rect.min, pos2(start - tokens::SPACE_MD, rect.bottom())), 0., tokens::SURFACE_PANEL);
		painter.rect_filled(Rect::from_min_size(rect.min, vec2(rect.width(), height)), 0., tokens::SURFACE_HEADER);
		let slot = clip.slots.iter().find(|slot| slot.slot == "armArt").unwrap();
		let curve = &clip.curves[0];
		for (index, (icon, name)) in [
			(Icon::Rig, tr("panel.timeline")),
			(Icon::Keyframe, curve.label.as_str()),
			(Icon::Onion, &slot.slot),
			(Icon::Symbol, &self.glow().definition_name),
		]
		.iter()
		.enumerate()
		{
			let center = y(index as f32 + 0.5);
			icon.paint(ui, pos2(rect.left() + 15., center), if index == 1 { tokens::KEYFRAME } else { tokens::TEXT_MUTED });
			painter.text(
				pos2(rect.left() + 28., center),
				Align2::LEFT_CENTER,
				name,
				FontId::proportional(tokens::FONT_MD),
				tokens::TEXT_SECONDARY,
			);
			painter.hline(rect.x_range(), y(index as f32 + 1.), Stroke::new(1., tokens::BORDER_SUBTLE));
		}
		let condensed = width < 350.;
		for frame in 0..=last {
			let px = x(time.frame_to_tick(frame).unwrap());
			let major = frame.is_multiple_of(if condensed { 6 } else { 4 });
			let color = if major { tokens::GRID_AXIS } else { tokens::GRID_LINE };
			painter.vline(px, y(1.) - 4. ..=rect.bottom(), Stroke::new(1., color));
			let distance = (px - x(current)).abs();
			if major && distance > 22. {
				painter.text(pos2(px, y(0.5)), Align2::CENTER_CENTER, frame.to_string(), tokens::numerals(tokens::FONT_SM), tokens::TEXT_MUTED);
			}
		}
		for &key in &curve.keys {
			Icon::Keyframe.paint(ui, pos2(x(key), y(1.5)), tokens::KEYFRAME);
		}
		let lane = |start, end, row| Rect::from_min_max(pos2(x(start), y(row) + 4.), pos2(x(end), y(row + 1.) - 4.));
		painter.rect_filled(lane(0, clip.duration, 2.), tokens::RADIUS_SM, tokens::EXPOSURE_FILL);
		for span in &slot.exposures {
			painter.rect_filled(lane(span.start, span.end, 2.), tokens::RADIUS_SM, tokens::EXPOSURE_ACTIVE);
		}
		let glow = self.glow();
		painter.rect_filled(lane(glow.start, glow.end.unwrap_or(clip.duration), 3.), tokens::RADIUS_SM, tokens::CHILD_BAR_FILL);
		let px = x(current);
		if self.onion {
			for (tick, color) in [(current.checked_sub(step), tokens::ONION_BEFORE), (current.checked_add(step), tokens::ONION_AFTER)] {
				if let Some(tick) = tick.filter(|&t| t < clip.duration) {
					painter.vline(x(tick), y(1.)..=rect.bottom(), Stroke::new(2., color));
				}
			}
		}
		painter.vline(px, y(0.5)..=rect.bottom(), Stroke::new(1.5, tokens::PLAYHEAD));
		painter.rect_filled(Rect::from_center_size(pos2(px, y(0.5)), vec2(24., 18.)), tokens::RADIUS_MD, tokens::PLAYHEAD);
		painter.text(
			pos2(px, y(0.5)),
			Align2::CENTER_CENTER,
			self.frame.to_string(),
			tokens::numerals(tokens::FONT_MD),
			tokens::SURFACE_WINDOW,
		);

		let local = glow.evaluate_local_time(f64::from(current), time);
		controls::group(ui, tokens::SURFACE_PANEL, |ui| {
			ui.horizontal_wrapped(|ui| {
				ui.label(RichText::new(&slot.slot).color(tokens::TEXT_MUTED));
				ui.label(RichText::new(slot.active_attachment(f64::from(current)).unwrap_or(tr("timeline.hidden"))).color(tokens::TEXT_PRIMARY));
				ui.separator();
				ui.label(RichText::new(format!("{}  /  {}", glow.definition_name, tr("workbench.local"))).color(tokens::TEXT_MUTED));
				if let Some(local) = local {
					let color = if local.overridden { tokens::INSTANCE_OVERRIDE } else { tokens::CHILD_PLAYHEAD };
					controls::readout(ui, &format!("{} tick", local.tick), "0000 tick", tokens::FONT_MD, color);
				} else {
					ui.label(tr("timeline.inactive"));
				}
			});
		});
	}
}

fn edit_path(root: InstanceId, track: &ChildTrackDetail) -> SymbolEditPath {
	SymbolEditPath {
		definition_id: track.definition_id,
		instance_path: std::iter::once(root).chain(track.path.iter().copied()).collect(),
	}
}

fn header(ui: &mut Ui, label: &str) {
	let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), tokens::BUTTON_SIZE), Sense::hover());
	controls::section_header(ui, rect, label);
}

#[cfg(test)]
mod tests;
