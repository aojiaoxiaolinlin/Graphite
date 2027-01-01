use super::style::DocumentStyle;
use super::text_outlines::{glyph_outlines, rasterize_outlines};
use crate::components::editor::{self, Cx, TextToolInput};
use crate::components::widgets::inputs::field_input;
use crate::stores::document::EditableTextbox;
use crate::theme::FONT;
use egui::os::OperatingSystem;
use egui::text::{CCursor, CCursorRange, LayoutJob};
use egui::text_edit::TextEditState;
use egui::{
	Color32, CursorIcon, Event, EventFilter, Frame, Id, ImeEvent, Key, Mesh, Modifiers, Pos2, Rect, Sense, Shape, Stroke, TextBuffer, TextEdit, TextureHandle, TextureOptions, Ui, UiBuilder, Vec2,
	pos2, vec2,
};
use graph_craft::application_io::resource::ResourceHash;
use graphene_std::text::{FALLBACK_FONT_RESOURCE, TextContext, TypesettingConfig};
use graphite_wasm_wrapper::EditorCommand;
use kurbo::{Affine, BezPath, Point};
use parley::{Affinity, AlignmentOptions, BoundingBox, Cursor, Layout, Selection};
use std::ops::Range;
use std::sync::Arc;

#[derive(Clone, Default)]
struct TextInputState {
	generation: Option<u64>,
	text: String,
	laid_out: Option<Arc<LaidOutText>>,
	selection: Selection,
	preedit: Option<Preedit>,
	selecting: bool,
	last_press: Option<Press>,
	caret_shown_at: f64,
	drawn: Option<DrawnText>,
}

/// The canvas draws the provisional replacement, but only committed text reaches
/// the hidden TextEdit, its undo stack, the clipboard and the editor.
#[derive(Clone)]
struct Preedit {
	laid_out: Arc<LaidOutText>,
	composed: Selection,
	active: Selection,
}

impl Preedit {
	fn new(state: &TextInputState, textbox: &EditableTextbox, text: &str, active: Option<Range<usize>>) -> Self {
		let replaced = state.selection.text_range();
		let start = replaced.start;
		let mut preview = state.text.clone();
		preview.replace_range(replaced, text);
		let laid_out = Arc::new(LaidOutText::new(&preview, textbox));
		let cursor = |offset| Cursor::from_byte_index(&laid_out.layout, start + offset, Affinity::Upstream);
		let composed = Selection::new(cursor(0), cursor(text.len()));
		let active = active.map_or_else(
			|| composed.focus().into(),
			|range| Selection::new(cursor(byte_index(text, range.start)), cursor(byte_index(text, range.end))),
		);
		Self { laid_out, composed, active }
	}
}

#[derive(Clone, Copy)]
struct Press {
	time: f64,
	position: Pos2,
	count: u32,
}

#[derive(Clone)]
struct DrawnText {
	laid_out: Arc<LaidOutText>,
	to_pixels: Affine,
	viewport: kurbo::Rect,
	color: Color32,
	image: Option<(Rect, TextureHandle)>,
}

/// Text laid out as it is in the artwork, so it stays in place when its editing starts and ends.
struct LaidOutText {
	text: String,
	font: ResourceHash,
	typesetting: TypesettingConfig,
	layout: Layout<()>,
	outlines: Vec<BezPath>,
}

impl LaidOutText {
	fn new(text: &str, textbox: &EditableTextbox) -> Self {
		let typesetting = textbox.typesetting;
		let mut layout = TextContext::with_thread_local(|context| {
			let layout = context.layout_text(text, &textbox.font, typesetting);
			layout.or_else(|| context.layout_text(text, &FALLBACK_FONT_RESOURCE, typesetting)).unwrap_or_default()
		});
		let outlines = glyph_outlines(&layout, text, typesetting);

		// The artwork aligns the last line of each paragraph as it draws it, so the caret and the selection need that in the layout
		if let Some(last_line_alignment) = typesetting.align.last_line_correction() {
			let options = AlignmentOptions {
				last_line_alignment: Some(last_line_alignment),
				..Default::default()
			};
			layout.align(typesetting.align.into(), options);
		}

		Self {
			text: text.to_string(),
			font: textbox.font.hash(),
			typesetting,
			layout,
			outlines,
		}
	}

	fn is_of(&self, text: &str, textbox: &EditableTextbox) -> bool {
		self.text == text && self.font == textbox.font.hash() && self.typesetting == textbox.typesetting
	}

	fn size(&self) -> Vec2 {
		// The height of a layout leaves out an empty last line
		let lines_bottom = self.layout.lines().last().map_or(0., |line| line.metrics().block_max_coord);
		let width = self.typesetting.max_width.map_or(self.layout.full_width(), |width| width as f32);
		let height = self.typesetting.max_height.map_or(self.layout.height().max(lines_bottom), |height| height as f32);
		vec2(width, height)
	}

	/// Whether a line is within the maximum height, past which lines aren't drawn.
	fn shows_line(&self, index: usize) -> bool {
		let Some(max_height) = self.typesetting.max_height else { return true };
		self.layout.get(index).is_none_or(|line| f64::from(line.metrics().baseline) <= max_height)
	}

	fn shows_caret(&self, caret: &BoundingBox) -> bool {
		let middle = ((caret.y0 + caret.y1) / 2.) as f32;
		let line = self.layout.lines().position(|line| middle < line.metrics().block_max_coord);
		line.is_none_or(|index| self.shows_line(index))
	}
}

