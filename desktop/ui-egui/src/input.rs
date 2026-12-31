use crate::managers::file_drop::IncomingDrag;
use crate::utility_functions::keyboard_entry::{localized_scan_code, modifier_keys};
use egui::{Event, ImeEvent, InputState, Key as EguiKey, Modifiers as EguiModifiers, MouseWheelUnit, PointerButton, Pos2, pos2, vec2};
use graphite_desktop_ui_types::{
	DragAction, ImeAction, InputEvent, InputEventKind, KeyAction, Modifiers, MouseButton, PINCH_ZOOM_SPEED, Pen, PointerAction, SCROLL_LINE_HEIGHT, SCROLL_LINE_WIDTH, TOUCHPAD_SCROLL_SPEED,
};
use graphite_editor::messages::input_mapper::utility_types::keyboard::ModifierKeys;
use graphite_editor::messages::input_mapper::utility_types::pointer::MouseKeys;
use winit::keyboard::{Key, NamedKey, PhysicalKey};

#[derive(Default)]
pub(crate) struct InputTranslator {
	pub(crate) events: Vec<Event>,
	/// The host's click count for each of the presses and releases in the events.
	pub(crate) click_counts: Vec<u32>,
	pub(crate) incoming_drag: Option<IncomingDrag>,
	pub(crate) window_unfocused: bool,
	/// The pen that made the latest pointer event, if it was one.
	pub(crate) pen: Option<Pen>,
	modifiers: EguiModifiers,
	pointer: Option<Pos2>,
	buttons: MouseKeys,
	/// True while an IME preedit composition is active, suppressing editor shortcut translation.
	ime_composing: bool,
}

pub(crate) enum Translated {
	PointerMoved {
		position: Pos2,
		buttons: MouseKeys,
		modifiers: ModifierKeys,
		observe_only: bool,
	},
	PointerPressed {
		position: Pos2,
		button: MouseButton,
		buttons: MouseKeys,
		modifiers: ModifierKeys,
		observe_only: bool,
	},
	PointerReleased {
		position: Pos2,
		button: MouseButton,
		buttons: MouseKeys,
		count: u32,
		modifiers: ModifierKeys,
		observe_only: bool,
	},
	PointerLeft,
	Scrolled {
		position: Pos2,
		x: f64,
		y: f64,
		/// Whether this is the momentum of a scroll after the fingers lifted.
		coasting: bool,
		buttons: MouseKeys,
		modifiers: ModifierKeys,
	},
	/// A scroll or pinch over the canvas that the editor was told of directly.
	CanvasScrolled,
	Key {
		name: Option<String>,
		down: bool,
		repeat: bool,
		modifiers: ModifierKeys,
	},
}

impl InputTranslator {
	/// Returns whether an IME preedit composition is currently active.
	#[allow(dead_code)]
	pub(crate) fn is_ime_composing(&self) -> bool {
		self.ime_composing
	}

