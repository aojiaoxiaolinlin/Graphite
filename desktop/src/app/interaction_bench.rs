//! Driver controls compiled only for the live interaction benchmark.

use super::{App, DVec2, DesktopWrapperMessage, InputEvent, IpcError, UiBackend, UiCommand, benchmark};
use benchmark::{AnimationMessage, NavigationMessage, WorkspaceMessage};
use serde_json::{Value, json};
use winit::dpi::PhysicalPosition;
use winit::event::MouseButton;

impl App {
	pub(super) fn benchmark_command(&mut self, method: &str, params: Value) -> Result<Value, IpcError> {
		let message = match method {
			"bench_open" => WorkspaceMessage::ToggleTimelinePanelOpen.into(),
			"bench_zoom" => NavigationMessage::CanvasZoomSet { zoom_factor: 5. }.into(),
			"bench_play" => AnimationMessage::EnableLivePreview.into(),
			"bench_info" => {
				let origin = self.desktop_wrapper.document_point_to_viewport(DVec2::ZERO)?;
				let unit = self.desktop_wrapper.document_point_to_viewport(DVec2::X)?;
				let adapter = self.wgpu_executor.context().adapter.get_info();
				let surface = self.render_state.as_ref().ok_or_else(|| IpcError::invalid_params("Surface not ready"))?.surface_configuration();
				return Ok(json!({
					"window": [self.window_size.width, self.window_size.height], "scale": self.window_scale,
					"zoom": unit.distance(origin), "ruler": benchmark::RULER.lock().unwrap().is_some(),
					"presentMode": format!("{:?}", surface.present_mode),
					"monotonic": *benchmark::MONOTONIC,
					"adapter": adapter.name, "driver": adapter.driver_info, "backend": format!("{:?}", adapter.backend),
				}));
			}
			"bench_drag" => {
				let lane = benchmark::RULER.lock().unwrap().ok_or_else(|| IpcError::invalid_params("Timeline not ready"))?;
				let fraction = params["fraction"]
					.as_f64()
					.filter(|x| (0.0..=1.).contains(x))
					.ok_or_else(|| IpcError::invalid_params("Invalid ruler position"))?;
				let x = f64::from(lane.left()) + fraction * f64::from(lane.width());
				let pointer = InputEvent::pointer().position(PhysicalPosition::new(x * self.window_scale, f64::from(lane.center().y) * self.window_scale));
				let event = match params["action"].as_str() {
					Some("down") => pointer.pressed(MouseButton::Left, 1),
					Some("move") => pointer.moved(),
					Some("up") => pointer.released(MouseButton::Left, 1),
					_ => return Err(IpcError::invalid_params("Invalid ruler action")),
				};
				self.ui.send(UiCommand::Input(event.shift(true).build()));
				return Ok(Value::Null);
			}
			"bench_trace" => return Ok(json!(benchmark::take_trace())),
			_ => return Err(IpcError::invalid_params("Unknown benchmark command")),
		};
		self.dispatch_desktop_wrapper_message(DesktopWrapperMessage::FromUi(Box::new(message)));
		Ok(Value::Null)
	}
}