pub(super) fn show_text_input(ui: &mut Ui, cx: &mut Cx, id: Id, style: &DocumentStyle) {
	let id = id.with("text-tool-input");
	let edit_id = id.with("edit");
	let Some(textbox) = &cx.stores.document.editable_textbox else {
		editor::frame(ui.ctx(), |frame| frame.text_tool_input = None);
		ui.memory_mut(|memory| memory.surrender_focus(edit_id));
		ui.data_mut(|data| {
			data.remove::<TextInputState>(id);
			data.remove::<TextEditState>(edit_id);
		});
		return;
	};

	let mut state: TextInputState = ui.data(|data| data.get_temp(id)).unwrap_or_default();
	if state.generation != Some(textbox.generation) {
		// A new layer can replace the previous one without an intervening empty frame.
		state = TextInputState {
			generation: Some(textbox.generation),
			text: textbox.text.clone(),
			..Default::default()
		};
		TextEdit::store_state(ui.ctx(), edit_id, TextEditState::default());
		if !cx.stores.dialog.visible && !ui.ctx().text_edit_focused() {
			ui.memory_mut(|memory| memory.request_focus(edit_id));
		}
		field_input::select_all_text(ui, edit_id, &state.text);
	}

	let viewport = ui.max_rect();
	let to_screen = Affine::translate((f64::from(viewport.min.x), f64::from(viewport.min.y))) * Affine::new(textbox.transform);
	let drawable = to_screen.is_finite() && to_screen.determinant().is_normal();
	let color = Color32::from_hex(&textbox.color).unwrap_or(Color32::BLACK);

	let selection_before = state.selection;
	let mut laid_out = lay_out(&mut state, textbox);
	state.selection = synced_selection(ui, edit_id, &laid_out, state.selection);

	let window_focused = ui.input(|input| input.focused);
	let focused = ui.memory(|memory| memory.has_focus(edit_id));
	if focused {
		field_input::consume_tab(ui);
	}
	let events = ui.input(|input| input.events.clone());
	let is_mac = ui.ctx().os() == OperatingSystem::Mac;
	// A final commit and window blur can arrive together. Keep edits that preceded the blur.
	let end = if window_focused {
		events.len()
	} else {
		events.iter().rposition(|event| matches!(event, Event::WindowFocused(false))).unwrap_or_default()
	};
	let steps = keyboard_steps(if focused { &events[..end] } else { &[] }, is_mac);

	let mut changed = false;
	for step in steps {
		match step {
			KeyboardStep::Edit(edits) => {
				// A press elsewhere in the same frame takes the focus each time the widget is shown
				if focused && !ui.memory(|memory| memory.has_focus(edit_id)) {
					ui.memory_mut(|memory| memory.request_focus(edit_id));
				}
				ui.input_mut(|input| input.events = edits);
				if edit_text(ui, id, edit_id, &mut state.text) {
					state.preedit = None;
					changed = true;
				}

				laid_out = lay_out(&mut state, textbox);
				state.selection = synced_selection(ui, edit_id, &laid_out, state.selection);
			}
			KeyboardStep::Preedit(text, active) => {
				state.preedit = (!text.is_empty()).then(|| Preedit::new(&state, textbox, &text, active));
			}
			KeyboardStep::Move(key, modifiers) => {
				state.preedit = None;
				state.selection = moved_selection(&laid_out.layout, state.selection, key, modifiers);
				store_selection(ui, edit_id, &laid_out.text, &state.selection);
			}
		}
	}
	ui.input_mut(|input| input.events = events);

	let size = laid_out.size();
	let input = TextToolInput {
		from_screen: to_screen.inverse(),
		size,
		text: state.text.clone(),
	};
	let pressed = drawable && select_with_pointer(ui, id, edit_id, &input, screen_bounds(to_screen, size).intersect(viewport), &laid_out, &mut state);

	let has_focus = window_focused && ui.memory(|memory| memory.has_focus(edit_id));
	if pressed || !has_focus {
		state.preedit = None;
	}
	if has_focus && state.preedit.is_none() {
		field_input::report_selection(ui.ctx(), Some(character_range(&state.text, &state.selection)), &state.text);
		field_input::text_editing::keep_caret_moves_out_of_undo(ui, edit_id, &state.text);
	}
	if changed || pressed || state.selection != selection_before {
		state.caret_shown_at = ui.input(|input| input.time);
	}

	if drawable {
		let painter = ui.painter().with_clip_rect(viewport);

		if let Some(preedit) = &state.preedit {
			laid_out = preedit.laid_out.clone();
		} else if has_focus && !state.selection.is_collapsed() {
			let selected = state.selection.geometry(&laid_out.layout).into_iter();
			let selected = selected.filter(|(_, line)| laid_out.shows_line(*line)).map(|(bounds, _)| bounds);
			painter.add(Shape::mesh(transformed_boxes(selected, to_screen, style.text_selection)));
		}

		if let Some((rect, texture)) = drawn_text(ui, &mut state, &laid_out, to_screen, viewport, color) {
			painter.image(texture.id(), rect, Rect::from_min_max(pos2(0., 0.), pos2(1., 1.)), Color32::WHITE);
		}

		if let Some(preedit) = &state.preedit {
			for (range, width) in [(preedit.composed, 1.), (preedit.active, 2.)] {
				for (bounds, line) in range.geometry(&laid_out.layout) {
					if laid_out.shows_line(line) {
						let ends = [bounds.x0, bounds.x1].map(|x| transform_point(to_screen, Point::new(x, bounds.y1)));
						painter.line_segment(ends, Stroke::new(width, color));
					}
				}
			}
		}

		if has_focus {
			let selection = state.preedit.as_ref().map_or(state.selection, |preedit| preedit.active);
			let caret = selection.focus().geometry(&laid_out.layout, 0.);
			let ends = [caret.y0, caret.y1].map(|y| transform_point(to_screen, Point::new(caret.x0, y)));
			let cursor_rect = Rect::from_two_pos(ends[0], ends[1]).expand(style.text_caret_width).intersect(viewport);
			if selection.is_collapsed() && cursor_rect.is_positive() && laid_out.shows_caret(&caret) && caret_blinks_on(ui, state.caret_shown_at) {
				painter.line_segment(ends, Stroke::new(style.text_caret_width, color));
			}
			let box_rect = screen_bounds(to_screen, laid_out.size()).intersect(viewport);
			ui.ctx().output_mut(|output| {
				output.ime = Some(egui::output::IMEOutput {
					purpose: egui::IMEPurpose::Normal,
					rect: if box_rect.is_positive() { box_rect } else { viewport },
					cursor_rect: if cursor_rect.is_positive() { cursor_rect } else { viewport },
					should_interrupt_composition: false,
				});
			});
		}
	}

	if changed {
		cx.send(EditorCommand::UpdateBounds { new_text: state.text.clone() });
	}
	if cx.stores.document.editable_textbox.as_mut().is_some_and(|textbox| std::mem::take(&mut textbox.commit_requested)) {
		cx.send(EditorCommand::OnChangeText {
			new_text: state.text.clone(),
			is_left_or_right_click: false,
		});
	}

	editor::frame(ui.ctx(), |frame| frame.text_tool_input = Some(input));
	if has_focus {
		editor::frame(ui.ctx(), |frame| frame.text_field_focused = true);
	}
	ui.data_mut(|data| data.insert_temp(id, state));
}