	pub(crate) fn translate(&mut self, input: InputEvent, scale: f32) -> Option<Translated> {
		let InputEvent { kind, modifiers } = input;
		let observe_only = modifiers.num_lock;
		let keys = modifier_keys(&modifiers);
		let new_modifiers = egui_modifiers(&modifiers);
		if new_modifiers != self.modifiers {
			self.modifiers = new_modifiers;
			self.events.push(Event::ModifiersChanged(new_modifiers));
		}

		match kind {
			InputEventKind::Pointer { position, action, pen } => {
				self.pen = pen;
				let position = position.map(|position| pos2(position.x as f32 / scale, position.y as f32 / scale));
				if let Some(position) = position {
					self.pointer = Some(position);
				}
				let at = position.or(self.pointer).unwrap_or(Pos2::ZERO);
				match action {
					PointerAction::Move | PointerAction::Enter => {
						self.events.push(Event::PointerMoved(at));
						Some(Translated::PointerMoved {
							position: at,
							buttons: self.buttons,
							modifiers: keys,
							observe_only,
						})
					}
					PointerAction::Exit => {
						self.pointer = None;
						self.events.push(Event::PointerGone);
						Some(Translated::PointerLeft)
					}
					PointerAction::Press { button, count } => {
						self.buttons.insert(mouse_key(button));
						if let Some(button) = egui_button(button) {
							self.events.push(Event::PointerButton {
								pos: at,
								button,
								pressed: true,
								modifiers: egui_button_modifiers(&modifiers),
							});
							self.click_counts.push(count);
						}
						Some(Translated::PointerPressed {
							position: at,
							button,
							buttons: self.buttons,
							modifiers: keys,
							observe_only,
						})
					}
					PointerAction::Release { button, count } => {
						self.buttons.remove(mouse_key(button));
						if let Some(button) = egui_button(button) {
							self.events.push(Event::PointerButton {
								pos: at,
								button,
								pressed: false,
								modifiers: egui_button_modifiers(&modifiers),
							});
							self.click_counts.push(count);
						}
						Some(Translated::PointerReleased {
							position: at,
							button,
							buttons: self.buttons,
							count,
							modifiers: keys,
							observe_only,
						})
					}
					PointerAction::ScrollLines { x, y } => {
						let (x, y) = self.wheel(x * SCROLL_LINE_WIDTH, y * SCROLL_LINE_HEIGHT, new_modifiers);
						Some(Translated::Scrolled {
							position: at,
							x: -x,
							y: -y,
							coasting: false,
							buttons: self.buttons,
							modifiers: keys,
						})
					}
					PointerAction::ScrollPixels { x, y, coasting } => {
						let speed = TOUCHPAD_SCROLL_SPEED / f64::from(scale);
						let (x, y) = self.wheel(x * speed, y * speed, new_modifiers);
						Some(Translated::Scrolled {
							position: at,
							x: -x,
							y: -y,
							coasting,
							buttons: self.buttons,
							modifiers: keys,
						})
					}
					PointerAction::ScrollCanvas => Some(Translated::CanvasScrolled),
					PointerAction::Zoom(delta) => {
						if !delta.is_normal() {
							return None;
						}
						self.events.push(Event::Zoom((delta as f32).exp()));
						Some(Translated::Scrolled {
							position: at,
							x: 0.,
							y: -delta * PINCH_ZOOM_SPEED,
							coasting: false,
							buttons: self.buttons,
							modifiers: keys | ModifierKeys::CONTROL,
						})
					}
				}
			}
			InputEventKind::Key {
				key,
				key_without_modifiers,
				physical_key,
				text,
				action,
				..
			} => {
				// While an IME preedit composition is active, do not route raw keys to editor
				// shortcuts or inject duplicate Text events into egui.
				if self.ime_composing {
					return None;
				}
				let down = action != KeyAction::Release;
				let repeat = action == KeyAction::Repeat;
				let egui_key = egui_key(&key_without_modifiers).or_else(|| egui_key(&key));
				// This is a shortcut for cutting, but egui would delete the text ahead of that on Linux
				let cuts = cfg!(not(target_os = "macos")) && egui_key == Some(EguiKey::Delete) && new_modifiers == EguiModifiers::SHIFT;
				if let Some(egui_key) = egui_key.filter(|_| !cuts) {
					self.events.push(Event::Key {
						key: egui_key,
						physical_key: None,
						pressed: down,
						repeat,
						modifiers: new_modifiers,
					});
				}
				if down
					&& !modifiers.control
					&& !modifiers.meta
					&& let Some(text) = text
					&& text.chars().all(is_printable)
				{
					self.events.push(Event::Text(text.to_string()));
				}
				Some(Translated::Key {
					name: match physical_key {
						PhysicalKey::Code(code) => Some(localized_scan_code(code, &key)),
						PhysicalKey::Unidentified(_) => None,
					},
					down,
					repeat,
					modifiers: if down { keys | modifier_of_key(&key) } else { keys - modifier_of_key(&key) },
				})
			}
			InputEventKind::WindowFocused(focused) => {
				self.window_unfocused = !focused;
				self.events.push(Event::WindowFocused(focused));
				if !focused {
					// Egui lets go of its modifiers too
					self.modifiers = EguiModifiers::default();
					if std::mem::take(&mut self.ime_composing) {
						self.events.push(Event::Ime(ImeEvent::Preedit {
							text: String::new(),
							active_range_chars: None,
						}));
					}
				}
				None
			}
			InputEventKind::Ime(action) => {
				match action {
					ImeAction::Enabled | ImeAction::DeleteSurrounding { .. } => {}
					ImeAction::Preedit { text, cursor_range } => {
						let active_range_chars = byte_range_to_char_range(&text, cursor_range);
						self.ime_composing = !text.is_empty();
						self.events.push(Event::Ime(ImeEvent::Preedit { text, active_range_chars }));
					}
					ImeAction::Commit(text) => {
						self.ime_composing = false;
						self.events.push(Event::Ime(ImeEvent::Commit(text)));
					}
					ImeAction::Disabled => {
						if std::mem::take(&mut self.ime_composing) {
							self.events.push(Event::Ime(ImeEvent::Preedit {
								text: String::new(),
								active_range_chars: None,
							}));
						}
					}
				}
				None
			}
			InputEventKind::Drag(action) => {
				self.incoming_drag = match action {
					DragAction::Over { position, has_files } => Some(IncomingDrag {
						position: pos2(position.x as f32 / scale, position.y as f32 / scale),
						has_files,
					}),
					DragAction::End => None,
				};
				None
			}
		}
	}

