mod ai_workbench;
mod consts;
mod input;

pub use ai_workbench::{AiActivityEntry, AiCandidate, AiCandidateStatus, AiConnectionState, AiGuardOutcome, AiScopeSummary, AiWorkbenchAction, AiWorkbenchSnapshot};
pub use consts::{MULTICLICK_ALLOWED_TRAVEL, MULTICLICK_TIMEOUT, PINCH_ZOOM_SPEED, SCROLL_LINE_HEIGHT, SCROLL_LINE_WIDTH, TOUCHPAD_SCROLL_SPEED};
pub use input::{
	DragAction, ImeAction, InputEvent, InputEventBuilder, InputEventKind, KeyAction, Modifiers, MouseButton, Pen, PointerAction, PointerInputEventBuilder, PointerPosition, UnknownPosition,
};

use winit::dpi::{PhysicalPosition, PhysicalSize};

/// A display preference, independent of the document's artwork and export settings.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum CanvasBackground {
	#[default]
	DarkChecker,
	DarkStage,
	MidGray,
	Paper,
}

impl CanvasBackground {
	pub const fn colors(self) -> [[u8; 3]; 2] {
		match self {
			Self::DarkChecker => [[0x2c, 0x30, 0x36], [0x34, 0x39, 0x40]],
			Self::DarkStage => [[0x23, 0x26, 0x2b]; 2],
			Self::MidGray => [[0x80; 3]; 2],
			Self::Paper => [[0xfa, 0xf9, 0xf5]; 2],
		}
	}
}

/// A part of the window, in physical pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WindowArea {
	pub position: PhysicalPosition<f64>,
	pub size: PhysicalSize<f64>,
}

impl WindowArea {
	pub fn contains(&self, position: PhysicalPosition<f64>) -> bool {
		let (x, y) = (position.x - self.position.x, position.y - self.position.y);
		(0.0..=self.size.width).contains(&x) && (0.0..=self.size.height).contains(&y)
	}
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Cursor {
	Icon(winit::cursor::CursorIcon),
	Custom { rgba: Vec<u8>, width: u16, height: u16, hotspot_x: u16, hotspot_y: u16 },
	None,
}

impl From<winit::cursor::CursorIcon> for Cursor {
	fn from(icon: winit::cursor::CursorIcon) -> Self {
		Cursor::Icon(icon)
	}
}