fn lay_out(state: &mut TextInputState, textbox: &EditableTextbox) -> Arc<LaidOutText> {
	if let Some(laid_out) = &state.laid_out
		&& laid_out.is_of(&state.text, textbox)
	{
		return laid_out.clone();
	}

	let laid_out = Arc::new(LaidOutText::new(&state.text, textbox));
	state.laid_out = Some(laid_out.clone());
	laid_out
}

/// Lets egui's text editing widget apply what is typed, pasted, deleted, and undone. Returns whether that changed the text.
fn edit_text(ui: &mut Ui, id: Id, edit_id: Id, text: &mut String) -> bool {
	// The widget only needs a character for each of the text's, since it's never seen and the caret is moved by the artwork's layout
	let mut layouter = |ui: &Ui, text: &dyn TextBuffer, _wrap_width: f32| {
		let stand_in = text.as_str().chars().map(|character| if character == '\n' { '\n' } else { 'x' }).collect();
		let job = LayoutJob::simple(stand_in, FONT, Color32::BLACK, f32::INFINITY);
		ui.fonts_mut(|fonts| fonts.layout_job(job))
	};

	// Nothing is within its clip, which leaves the pointer to the text as it's drawn
	let mut edit_ui = ui.new_child(UiBuilder::new().id_salt(id));
	edit_ui.set_clip_rect(Rect::NOTHING);
	let output = TextEdit::multiline(text)
		.id(edit_id)
		.frame(Frame::NONE)
		.desired_rows(1)
		.layouter(&mut layouter)
		.event_filter(EventFilter {
			horizontal_arrows: true,
			vertical_arrows: true,
			tab: true,
			escape: false,
		})
		.show(&mut edit_ui);
	output.response.changed()
}

fn byte_index(text: &str, character_index: usize) -> usize {
	text.char_indices().nth(character_index).map_or(text.len(), |(index, _)| index)
}

fn character_range(text: &str, selection: &Selection) -> CCursorRange {
	let [anchor, focus] = [selection.anchor(), selection.focus()].map(|cursor| CCursor::new(text[..cursor.index()].chars().count()));
	CCursorRange::two(anchor, focus)
}

/// The selection as egui's widget has it, which keeps what more is known of it if it hasn't changed there.
fn synced_selection(ui: &Ui, edit_id: Id, laid_out: &LaidOutText, selection: Selection) -> Selection {
	let LaidOutText { text, layout, .. } = laid_out;
	let selection = selection.refresh(layout);
	let Some(range) = TextEdit::load_state(ui.ctx(), edit_id).and_then(|state| state.cursor.char_range()) else {
		return selection;
	};

	let [anchor, focus] = [range.secondary, range.primary].map(|cursor| byte_index(text, cursor.index.0));
	if (selection.anchor().index(), selection.focus().index()) == (anchor, focus) {
		return selection;
	}

	// The caret stays beside what was typed at the end of a line, unless that began a new line
	let cursor = |index: usize| {
		let affinity = if text[..index].ends_with('\n') { Affinity::Downstream } else { Affinity::Upstream };
		Cursor::from_byte_index(layout, index, affinity)
	};
	Selection::new(cursor(anchor), cursor(focus))
}