	fn wheel(&mut self, x: f64, y: f64, modifiers: EguiModifiers) -> (f64, f64) {
		self.events.push(Event::MouseWheel {
			unit: MouseWheelUnit::Point,
			delta: vec2(x as f32, y as f32),
			phase: egui::TouchPhase::Move,
			modifiers,
			source: egui::MouseWheelSource::Unknown,
		});
		(x, y)
	}
}

pub(crate) fn window_lost_focus(input: &InputState) -> bool {
	input.events.contains(&Event::WindowFocused(false))
}

fn is_printable(character: char) -> bool {
	!character.is_control() && !matches!(character, '\u{E000}'..='\u{F8FF}' | '\u{F0000}'..='\u{FFFFD}' | '\u{100000}'..='\u{10FFFD}')
}

fn egui_modifiers(modifiers: &Modifiers) -> EguiModifiers {
	EguiModifiers {
		alt: modifiers.alt,
		ctrl: modifiers.control,
		shift: modifiers.shift,
		mac_cmd: cfg!(target_os = "macos") && modifiers.meta,
		command: if cfg!(target_os = "macos") { modifiers.meta } else { modifiers.control },
	}
}

/// The Windows or Super key is only told along with a button, as Command, because in general egui expects that only on a Mac.
fn egui_button_modifiers(modifiers: &Modifiers) -> EguiModifiers {
	EguiModifiers {
		mac_cmd: modifiers.meta,
		..egui_modifiers(modifiers)
	}
}

fn modifier_of_key(key: &Key) -> ModifierKeys {
	match key {
		Key::Named(NamedKey::Shift) => ModifierKeys::SHIFT,
		Key::Named(NamedKey::Control) => ModifierKeys::CONTROL,
		Key::Named(NamedKey::Alt) => ModifierKeys::ALT,
		Key::Named(NamedKey::Meta) => ModifierKeys::META_OR_COMMAND,
		_ => ModifierKeys::empty(),
	}
}

pub(crate) fn egui_button(button: MouseButton) -> Option<PointerButton> {
	match button {
		MouseButton::Left => Some(PointerButton::Primary),
		MouseButton::Right => Some(PointerButton::Secondary),
		MouseButton::Middle => Some(PointerButton::Middle),
		MouseButton::Unknown => None,
	}
}

pub(crate) fn mouse_key(button: MouseButton) -> MouseKeys {
	match button {
		MouseButton::Left => MouseKeys::LEFT,
		MouseButton::Right => MouseKeys::RIGHT,
		MouseButton::Middle => MouseKeys::MIDDLE,
		MouseButton::Unknown => MouseKeys::empty(),
	}
}

fn egui_key(key: &Key) -> Option<EguiKey> {
	match key {
		Key::Named(named) => match named {
			NamedKey::ArrowDown => Some(EguiKey::ArrowDown),
			NamedKey::ArrowLeft => Some(EguiKey::ArrowLeft),
			NamedKey::ArrowRight => Some(EguiKey::ArrowRight),
			NamedKey::ArrowUp => Some(EguiKey::ArrowUp),
			NamedKey::Escape => Some(EguiKey::Escape),
			NamedKey::Tab => Some(EguiKey::Tab),
			NamedKey::Backspace => Some(EguiKey::Backspace),
			NamedKey::Enter => Some(EguiKey::Enter),
			NamedKey::Insert => Some(EguiKey::Insert),
			NamedKey::Delete => Some(EguiKey::Delete),
			NamedKey::Home => Some(EguiKey::Home),
			NamedKey::End => Some(EguiKey::End),
			NamedKey::PageUp => Some(EguiKey::PageUp),
			NamedKey::PageDown => Some(EguiKey::PageDown),
			NamedKey::F1 => Some(EguiKey::F1),
			NamedKey::F2 => Some(EguiKey::F2),
			NamedKey::F3 => Some(EguiKey::F3),
			NamedKey::F4 => Some(EguiKey::F4),
			NamedKey::F5 => Some(EguiKey::F5),
			NamedKey::F6 => Some(EguiKey::F6),
			NamedKey::F7 => Some(EguiKey::F7),
			NamedKey::F8 => Some(EguiKey::F8),
			NamedKey::F9 => Some(EguiKey::F9),
			NamedKey::F10 => Some(EguiKey::F10),
			NamedKey::F11 => Some(EguiKey::F11),
			NamedKey::F12 => Some(EguiKey::F12),
			_ => None,
		},
		Key::Character(text) => EguiKey::from_name(text),
		_ => None,
	}
}

/// Convert a UTF-8 byte range `(start, end)` from winit's `Ime::Preedit` into a char-index range
/// suitable for `egui::ImeEvent::Preedit`. Returns `None` if offsets are out of bounds or not on
/// UTF-8 character boundaries.
pub(crate) fn byte_range_to_char_range(text: &str, byte_range: Option<(usize, usize)>) -> Option<std::ops::Range<usize>> {
	let (start, end) = byte_range?;
	if start > end || end > text.len() || !text.is_char_boundary(start) || !text.is_char_boundary(end) {
		return None;
	}
	let start_char = text[..start].chars().count();
	let end_char = start_char + text[start..end].chars().count();
	Some(start_char..end_char)
}

#[cfg(test)]
mod tests {
	use super::*;
	use winit::keyboard::{KeyCode, KeyLocation, SmolStr};

	fn key_event(code: KeyCode, ch: &str) -> InputEvent {
		InputEvent {
			kind: InputEventKind::Key {
				key: Key::Character(SmolStr::new(ch)),
				key_without_modifiers: Key::Character(SmolStr::new(ch)),
				physical_key: PhysicalKey::Code(code),
				location: KeyLocation::Standard,
				text: Some(SmolStr::new(ch)),
				action: KeyAction::Press,
			},
			modifiers: Modifiers::default(),
		}
	}