fn store_selection(ui: &Ui, edit_id: Id, text: &str, selection: &Selection) {
	let mut edit_state = TextEdit::load_state(ui.ctx(), edit_id).unwrap_or_default();
	edit_state.cursor.set_char_range(Some(character_range(text, selection)));
	edit_state.store(ui.ctx(), edit_id);
}

/// What the keyboard did in a frame.
enum KeyboardStep {
	/// Events for egui's widget to edit the text by.
	Edit(Vec<Event>),
	Preedit(String, Option<Range<usize>>),
	Move(Key, Modifiers),
}

/// Splits the events of a frame into steps, in order. The first is always an edit, even an empty one, so egui's widget is shown in every frame.
fn keyboard_steps(events: &[Event], is_mac: bool) -> Vec<KeyboardStep> {
	let mut steps = vec![KeyboardStep::Edit(Vec::new())];
	for event in events {
		if let Event::Ime(ImeEvent::Preedit { text, active_range_chars }) = event {
			steps.push(KeyboardStep::Preedit(text.clone(), active_range_chars.clone()));
			continue;
		}
		if let Event::Key { key, pressed: true, modifiers, .. } = event
			&& let Some((key, modifiers)) = caret_movement(*key, *modifiers, is_mac)
		{
			steps.push(KeyboardStep::Move(key, modifiers));
			continue;
		}
		if !matches!(event, Event::Key { pressed: true, .. } | Event::Text(_) | Event::Paste(_) | Event::Cut | Event::Copy | Event::Ime(_)) {
			continue;
		}

		if let Some(KeyboardStep::Edit(edits)) = steps.last_mut() {
			edits.push(event.clone());
		} else {
			steps.push(KeyboardStep::Edit(vec![event.clone()]));
		}
	}
	steps
}

/// The movement that a key makes, where macOS has its own for letters pressed with Control.
fn caret_movement(key: Key, modifiers: Modifiers, is_mac: bool) -> Option<(Key, Modifiers)> {
	match key {
		Key::ArrowLeft | Key::ArrowRight | Key::ArrowUp | Key::ArrowDown | Key::Home | Key::End => Some((key, modifiers)),
		_ if !is_mac || !modifiers.ctrl || modifiers.shift => None,
		Key::B => Some((Key::ArrowLeft, Modifiers::NONE)),
		Key::F => Some((Key::ArrowRight, Modifiers::NONE)),
		Key::P => Some((Key::ArrowUp, Modifiers::NONE)),
		Key::N => Some((Key::ArrowDown, Modifiers::NONE)),
		Key::A => Some((Key::Home, Modifiers::NONE)),
		Key::E => Some((Key::End, Modifiers::NONE)),
		_ => None,
	}
}

fn moved_selection(layout: &Layout<()>, selection: Selection, key: Key, modifiers: Modifiers) -> Selection {
	let extend = modifiers.shift;
	let by_word = modifiers.alt || modifiers.ctrl;
	let move_to = |index: usize| {
		let cursor = Cursor::from_byte_index(layout, index, Affinity::Downstream);
		if extend { selection.extend(cursor) } else { cursor.into() }
	};

	match key {
		Key::ArrowLeft if by_word => selection.previous_visual_word(layout, extend),
		Key::ArrowLeft if modifiers.mac_cmd => selection.line_start(layout, extend),
		Key::ArrowLeft => selection.previous_visual(layout, extend),
		Key::ArrowRight if by_word => selection.next_visual_word(layout, extend),
		Key::ArrowRight if modifiers.mac_cmd => selection.line_end(layout, extend),
		Key::ArrowRight => selection.next_visual(layout, extend),
		Key::ArrowUp if modifiers.command => move_to(0),
		Key::ArrowUp => selection.previous_line(layout, extend),
		Key::ArrowDown if modifiers.command => move_to(usize::MAX),
		Key::ArrowDown => selection.next_line(layout, extend),
		Key::Home if modifiers.ctrl => move_to(0),
		Key::Home => selection.line_start(layout, extend),
		Key::End if modifiers.ctrl => move_to(usize::MAX),
		Key::End => selection.line_end(layout, extend),
		_ => selection,
	}
}

fn transform_point(transform: Affine, point: Point) -> Pos2 {
	let point = transform * point;
	pos2(point.x as f32, point.y as f32)
}

fn screen_bounds(to_screen: Affine, size: Vec2) -> Rect {
	let bounds = to_screen.transform_rect_bbox(kurbo::Rect::new(0., 0., f64::from(size.x), f64::from(size.y)));
	Rect::from_min_max(pos2(bounds.x0 as f32, bounds.y0 as f32), pos2(bounds.x1 as f32, bounds.y1 as f32))
}