	#[test]
	fn ime_preedit_and_commit_translate_to_egui_and_guard_shortcuts() {
		let mut translator = InputTranslator::default();

		// Normal key press before IME composition routes as a shortcut key.
		let before = translator.translate(key_event(KeyCode::KeyV, "v"), 1.0);
		assert!(matches!(before, Some(Translated::Key { down: true, .. })));
		translator.events.clear();

		// Multi-byte UTF-8 preedit: "中文" (6 bytes, 2 chars), cursor after first char (bytes 3..6 -> chars 1..2).
		let preedit = InputEvent::ime(ImeAction::Preedit {
			text: "中文".to_string(),
			cursor_range: Some((3, 6)),
		})
		.build();
		assert!(translator.translate(preedit, 1.0).is_none());
		assert!(translator.is_ime_composing());
		assert_eq!(
			translator.events,
			vec![Event::Ime(ImeEvent::Preedit {
				text: "中文".to_string(),
				active_range_chars: Some(1..2),
			})]
		);

		// Raw key presses while composing must not leak into editor shortcut routing.
		translator.events.clear();
		assert!(translator.translate(key_event(KeyCode::KeyV, "v"), 1.0).is_none());
		assert!(translator.events.is_empty());

		// Committing text ends composition and emits egui::ImeEvent::Commit.
		let commit = InputEvent::ime(ImeAction::Commit("中文".to_string())).build();
		assert!(translator.translate(commit, 1.0).is_none());
		assert!(!translator.is_ime_composing());
		assert_eq!(translator.events, vec![Event::Ime(ImeEvent::Commit("中文".to_string()))]);

		// Shortcut routing resumes immediately after commit.
		let after = translator.translate(key_event(KeyCode::KeyV, "v"), 1.0);
		assert!(matches!(after, Some(Translated::Key { down: true, .. })));
	}

	#[test]
	fn empty_preedit_disable_and_blur_clear_ime_composition() {
		let mut translator = InputTranslator::default();

		let start = InputEvent::ime(ImeAction::Preedit {
			text: "nihao".to_string(),
			cursor_range: Some((0, 5)),
		})
		.build();
		translator.translate(start, 1.0);
		assert!(translator.is_ime_composing());

		// Empty preedit dismisses composition.
		translator.translate(InputEvent::ime(ImeAction::Preedit { text: String::new(), cursor_range: None }).build(), 1.0);
		assert!(!translator.is_ime_composing());

		// Disabled clears active composition and notifies egui with empty preedit.
		translator.translate(
			InputEvent::ime(ImeAction::Preedit {
				text: "ni".to_string(),
				cursor_range: None,
			})
			.build(),
			1.0,
		);
		translator.events.clear();
		translator.translate(InputEvent::ime(ImeAction::Disabled).build(), 1.0);
		assert!(!translator.is_ime_composing());
		assert_eq!(
			translator.events,
			vec![Event::Ime(ImeEvent::Preedit {
				text: String::new(),
				active_range_chars: None,
			})]
		);

		// Losing window focus also clears composition.
		translator.translate(
			InputEvent::ime(ImeAction::Preedit {
				text: "hao".to_string(),
				cursor_range: None,
			})
			.build(),
			1.0,
		);
		translator.translate(InputEvent::window_focused(false).build(), 1.0);
		assert!(!translator.is_ime_composing());
	}

	#[test]
	fn ime_enabled_without_preedit_preserves_single_key_and_combo_shortcuts() {
		let mut translator = InputTranslator::default();

		// Enabling IME on focus must not block single-key or modifier shortcuts while not composing.
		assert!(translator.translate(InputEvent::ime(ImeAction::Enabled).build(), 1.0).is_none());
		assert!(!translator.is_ime_composing());

		let single = translator.translate(key_event(KeyCode::KeyP, "p"), 1.0);
		assert!(matches!(single, Some(Translated::Key { down: true, .. })));

		let mut combo_event = key_event(KeyCode::KeyZ, "z");
		combo_event.modifiers.control = true;
		let combo = translator.translate(combo_event, 1.0);
		assert!(matches!(
			combo,
			Some(Translated::Key {
				down: true,
				modifiers,
				..
			}) if modifiers.contains(ModifierKeys::CONTROL)
		));
	}
}