/// Places the caret and selects text where the pointer is once mapped back through the text's transform. Returns whether the text was pressed.
fn select_with_pointer(ui: &Ui, id: Id, edit_id: Id, input: &TextToolInput, bounds: Rect, laid_out: &LaidOutText, state: &mut TextInputState) -> bool {
	let response = ui.interact(bounds, id.with("pointer"), Sense::CLICK | Sense::DRAG);
	let (press, release, pointer, is_down, shift) = ui.input(|input| {
		let button = |is_press: bool| {
			input.events.iter().rev().find_map(|event| match *event {
				Event::PointerButton { pos, pressed, .. } if pressed == is_press => Some(pos),
				_ => None,
			})
		};
		(button(true), button(false), input.pointer.interact_pos(), input.pointer.any_down(), input.modifiers.shift)
	});
	let layout = &laid_out.layout;

	if let Some(press) = press {
		state.selecting = input.contains(press) && editor::last_frame(ui.ctx(), |last| last.targets_canvas(press));
	}
	let pressed_text = press.filter(|_| state.selecting);
	if let Some(press) = pressed_text {
		let count = count_press(ui, state, press);
		let Pos2 { x, y } = input.position_within(press);

		state.selection = match count {
			_ if shift => state.selection.shift_click_extension(layout, x, y),
			1 => Selection::from_point(layout, x, y),
			2 => Selection::word_from_point(layout, x, y),
			_ => Selection::hard_line_from_point(layout, x, y),
		};
		ui.memory_mut(|memory| memory.request_focus(edit_id));
	}

	// The drag may have moved on and ended since the last frame
	let dragged_to = if is_down { pointer } else { release };
	let dragged_to = dragged_to.filter(|position| state.selecting && Some(*position) != press);
	if let Some(position) = dragged_to {
		let Pos2 { x, y } = input.position_within(position);
		state.selection = state.selection.extend_to_point(layout, x, y);
	}

	if pressed_text.is_some() || dragged_to.is_some() {
		store_selection(ui, edit_id, &laid_out.text, &state.selection);
	}
	state.selecting &= is_down;

	// The bounds of a rotated box cover more than the box
	if state.selecting || (response.hovered() && pointer.is_some_and(|position| input.contains(position))) {
		ui.ctx().set_cursor_icon(CursorIcon::Text);
	}
	pressed_text.is_some()
}

/// How many presses in a row this one makes, which egui only tells on release.
fn count_press(ui: &Ui, state: &mut TextInputState, position: Pos2) -> u32 {
	let time = ui.input(|input| input.time);
	let (delay, distance) = ui.ctx().options(|options| (options.input_options.max_double_click_delay, options.input_options.max_click_dist));

	let repeated = state.last_press.filter(|last| time - last.time < delay && last.position.distance(position) < distance);
	let count = repeated.map_or(1, |last| last.count + 1);
	state.last_press = Some(Press { time, position, count });
	count
}

fn transformed_boxes(boxes: impl Iterator<Item = BoundingBox>, transform: Affine, color: Color32) -> Mesh {
	let mut mesh = Mesh::default();
	for BoundingBox { x0, y0, x1, y1 } in boxes {
		let first = mesh.vertices.len() as u32;
		for corner in [(x0, y0), (x1, y0), (x1, y1), (x0, y1)] {
			mesh.colored_vertex(transform_point(transform, corner.into()), color);
		}
		mesh.add_triangle(first, first + 1, first + 2);
		mesh.add_triangle(first, first + 2, first + 3);
	}
	mesh
}

/// The image of the text and where it goes, which is drawn again only when something about it changes.
fn drawn_text(ui: &Ui, state: &mut TextInputState, laid_out: &Arc<LaidOutText>, to_screen: Affine, viewport: Rect, color: Color32) -> Option<(Rect, TextureHandle)> {
	let pixels_per_point = ui.ctx().pixels_per_point();
	let to_pixels = Affine::scale(f64::from(pixels_per_point)) * to_screen;
	let [left, top, right, bottom] = [viewport.min.x, viewport.min.y, viewport.max.x, viewport.max.y].map(|edge| f64::from(edge * pixels_per_point));
	let viewport = kurbo::Rect::new(left, top, right, bottom).expand();

	if let Some(drawn) = &state.drawn
		&& (drawn.to_pixels, drawn.viewport, drawn.color) == (to_pixels, viewport, color)
		&& Arc::ptr_eq(&drawn.laid_out, laid_out)
	{
		return drawn.image.clone();
	}

	let image = rasterize_outlines(&laid_out.outlines, to_pixels, viewport, color).map(|(covered, image)| {
		let [left, top, right, bottom] = [covered.x0, covered.y0, covered.x1, covered.y1].map(|edge| edge as f32 / pixels_per_point);
		let rect = Rect::from_min_max(pos2(left, top), pos2(right, bottom));
		(rect, ui.ctx().load_texture("text-tool-input", image, TextureOptions::NEAREST))
	});

	state.drawn = Some(DrawnText {
		laid_out: laid_out.clone(),
		to_pixels,
		viewport,
		color,
		image: image.clone(),
	});
	image
}

fn caret_blinks_on(ui: &Ui, shown_at: f64) -> bool {
	let caret = &ui.visuals().text_cursor;
	if !caret.blink {
		return true;
	}

	let cycle = caret.on_duration + caret.off_duration;
	let time = ((ui.input(|input| input.time) - shown_at) % f64::from(cycle)) as f32;
	let on = time < caret.on_duration;
	ui.ctx().request_repaint_after_secs(if on { caret.on_duration - time } else { cycle - time });
	on
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::stores::Stores;
	use crate::theme;
	use egui::class::Classes;
	use egui::widget_style::WidgetState;
	use egui::{Context, PointerButton};
	use graphene_std::text::TextAlign;
	use graphite_editor::messages::prelude::Message;

	const VIEWPORT: Rect = Rect::from_min_max(pos2(40., 30.), pos2(840., 630.));

	fn textbox(text: &str, transform: [f64; 6]) -> EditableTextbox {
		EditableTextbox {
			text: text.into(),
			font: FALLBACK_FONT_RESOURCE.clone(),
			typesetting: TypesettingConfig { font_size: 20., ..Default::default() },
			color: "#000000".into(),
			transform,
			generation: 1,
			commit_requested: false,
		}
	}

	fn laid_out(text: &str, max_width: f64, align: TextAlign) -> LaidOutText {
		let mut textbox = textbox(text, [1., 0., 0., 1., 0., 0.]);
		textbox.typesetting.max_width = Some(max_width);
		textbox.typesetting.align = align;
		LaidOutText::new(text, &textbox)
	}

	fn caret_x(laid_out: &LaidOutText, index: usize) -> f64 {
		Cursor::from_byte_index(&laid_out.layout, index, Affinity::Upstream).geometry(&laid_out.layout, 0.).x0
	}

	fn key(key: Key) -> Event {
		Event::Key {
			key,
			physical_key: None,
			pressed: true,
			repeat: false,
			modifiers: Modifiers::NONE,
		}
	}

	fn button(position: Pos2, pressed: bool) -> Event {
		Event::PointerButton {
			pos: position,
			button: PointerButton::Primary,
			pressed,
			modifiers: Modifiers::NONE,
		}
	}

	struct Editing {
		ctx: Context,
		stores: Stores,
		commands: Vec<Message>,
		panel: Option<String>,
		ime_rect: Option<Rect>,
		underlines: Vec<f32>,
		blocked: bool,
	}

	impl Editing {
		fn new(textbox: EditableTextbox) -> Self {
			let ctx = Context::default();
			ctx.set_fonts(theme::font_definitions());
			theme::register(&ctx);
			ctx.options_mut(|options| options.input_options.surrender_focus_on = egui::SurrenderFocusOn::Presses);

			let mut stores = Stores::default();
			stores.document.editable_textbox = Some(textbox);

			let mut editing = Self {
				ctx,
				stores,
				commands: Vec::new(),
				panel: None,
				ime_rect: None,
				underlines: Vec::new(),
				blocked: false,
			};
			editing.pass(Vec::new());
			editing.pass(Vec::new());
			editing
		}

		/// Returns whether the font atlas was updated.
		fn pass(&mut self, events: Vec<Event>) -> bool {
			let focused = !events.contains(&Event::WindowFocused(false));
			let input = egui::RawInput {
				events,
				focused,
				..Default::default()
			};
			let mut output = self.ctx.run_ui(input, |ui| {
				self.blocked = crate::components::workflow::input_blocked(ui);
				if let Some(panel) = &mut self.panel {
					ui.add(TextEdit::singleline(panel).id(Id::unique("panel-name")));
				}
				let mut cx = Cx {
					stores: &mut self.stores,
					commands: &mut self.commands,
				};
				editor::frame(ui.ctx(), |frame| frame.viewport = Some(VIEWPORT));
				let style: DocumentStyle = theme::style(ui, &Classes::default(), WidgetState::Noninteractive);
				show_text_input(&mut ui.new_child(UiBuilder::new().max_rect(VIEWPORT)), &mut cx, Id::unique("document"), &style);
			});
			self.ime_rect = output.platform_output.ime.map(|ime| ime.cursor_rect);
			self.underlines = output
				.shapes
				.iter()
				.filter_map(|shape| match shape.shape {
					Shape::LineSegment { points, stroke } if points[0].y == points[1].y => Some(stroke.width),
					_ => None,
				})
				.collect();
			let updates_atlas = output.textures_delta.set.iter().any(|(id, _)| *id == egui::TextureId::default());
			output.textures_delta.clear();
			updates_atlas
		}

		/// Drags without a frame between the last movement and the release.
		fn drag(&mut self, from: Pos2, to: Pos2) {
			self.pass(vec![Event::PointerMoved(from)]);
			self.pass(vec![button(from, true)]);
			self.pass(vec![Event::PointerMoved(to), button(to, false)]);
		}

		/// Where the caret and the other end of the selection are, counted in characters.
		fn selection(&self) -> Option<(usize, usize)> {
			let edit_id = Id::unique("document").with("text-tool-input").with("edit");
			let range = TextEdit::load_state(&self.ctx, edit_id)?.cursor.char_range()?;
			Some((range.primary.index.0, range.secondary.index.0))
		}

		fn text(&self) -> String {
			editor::frame(&self.ctx, |frame| frame.text_tool_input.as_ref().unwrap().text.clone())
		}

		fn width(&self) -> f32 {
			editor::frame(&self.ctx, |frame| {
				let input = frame.text_tool_input.as_ref().expect("the text is edited");
				screen_bounds(input.from_screen.inverse(), input.size).size().max_elem()
			})
		}
	}

	#[test]
	fn the_caret_follows_the_alignment_of_the_last_line() {
		let text = "Lake Hut";
		let end = |align| caret_x(&laid_out(text, 300., align), text.len());

		let left = end(TextAlign::JustifyLeft);
		assert!(left < 200.);
		for align in [TextAlign::AlignRight, TextAlign::JustifyRight, TextAlign::JustifyAll] {
			assert!((end(align) - 300.).abs() < 0.1, "{align:?}");
		}
		for align in [TextAlign::AlignCenter, TextAlign::JustifyCenter] {
			assert!((end(align) - (300. + left) / 2.).abs() < 0.1, "{align:?}");
		}
	}

	#[test]
	fn the_space_a_line_breaks_at_doesnt_move_an_aligned_line() {
		let text = "Lake Hut";
		let width = caret_x(&laid_out(text, 300., TextAlign::AlignLeft), "Lake".len()) + 1.;
		let wrapped = laid_out(text, width, TextAlign::AlignRight);
		assert_eq!(wrapped.layout.len(), 2);
		assert!((caret_x(&wrapped, "Lake".len()) - width).abs() < 0.1);
	}

	#[test]
	fn typing_goes_where_the_arrow_keys_moved_the_caret() {
		let mut editing = Editing::new(textbox("Lake\nHut", [1., 0., 0., 1., 100., 100.]));
		assert_eq!(editing.selection(), Some((8, 0)), "all of the text starts out selected");

		editing.pass(vec![key(Key::ArrowLeft)]);
		assert_eq!(editing.selection(), Some((0, 0)));
		editing.pass(vec![key(Key::ArrowDown)]);
		assert_eq!(editing.selection(), Some((5, 5)));
		editing.pass(vec![key(Key::End)]);
		editing.pass(vec![Event::Text("s".into())]);
		assert_eq!(editing.selection(), Some((9, 9)));
		assert!(editing.commands.contains(&EditorCommand::UpdateBounds { new_text: "Lake\nHuts".into() }.into()));
	}

	#[test]
	fn keys_in_the_same_frame_are_applied_in_their_order() {
		let typed = |text: &str| Event::Text(text.into());
		let mut editing = Editing::new(textbox("", [1., 0., 0., 1., 100., 100.]));
		editing.pass(vec![typed("a"), key(Key::ArrowLeft), typed("b"), key(Key::End), typed("c")]);
		assert!(editing.commands.contains(&EditorCommand::UpdateBounds { new_text: "bac".into() }.into()));
		assert_eq!(editing.selection(), Some((3, 3)));
	}

	#[test]
	fn arrow_keys_follow_the_direction_of_right_to_left_text() {
		let mut editing = Editing::new(textbox("\u{5d0}\u{5d1}\u{5d2}", [1., 0., 0., 1., 100., 100.]));
		editing.pass(vec![key(Key::ArrowRight)]);
		assert_eq!(editing.selection(), Some((0, 0)), "the text starts at its right");
		editing.pass(vec![key(Key::ArrowLeft)]);
		assert_eq!(editing.selection(), Some((1, 1)));
	}

	#[test]
	fn dragging_along_flipped_or_rotated_text_selects_from_its_start_to_its_end() {
		let mut editing = Editing::new(textbox("Lake", [-4., 0., 0., 4., 500., 100.]));
		editing.pass(vec![key(Key::End)]);
		assert_eq!(editing.selection(), Some((4, 4)));
		let start = VIEWPORT.min + vec2(499., 148.);
		editing.drag(start, start - vec2(editing.width() - 2., 0.));
		assert_eq!(editing.selection(), Some((4, 0)), "flipped");

		let mut editing = Editing::new(textbox("Lake", [0., 4., -4., 0., 500., 100.]));
		editing.pass(vec![key(Key::End)]);
		let start = VIEWPORT.min + vec2(452., 101.);
		editing.drag(start, start + vec2(0., editing.width() - 2.));
		assert_eq!(editing.selection(), Some((4, 0)), "turned clockwise");
	}

	#[test]
	fn pressing_a_word_twice_selects_it() {
		let mut editing = Editing::new(textbox("Lake Hut", [4., 0., 0., 4., 100., 100.]));
		let start = VIEWPORT.min + vec2(105., 148.);
		editing.pass(vec![Event::PointerMoved(start)]);
		editing.pass(vec![button(start, true)]);
		editing.pass(vec![button(start, false)]);
		assert_eq!(editing.selection(), Some((0, 0)));
		editing.pass(vec![button(start, true)]);
		assert_eq!(editing.selection(), Some((4, 0)));
	}

	#[test]
	fn a_press_beside_rotated_text_within_its_bounds_is_outside_the_box() {
		let diagonal = std::f64::consts::FRAC_1_SQRT_2 * 4.;
		let editing = Editing::new(textbox("Lake", [diagonal, diagonal, -diagonal, diagonal, 400., 100.]));
		editor::frame(&editing.ctx, |frame| {
			let input = frame.text_tool_input.as_ref().expect("the text is edited");
			let bounds = screen_bounds(input.from_screen.inverse(), input.size);
			assert!(input.contains(bounds.center()));
			assert!(!input.contains(bounds.left_top() + vec2(2., 2.)));
			assert!(!input.contains(bounds.right_top() + vec2(-2., 2.)));
		});
	}

	#[test]
	fn zooming_in_adds_nothing_to_the_font_atlas() {
		let mut editing = Editing::new(textbox("Lake", [1., 0., 0., 1., 100., 100.]));
		for zoom in [10., 1000., 1e5] {
			if let Some(textbox) = &mut editing.stores.document.editable_textbox {
				textbox.transform = [zoom, 0., 0., zoom, -zoom, -zoom];
			}
			assert!(!editing.pass(Vec::new()), "zoomed to {zoom}");
		}
	}

	fn preedit(text: &str, active_range_chars: Option<Range<usize>>) -> Event {
		Event::Ime(ImeEvent::Preedit {
			text: text.into(),
			active_range_chars,
		})
	}

	fn command(code: Key) -> Event {
		let mut event = key(code);
		if let Event::Key { modifiers, .. } = &mut event {
			*modifiers = Modifiers::CTRL | Modifiers::COMMAND;
		}
		event
	}

	#[test]
	fn preedit_moves_the_candidate_anchor_but_only_commit_replaces_the_selection() {
		let mut editing = Editing::new(textbox("旧字", [1., 0., 0., 1., 100., 100.]));
		assert_eq!(editing.selection(), Some((2, 0)));
		editing.pass(vec![preedit("中wen", Some(0..1))]);
		let first = editing.ime_rect.unwrap();
		assert_eq!(editing.underlines, [1., 2.]);
		assert_eq!(editing.text(), "旧字");
		assert!(editor::frame(&editing.ctx, |frame| frame.text_field_selection.is_none()));
		editing.pass(vec![preedit("中wen", Some(1..4))]);
		assert!(editing.ime_rect.unwrap().left() > first.left());
		assert!(editing.commands.is_empty());

		editing.pass(vec![preedit("", None)]);
		assert_eq!(editing.selection(), Some((2, 0)));
		assert_eq!(editing.text(), "旧字");
		assert!(editing.underlines.is_empty());
		assert!(editing.commands.is_empty());
		editing.pass(vec![preedit("zhong", None), Event::Ime(ImeEvent::Commit("画布中文".into()))]);
		assert_eq!(editing.text(), "画布中文");
		assert_eq!(editing.selection(), Some((4, 4)));
		assert_eq!(editing.commands, [Message::from(EditorCommand::UpdateBounds { new_text: "画布中文".into() })]);
		editing.pass(vec![command(Key::Z)]);
		assert_eq!(editing.text(), "旧字");
	}

	#[test]
	fn switching_layers_resets_undo_and_moving_the_caret_is_not_an_edit() {
		let mut editing = Editing::new(textbox("old", [1., 0., 0., 1., 100., 100.]));
		editing.pass(vec![Event::Text("first".into())]);
		let layer = editing.stores.document.editable_textbox.as_mut().unwrap();
		layer.text = "第二层".into();
		layer.generation += 1;
		editing.pass(vec![]);
		editing.pass(vec![command(Key::Z)]);
		assert_eq!(editing.text(), "第二层");
		editing.pass(vec![Event::Text("abc".into())]);
		editing.pass(vec![key(Key::ArrowLeft)]);
		editing.pass(vec![command(Key::Z)]);
		assert_eq!(editing.text(), "第二层");
	}

	#[test]
	fn a_panel_owns_its_ime_and_shortcuts_until_focus_returns_to_the_canvas() {
		let mut editing = Editing::new(textbox("Lake", [1., 0., 0., 1., 100., 100.]));
		let panel = Id::unique("panel-name");
		editing.panel = Some(String::new());
		editing.pass(vec![preedit("hu", None)]);
		editing.ctx.memory_mut(|memory| memory.request_focus(panel));
		editing.pass(vec![preedit("mian", None)]);
		assert!(editing.ctx.memory(|memory| memory.has_focus(panel)));
		assert!(editing.ime_rect.unwrap().top() < VIEWPORT.top());
		editing.stores.document.editable_textbox.as_mut().unwrap().generation += 1;
		editing.pass(vec![Event::Ime(ImeEvent::Commit("面板".into()))]);
		assert_eq!(editing.panel.as_deref(), Some("面板"));
		assert_eq!(editing.text(), "Lake");
		assert!(editing.blocked);

		let point = VIEWPORT.min + vec2(101., 110.);
		editing.pass(vec![Event::PointerMoved(point)]);
		editing.pass(vec![button(point, true)]);
		editing.pass(vec![button(point, false)]);
		assert!(editing.ime_rect.unwrap().top() > VIEWPORT.top());
		for key_code in [Key::F5, Key::F6, Key::F7, Key::F8, Key::F9] {
			let mut event = key(key_code);
			editing.pass(vec![event.clone()]);
			assert!(editing.blocked);
			if let Event::Key { modifiers, .. } = &mut event {
				*modifiers = Modifiers::SHIFT;
			}
			editing.pass(vec![event]);
			assert!(editing.blocked);
		}
		editing.pass(vec![preedit("hua", None)]);
		editing.pass(vec![Event::Ime(ImeEvent::Commit("画".into()))]);
		assert_eq!(editing.text(), "画Lake");
		assert_eq!(editing.panel.as_deref(), Some("面板"));
	}

	#[test]
	fn a_commit_just_before_blur_is_kept_and_late_input_is_ignored() {
		let mut editing = Editing::new(textbox("old", [1., 0., 0., 1., 100., 100.]));
		editing.pass(vec![preedit("zi", None)]);
		editing.pass(vec![Event::Ime(ImeEvent::Commit("字".into())), Event::WindowFocused(false), Event::Text("late".into())]);
		assert_eq!(editing.text(), "字");
		assert!(editing.ime_rect.is_none());
	}

	#[test]
	fn a_window_blur_cancels_preedit_before_the_editor_finishes_text() {
		let mut editing = Editing::new(textbox("原文", [1., 0., 0., 1., 100., 100.]));
		editing.pass(vec![preedit("yuan", None)]);
		editing.stores.document.editable_textbox.as_mut().unwrap().commit_requested = true;
		editing.pass(vec![Event::WindowFocused(false), preedit("", None)]);
		assert!(editing.ime_rect.is_none());
		assert_eq!(
			editing.commands,
			[Message::from(EditorCommand::OnChangeText {
				new_text: "原文".into(),
				is_left_or_right_click: false
			})]
		);
	}
}
