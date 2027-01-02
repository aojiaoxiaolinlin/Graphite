use graphite_desktop_ui_types::{InputEventKind, PointerAction};
use rand::RngExt;
use rfd::AsyncFileDialog;
use std::cell::Cell;
use std::fs;
use std::io::Read;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant, UNIX_EPOCH};
use winit::application::ApplicationHandler;
use winit::data_transfer::{DataTransferId, TypeHint};
use winit::dpi::{PhysicalPosition, PhysicalSize};
use winit::event::{ElementState, MouseButton, PointerSource, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, DndAction, EventLoop};
use winit::keyboard::{Key, NamedKey};
use winit::window::WindowId;

use crate::ai_workbench::{self, AiWorkbenchHost};
use crate::data_transfer::{self, TransferReads, TransferTarget};
use crate::dirs;
use crate::event::{AppEvent, AppEventScheduler};
use crate::frame_clock::{FrameClock, FrameTick};
use crate::input::{InputState, PressHold};
use crate::mcp_ipc::{self, McpIpcConfig, McpIpcHandle, McpIpcRequest};
use crate::persist;
use crate::preferences;
use crate::render::{RenderError, RenderState, ViewportBounds};
use crate::spawner::TokioSpawner;
use crate::ui::{AiWorkbenchAction, InputEvent, Ui, UiBackend, UiCommand};
use crate::window::Window;
use crate::wrapper::mcp_ipc::{IpcDispatchOutcome, IpcError};
use crate::wrapper::messages::{DataTransfer, DataTransferItem, DataType, DesktopFrontendMessage, DesktopWrapperMessage, DocumentId, FrontendMessage, IngestAction, InputMessage, RawData, SaveFileDialogContext};
use crate::wrapper::{DesktopWrapper, FolderStore, MmapResourceStorage, WgpuContext, WgpuExecutor, WgpuFeatures};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use glam::{DVec2, UVec2};
use std::collections::{BTreeMap, VecDeque};
use std::io::Write as _;
use tokio::sync::oneshot;

mod frame_pacer;
use frame_pacer::FramePacer;
#[cfg(feature = "interaction-bench")]
mod interaction_bench;
#[cfg(feature = "interaction-bench")]
use graphite_desktop_ui_egui::benchmark;

/// How far the pointer moves before a press on the title bar drags the window, in logical pixels.
const WINDOW_DRAG_THRESHOLD: f64 = 4.;

pub(crate) struct App {
	render_state: Option<RenderState>,
	wgpu_executor: WgpuExecutor,
	window: Option<Window>,
	window_scale: f64,
	window_size: PhysicalSize<u32>,
	window_maximized: bool,
	window_fullscreen: bool,
	window_pending_drag: bool,
	left_press_position: Option<PhysicalPosition<f64>>,
	/// Where the pointer is in the window while dragging it, which stays the same as the window follows.
	window_drag_position: Option<PhysicalPosition<f64>>,
	transfer_reads: TransferReads,
	incoming_drag: Option<IncomingDrag>,
	input_state: InputState,
	press_hold: PressHold,
	app_event_receiver: Receiver<AppEvent>,
	app_event_scheduler: AppEventScheduler,
	desktop_wrapper: DesktopWrapper,
	runtime_command_sender: Sender<RuntimeCommand>,
	frame_clock: FrameClock,
	frame_pacer: FramePacer,
	/// More than one means the system is running its own loop, like Windows does while the window is moved or resized, which never gets to `about_to_wait`.
	ticks_since_wait: u32,
	ui: Ui,
	ui_initialized: bool,
	ui_frame_received: bool,
	ui_startup_buffer: Vec<Vec<FrontendMessage>>,
	pending_playheads: BTreeMap<DocumentId, u64>,
	animation_frame_pending: bool,
	preferences: preferences::DesktopPreferences,
	locale: String,
	launch_documents: Option<Vec<PathBuf>>,
	async_runtime_handle: tokio::runtime::Handle,
	mcp_ipc_default_config: Option<McpIpcConfig>,
	mcp_ipc_handle: Option<McpIpcHandle>,
	ai_workbench: AiWorkbenchHost,
	pending_mcp_requests: VecDeque<McpIpcRequest>,
	active_mcp_ipc: Option<PendingMcpIpc>,
	viewport_frames_bound: u64,
	viewport_frame_presented: u64,
	window_frames_presented: u64,
	runtime_updates_sent: u64,
	runtime_updates_completed: u64,
	animation_views_sent: u64,
	animation_panels_sent: u64,
	playhead_updates_sent: u64,
	viewport_logical_offset: DVec2,
	exiting: bool,
	exit_reason: ExitReason,
}

struct McpActivityTrack {
	method: String,
	request_id: Option<String>,
	params: serde_json::Value,
	revision_before: Option<String>,
	history_len_before: usize,
	accepted_candidate_id: Option<String>,
}

struct PendingMcpIpc {
	kind: PendingMcpKind,
	track: Option<McpActivityTrack>,
	reply: Option<oneshot::Sender<Result<serde_json::Value, IpcError>>>,
}

enum PendingMcpKind {
	WaitOpen {
		previous: Option<DocumentId>,
	},
	WaitSnapshot,
	WaitOutcome {
		outcome: serde_json::Value,
	},
	WaitSave {
		path: PathBuf,
		saved_bytes: Option<usize>,
	},
	WaitExportPng {
		path: Option<PathBuf>,
		png_bytes: Option<Vec<u8>>,
	},
	WaitPresented {
		expected_revision: String,
		min_viewport_frame: u64,
		min_presented_frame: u64,
		runtime_sync_seq: Option<u64>,
		sample_document_point: Option<DVec2>,
	},
}

impl App {
	pub(crate) fn init() {
		Window::init();
	}

	pub(crate) fn new(
		ui: Ui,
		wgpu_context: WgpuContext,
		app_event_receiver: Receiver<AppEvent>,
		app_event_scheduler: AppEventScheduler,
		preferences: preferences::DesktopPreferences,
		launch_documents: Vec<PathBuf>,
		mcp_ipc_config: Option<McpIpcConfig>,
	) -> Self {
		let ctrlc_app_event_scheduler = app_event_scheduler.clone();
		ctrlc::set_handler(move || {
			tracing::info!("Termination signal received, exiting...");
			ctrlc_app_event_scheduler.schedule(AppEvent::Exit);
		})
		.expect("Error setting Ctrl-C handler");

		let (runtime_command_sender, start_render_receiver) = std::sync::mpsc::channel();

		let async_runtime = tokio::runtime::Builder::new_multi_thread()
			.thread_name("graphite-async")
			.enable_all()
			.build()
			.expect("failed to construct tokio runtime");
		let async_runtime_handle = async_runtime.handle().clone();

		let mcp_ipc_default_config = mcp_ipc_config.clone();
		let mcp_ipc_handle = mcp_ipc_config.and_then(|config| match mcp_ipc::start(&async_runtime_handle, config, app_event_scheduler.clone()) {
			Ok(handle) => Some(handle),
			Err(err) => {
				tracing::error!("Failed to start MCP IPC listener: {err}");
				None
			}
		});
		let initial_mcp_config_json = mcp_ipc::build_client_mcp_config_json(
			&mcp_ipc::resolve_mcp_binary_path(),
			mcp_ipc_handle.as_ref().and_then(McpIpcHandle::discovery_path),
		);

		let resource_storage = MmapResourceStorage::new(dirs::app_resources_dir()).expect("Failed to initialize on-disk resource storage");

		let wake_scheduler = app_event_scheduler.clone();
		let editor_wake = move || {
			wake_scheduler.schedule(AppEvent::DesktopWrapperMessage(DesktopWrapperMessage::Wake));
		};
		let runtime_wake_sender = runtime_command_sender.clone();
		let runtime_wake = move || {
			let _ = runtime_wake_sender.send(RuntimeCommand::Run);
		};
		let wgpu_executor = WgpuExecutor::with_context(wgpu_context).expect("Failed to create WgpuExecutor");
		#[cfg(feature = "ui_egui")]
		wgpu_executor.set_viewport_checker(preferences::read_canvas_background().colors());
		let (desktop_wrapper, mut node_runtime) = DesktopWrapper::new(
			rand::rng().random(),
			Arc::new(resource_storage),
			Arc::new(FolderStore::new(dirs::app_autosave_documents_dir())),
			wgpu_executor.clone(),
			TokioSpawner::new(async_runtime.handle().clone()),
			editor_wake,
			runtime_wake,
		);

		let rendering_app_event_scheduler = app_event_scheduler.clone();

		let node_runtime_thread = std::thread::Builder::new()
			.name("graphite-node-runtime".to_string())
			.stack_size(64 * 1024 * 1024) // 64 MB
			.spawn(move || {
				loop {
					let first = start_render_receiver.recv_timeout(Duration::from_millis(100)).ok();
					let timed_out = first.is_none();
					let mut updated = false;
					let mut max_update_seq: Option<u64> = None;
					for command in first.into_iter().chain(start_render_receiver.try_iter()) {
						match command {
							RuntimeCommand::Update(seq) => {
								updated = true;
								max_update_seq = Some(max_update_seq.map_or(seq, |prev| prev.max(seq)));
							}
							RuntimeCommand::Run => {}
							RuntimeCommand::Exit => return,
						}
					}

					#[cfg(feature = "interaction-bench")]
					let start = Instant::now();
					if updated || timed_out {
						#[cfg(feature = "interaction-bench")]
						benchmark::record("update", 0);
						node_runtime.update();
					}
					let texture = async_runtime.block_on(node_runtime.run());
					#[cfg(feature = "interaction-bench")]
					if texture.is_some() {
						benchmark::elapsed(if updated || timed_out { "viewport" } else { "reuse" }, start);
					}
					rendering_app_event_scheduler.schedule(AppEvent::ViewportTexture {
						texture,
						updated,
						update_seq: max_update_seq,
					});
				}
			});

		if let Err(e) = node_runtime_thread {
			tracing::error!("Failed to spawn node runtime thread: {e}");
		}

		let frame_clock = FrameClock::new(app_event_scheduler.clone());

		Self {
			render_state: None,
			wgpu_executor,
			window: None,
			window_scale: 1.,
			window_size: PhysicalSize { width: 0, height: 0 },
			window_maximized: false,
			window_fullscreen: false,
			window_pending_drag: false,
			left_press_position: None,
			window_drag_position: None,
			transfer_reads: TransferReads::default(),
			incoming_drag: None,
			input_state: InputState::new(),
			press_hold: PressHold::default(),
			app_event_receiver,
			app_event_scheduler,
			desktop_wrapper,
			ui,
			ui_frame_received: false,
			runtime_command_sender,
			frame_clock,
			frame_pacer: FramePacer::default(),
			ticks_since_wait: 0,
			ui_initialized: false,
			ui_startup_buffer: Vec::new(),
			pending_playheads: BTreeMap::new(),
			animation_frame_pending: false,
			preferences,
			locale: preferences::read_locale(),
			launch_documents: Some(launch_documents),
			async_runtime_handle,
			mcp_ipc_default_config,
			ai_workbench: AiWorkbenchHost::new(
				mcp_ipc_handle.as_ref().map(|handle| handle.socket_path().to_path_buf()),
				mcp_ipc_handle.as_ref().and_then(McpIpcHandle::discovery_path).map(std::path::Path::to_path_buf),
				Some(initial_mcp_config_json),
			),
			mcp_ipc_handle,
			pending_mcp_requests: VecDeque::new(),
			active_mcp_ipc: None,
			viewport_frames_bound: 0,
			viewport_frame_presented: 0,
			window_frames_presented: 0,
			runtime_updates_sent: 0,
			runtime_updates_completed: 0,
			animation_views_sent: 0,
			animation_panels_sent: 0,
			playhead_updates_sent: 0,
			viewport_logical_offset: DVec2::ZERO,
			exiting: false,
			exit_reason: ExitReason::Shutdown,
		}
	}

	pub(crate) fn run(mut self, mut event_loop: EventLoop) -> ExitReason {
		event_loop.run_on_demand_ext().unwrap().run_app_on_demand(&mut self).unwrap();
		drop(self.mcp_ipc_handle.take());
		self.exit_reason
	}

	fn exit(&mut self, reason: Option<ExitReason>) {
		if std::mem::replace(&mut self.exiting, true) {
			return;
		}
		let _ = self.runtime_command_sender.send(RuntimeCommand::Exit);
		if let Some(reason) = reason {
			self.exit_reason = reason;
		}
		self.app_event_scheduler.schedule(AppEvent::Exit);
	}

	fn restart_ui(&mut self) {
		if let Err(error) = self.ui.restart() {
			tracing::error!("Failed to restart the UI: {error}");
			self.exit(Some(ExitReason::Shutdown));
			return;
		}
		self.ui_initialized = false;
		self.pending_playheads.clear();
		let held = self.press_hold.reset();
		self.dispatch_input(held);

		self.window_size = PhysicalSize { width: 0, height: 0 };
		self.window_scale = 1.;
		self.window_maximized = false;
		self.window_fullscreen = false;
		self.resize();
	}

	fn resize(&mut self) {
		let Some(window) = &self.window else {
			tracing::error!("Resize failed due to missing window");
			return;
		};

		let maximized = window.is_maximized();
		if maximized != self.window_maximized {
			self.window_maximized = maximized;
			self.app_event_scheduler.schedule(AppEvent::DesktopWrapperMessage(DesktopWrapperMessage::UpdateMaximized { maximized }));
		}

		let fullscreen = window.is_fullscreen();
		if fullscreen != self.window_fullscreen {
			self.window_fullscreen = fullscreen;
			self.app_event_scheduler
				.schedule(AppEvent::DesktopWrapperMessage(DesktopWrapperMessage::UpdateFullscreen { fullscreen }));
		}

		let size = window.surface_size();
		let scale = window.scale_factor() * self.preferences.ui_scale;
		let is_new_size = size != self.window_size;
		let is_new_scale = scale != self.window_scale;

		if !is_new_size && !is_new_scale {
			return;
		}

		if is_new_size {
			self.ui.send(UiCommand::Resized {
				width: size.width,
				height: size.height,
			});
		}
		if is_new_scale {
			self.ui.send(UiCommand::ScaleChanged(scale));
		}

		self.ui.send(UiCommand::Refresh);

		if let Some(render_state) = &mut self.render_state {
			render_state.resize(size.width, size.height);
		}

		window.request_redraw();

		self.window_size = size;
		self.window_scale = scale;
	}

	fn process_input(&mut self, event: &WindowEvent) {
		let ui_told_of_press = Cell::new(false);
		let button_held = self.input_state.dragging_on_canvas();
		let passed_positions = self.window.as_ref().map(|window| window.passed_positions(event, button_held)).unwrap_or_default();

		self.input_state.process(
			event,
			&passed_positions,
			|message| {
				if let Some(message) = self.press_hold.pass(message, ui_told_of_press.get()) {
					self.app_event_scheduler.schedule(AppEvent::DesktopWrapperMessage(DesktopWrapperMessage::Input(message)));
				}
			},
			|input| {
				let is_press = matches!(
					input.kind,
					InputEventKind::Pointer {
						action: PointerAction::Press { .. },
						..
					}
				);
				ui_told_of_press.set(ui_told_of_press.get() || is_press);
				self.ui.send(UiCommand::Input(input));
			},
		);
		if ui_told_of_press.get() {
			self.press_hold.ui_told_of_press();
		}
	}

	fn dispatch_input(&mut self, messages: Vec<InputMessage>) {
		for message in messages {
			self.dispatch_desktop_wrapper_message(DesktopWrapperMessage::Input(message));
		}
	}

	fn begin_frame(&mut self, tick: FrameTick) {
		if let Some(window) = &self.window {
			if !window.can_render() {
				if window.is_minimized() {
					self.frame_clock.set_paused(true);
				}
				return;
			}
			self.frame_clock.follow(window.current_monitor());
		}
		self.frame_pacer.begin_frame(tick);
		#[cfg(feature = "interaction-bench")]
		{
			benchmark::record("clock", tick.interval.as_nanos() as u64);
			benchmark::elapsed("clock_delay", tick.time);
		}

		let touchpad_events = self.window.as_ref().map(Window::touchpad_events).unwrap_or_default();
		for event in touchpad_events.into_iter().chain(self.input_state.momentum_event()) {
			self.process_input(&event);
		}

		self.animation_frame_pending = self.ui_initialized;
		self.advance_animation();
		// If the previous composite is still executing and another texture is already
		// waiting, let the presentation consume it before overwriting the UI target.
		if self.render_state.as_ref().is_some_and(|state| state.surface_outdated() && state.frame_in_flight()) {
			#[cfg(feature = "interaction-bench")]
			benchmark::record("deferred_ui", 1);
			return;
		}
		if self.ui_initialized && !self.pending_playheads.is_empty() {
			let deltas = std::mem::take(&mut self.pending_playheads)
				.into_iter()
				.map(|(document_id, tick)| FrontendMessage::UpdateAnimationPlayhead { document_id, tick })
				.collect();
			self.send_ui_batch(deltas);
		}
		self.ui.send(UiCommand::BeginFrame);
	}

	fn advance_animation(&mut self) {
		// Playback submits new geometry. While a document write is waiting for its own
		// geometry, coalesce clock ticks and dispatch the latest time as soon as it settles.
		if !self.animation_frame_pending || self.active_mcp_ipc.as_ref().is_some_and(|pending| matches!(pending.kind, PendingMcpKind::WaitOutcome { .. })) {
			return;
		}
		self.animation_frame_pending = false;
		let timestamp = UNIX_EPOCH.elapsed().unwrap_or_default().as_millis() as u64;
		self.dispatch_desktop_wrapper_message(DesktopWrapperMessage::AnimationFrame { timestamp });
	}

	fn advance_frame(&mut self) {
		let can_present = self.window.as_ref().is_some_and(Window::can_render);
		let damaged = can_present && self.render_state.as_ref().is_some_and(RenderState::surface_outdated);
		if self.frame_pacer.draw_due(Instant::now(), damaged)
			&& let Some(window) = &self.window
		{
			window.request_redraw();
		}
		// A write or snapshot needs the latest geometry before it can reply. Waiting for
		// the swapchain here lets the next playback tick continually overtake that fence.
		let needs_geometry = self
			.active_mcp_ipc
			.as_ref()
			.is_some_and(|pending| matches!(pending.kind, PendingMcpKind::WaitSnapshot | PendingMcpKind::WaitOutcome { .. } | PendingMcpKind::WaitPresented { .. }));
		if self.frame_pacer.runtime_update_due(can_present && !needs_geometry) {
			self.runtime_updates_sent = self.runtime_updates_sent.wrapping_add(1);
			let _ = self.runtime_command_sender.send(RuntimeCommand::Update(self.runtime_updates_sent));
		}
	}

	fn handle_desktop_frontend_message(&mut self, message: DesktopFrontendMessage, responses: &mut Vec<DesktopWrapperMessage>) {
		match message {
			DesktopFrontendMessage::ToUi(messages) => self.send_or_queue_ui_message(messages),
			DesktopFrontendMessage::PreviewScene { snapshot, reply } => {
				let runtime = self.async_runtime_handle.clone();
				let ui = self.ui.clone();
				self.async_runtime_handle.spawn_blocking(move || {
					let result = snapshot.and_then(|snapshot| runtime.block_on(snapshot.preview()));
					if reply.send(result).is_ok() {
						ui.send(UiCommand::Refresh);
					}
				});
			}
			DesktopFrontendMessage::ExportG2da(job) => {
				let scheduler = self.app_event_scheduler.clone();
				let (reply, result) = oneshot::channel();
				mcp_ipc::export_g2da(&self.async_runtime_handle, job, reply);
				self.async_runtime_handle.spawn(async move {
					let description = match result.await {
						Ok(Ok(_)) => return,
						Ok(Err(error)) => error.message,
						Err(_) => "The export task stopped unexpectedly.".into(),
					};
					scheduler.schedule(AppEvent::DesktopWrapperMessage(DesktopWrapperMessage::ExportG2daFailed { description }));
				});
			}
			DesktopFrontendMessage::ExportSequence(job) => {
				let control = job.control.clone();
				let (reply, result) = oneshot::channel();
				mcp_ipc::export_sequence(&self.async_runtime_handle, job, reply);
				self.async_runtime_handle.spawn(async move {
					if result.await.is_err() {
						control.stop(Some("The sequence export task stopped unexpectedly.".into()));
					}
				});
			}
			DesktopFrontendMessage::OpenFileDialog { title, options, action } => {
				let app_event_scheduler = self.app_event_scheduler.clone();
				let (dialog, owner) = self.file_dialog();
				let _ = thread::spawn(move || {
					let _owner = owner;
					let mut dialog = dialog.set_title(title);
					for filter in data_transfer::selectable_file_types(options.filters) {
						dialog = dialog.add_filter(filter.name, &filter.extensions);
					}

					let handles = if options.multiple {
						futures::executor::block_on(dialog.pick_files()).unwrap_or_default()
					} else {
						futures::executor::block_on(dialog.pick_file()).into_iter().collect()
					};

					let files = data_transfer::read_files(handles.iter().map(|handle| handle.path().to_path_buf()));
					if !files.is_empty() {
						let message = DesktopWrapperMessage::Ingest { content: DataTransfer(files), action };
						app_event_scheduler.schedule(AppEvent::DesktopWrapperMessage(message));
					}
				});
			}
			DesktopFrontendMessage::SaveFileDialog {
				title,
				default_filename,
				default_folder,
				filters,
				context,
			} => {
				if self.try_intercept_mcp_save_dialog(&context) {
					return;
				}
				let app_event_scheduler = self.app_event_scheduler.clone();
				let (dialog, owner) = self.file_dialog();
				let _ = thread::spawn(move || {
					let _owner = owner;
					let mut dialog = dialog.set_title(title).set_file_name(default_filename);
					if let Some(folder) = default_folder {
						dialog = dialog.set_directory(folder);
					}
					for filter in filters {
						dialog = dialog.add_filter(filter.name, &filter.extensions);
					}

					let show_dialog = async move { dialog.save_file().await.map(|f| f.path().to_path_buf()) };

					let path = futures::executor::block_on(show_dialog);
					let message = DesktopWrapperMessage::SaveFileDialogResult { path, context };
					app_event_scheduler.schedule(AppEvent::DesktopWrapperMessage(message));
				});
			}
			DesktopFrontendMessage::PickFolderDialog { title, default_folder, context } => {
				let app_event_scheduler = self.app_event_scheduler.clone();
				let (dialog, owner) = self.file_dialog();
				let _ = thread::spawn(move || {
					let _owner = owner;
					let mut dialog = dialog.set_title(title);
					if let Some(folder) = default_folder {
						dialog = dialog.set_directory(folder);
					}

					let show_dialog = async move { dialog.pick_folder().await.map(|f| f.path().to_path_buf()) };

					let path = futures::executor::block_on(show_dialog);
					let message = DesktopWrapperMessage::PickFolderDialogResult { path, context };
					app_event_scheduler.schedule(AppEvent::DesktopWrapperMessage(message));
				});
			}
			DesktopFrontendMessage::WriteFile { path, content, document_id } => {
				let result = fs::write(&path, content);
				if let Err(e) = &result {
					tracing::error!("Failed to write file {}: {}", path.display(), e);
				}

				if let Some(document_id) = document_id {
					let result = result.map(|()| path).map_err(|e| e.to_string());
					let message = DesktopWrapperMessage::DocumentWriteResult { document_id, result };
					self.app_event_scheduler.schedule(AppEvent::DesktopWrapperMessage(message));
				}
			}
			DesktopFrontendMessage::OpenUrl(url) => {
				let _ = thread::spawn(move || {
					if let Err(e) = open::that(&url) {
						tracing::error!("Failed to open URL: {}: {}", url, e);
					}
				});
			}
			DesktopFrontendMessage::UpdateViewportPhysicalBounds { x, y, width, height } => {
				self.input_state.set_viewport_info(x, y, width, height, self.window_scale);
				self.viewport_logical_offset = DVec2::new(x / self.window_scale, y / self.window_scale);

				if let Some(render_state) = &mut self.render_state {
					render_state.set_viewport_bounds(ViewportBounds { x, y, width, height });
				}
			}
			DesktopFrontendMessage::WindowUpdateDirectInput { enabled } => {
				self.input_state.set_direct_input(enabled);
			}
			DesktopFrontendMessage::WakeNodeRuntime => {
				self.frame_pacer.request_runtime_update();
			}
			DesktopFrontendMessage::PersistenceWriteState { state } => {
				persist::write_state(state);
			}
			DesktopFrontendMessage::PersistenceReadState => {
				responses.push(DesktopWrapperMessage::LoadPersistedState {
					state: persist::read_state_with_crash(),
				});
			}
			DesktopFrontendMessage::PersistenceUpdatePreferences { preferences } => {
				let old_preferences = self.preferences.clone();
				self.preferences = preferences::DesktopPreferences::from(&preferences);

				preferences::write(preferences);

				if old_preferences.present_mode != self.preferences.present_mode
					&& let Some(render_state) = &mut self.render_state
				{
					render_state.set_present_mode(self.preferences.present_mode);
					self.frame_pacer.set_present_mode(render_state.surface_configuration().present_mode);
				}

				if old_preferences.ui_scale != self.preferences.ui_scale {
					self.resize();
				}
			}
			DesktopFrontendMessage::PersistenceLoadPreferences => {
				let preferences = preferences::read();
				let message = DesktopWrapperMessage::LoadPreferences { preferences };
				responses.push(message);
			}
			DesktopFrontendMessage::OpenLaunchDocuments => {
				let Some(launch_documents) = std::mem::take(&mut self.launch_documents) else {
					return;
				};
				self.app_event_scheduler.schedule(AppEvent::OpenFiles(launch_documents));
			}
			DesktopFrontendMessage::UpdateMenu { entries } => {
				if let Some(window) = &self.window {
					window.update_menu(entries);
				}
			}
			DesktopFrontendMessage::ClipboardRead { action } => {
				self.app_event_scheduler.schedule(AppEvent::ClipboardRead(action));
			}
			DesktopFrontendMessage::ClipboardWrite(content) => {
				self.app_event_scheduler.schedule(AppEvent::ClipboardWrite(content));
			}
			DesktopFrontendMessage::PointerLock => {
				if self.input_state.lock_pointer()
					&& let Some(window) = &self.window
				{
					window.start_pointer_lock();
				}
			}
			DesktopFrontendMessage::WindowClose => {
				self.app_event_scheduler.schedule(AppEvent::Exit);
			}
			DesktopFrontendMessage::WindowMinimize => {
				if let Some(window) = &self.window {
					window.minimize();
				}
			}
			DesktopFrontendMessage::WindowMaximize => {
				if let Some(window) = &mut self.window {
					window.toggle_maximize();
				}
			}
			DesktopFrontendMessage::WindowFullscreen => {
				if let Some(window) = &mut self.window {
					window.toggle_fullscreen();

					// With an auto-hiding taskbar, maximized and fullscreen can be the same size, so the title bar can't rely on a resize event
					self.resize();
				}
			}
			DesktopFrontendMessage::WindowDrag => {
				// The button may already be released by the time this arrives, and Winit ignores all later drags once one starts without it held
				self.window_pending_drag = self.left_press_position.is_some();
			}
			DesktopFrontendMessage::WindowFocus => {
				if let Some(window) = &self.window {
					window.focus();
				}
			}
			DesktopFrontendMessage::WindowHide => {
				if let Some(window) = &self.window {
					window.hide();
				}
			}
			DesktopFrontendMessage::WindowHideOthers => {
				if let Some(window) = &self.window {
					window.hide_others();
				}
			}
			DesktopFrontendMessage::WindowShowAll => {
				if let Some(window) = &self.window {
					window.show_all();
				}
			}
			DesktopFrontendMessage::Restart => {
				self.exit(Some(ExitReason::Restart));
			}
			DesktopFrontendMessage::LoadThirdPartyLicenses => {
				let compressed = include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/third-party-licenses.txt.xz"));
				let mut reader = lzma_rust2::XzReader::new(compressed.as_slice(), false);
				let mut text = String::new();
				if let Err(e) = reader.read_to_string(&mut text) {
					tracing::error!("Failed to decompress third-party licenses: {e}");
					return;
				}

				let message = DesktopWrapperMessage::LoadThirdPartyLicenses { text };
				responses.push(message);
			}
		}
	}

	fn handle_desktop_frontend_messages(&mut self, messages: Vec<DesktopFrontendMessage>) {
		let mut responses = Vec::new();
		for message in messages {
			self.handle_desktop_frontend_message(message, &mut responses);
		}
		for message in responses {
			self.dispatch_desktop_wrapper_message(message);
		}
	}

	fn dispatch_desktop_wrapper_message(&mut self, message: DesktopWrapperMessage) {
		#[cfg(feature = "interaction-bench")]
		let start = Instant::now();
		let responses = self.desktop_wrapper.dispatch(message);
		#[cfg(feature = "interaction-bench")]
		benchmark::elapsed("editor", start);
		self.handle_desktop_frontend_messages(responses);
		self.poll_active_mcp_ipc();
	}

	fn try_intercept_mcp_save_dialog(&mut self, context: &SaveFileDialogContext) -> bool {
		match (&mut self.active_mcp_ipc, context) {
			(
				Some(PendingMcpIpc {
					kind: PendingMcpKind::WaitSave { path, saved_bytes },
					..
				}),
				SaveFileDialogContext::Document { content, .. },
			) => {
				let target_path = path.clone();
				match write_file_atomically(&target_path, content) {
					Ok(()) => {
						*saved_bytes = Some(content.len());
						let followups = self.desktop_wrapper.finish_ipc_save(Ok(target_path));
						self.handle_desktop_frontend_messages(followups);
					}
					Err(error) => {
						let err_msg = format!("Failed to write {}: {error}", target_path.display());
						let followups = self.desktop_wrapper.finish_ipc_save(Err(err_msg.clone()));
						self.handle_desktop_frontend_messages(followups);
						if let Some(pending) = self.active_mcp_ipc.take()
							&& let Some(reply) = pending.reply
						{
							let _ = reply.send(Err(IpcError::new("IoError", err_msg)));
						}
					}
				}
				true
			}
			(
				Some(PendingMcpIpc {
					kind: PendingMcpKind::WaitExportPng { path, png_bytes },
					..
				}),
				SaveFileDialogContext::File { content },
			) => {
				let write_err = path
					.as_ref()
					.and_then(|dest| write_file_atomically(dest, content).err().map(|error| format!("Failed to write {}: {error}", dest.display())));
				if let Some(err_msg) = write_err {
					if let Some(pending) = self.active_mcp_ipc.take()
						&& let Some(reply) = pending.reply
					{
						let _ = reply.send(Err(IpcError::new("IoError", err_msg)));
					}
					return true;
				}
				*png_bytes = Some(content.clone());
				true
			}
			_ => false,
		}
	}

	fn enqueue_mcp_ipc_request(&mut self, request: McpIpcRequest) {
		self.pending_mcp_requests.push_back(request);
		self.drain_mcp_ipc_queue();
	}

	fn drain_mcp_ipc_queue(&mut self) {
		while self.active_mcp_ipc.is_none() {
			let Some(req) = self.pending_mcp_requests.pop_front() else {
				break;
			};
			self.start_mcp_ipc_request(req);
		}
	}

	fn start_mcp_ipc_request(&mut self, req: McpIpcRequest) {
		#[cfg(feature = "interaction-bench")]
		if *benchmark::ENABLED {
			benchmark::record("dispatch", 0);
			if req.method.starts_with("bench_") {
				let _ = req.reply.send(self.benchmark_command(&req.method, req.params));
				return;
			}
		}
		// Handle desktop-presentation / pixel-readback helper directly on the desktop host.
		if req.method == "desktop_wait_presented" {
			#[derive(serde::Deserialize)]
			#[serde(rename_all = "camelCase", deny_unknown_fields)]
			struct Args {
				revision: Option<String>,
				#[serde(default)]
				require_fresh_frame: bool,
				#[serde(default)]
				sample_document_point: Option<[f64; 2]>,
			}
			let args: Args = match serde_json::from_value(req.params) {
				Ok(a) => a,
				Err(e) => {
					let _ = req.reply.send(Err(IpcError::invalid_params(format!("Invalid arguments for desktop_wait_presented: {e}"))));
					return;
				}
			};
			let expected_revision = match args.revision {
				Some(rev) => rev,
				None => match self.desktop_wrapper.active_document_state() {
					Some(state) => state.revision,
					None => {
						let _ = req.reply.send(Err(IpcError::new("NoDocument", "No active document")));
						return;
					}
				},
			};
			let min_viewport_frame = if args.require_fresh_frame {
				self.viewport_frames_bound + 1
			} else {
				self.viewport_frames_bound.max(1)
			};
			let min_presented_frame = if args.require_fresh_frame {
				self.window_frames_presented + 1
			} else {
				self.window_frames_presented.max(1)
			};
			self.active_mcp_ipc = Some(PendingMcpIpc {
				kind: PendingMcpKind::WaitPresented {
					expected_revision,
					min_viewport_frame,
					min_presented_frame,
					runtime_sync_seq: None,
					sample_document_point: args.sample_document_point.map(DVec2::from),
				},
				track: None,
				reply: Some(req.reply),
			});
			self.frame_pacer.request_runtime_update();
			self.poll_active_mcp_ipc();
			return;
		}
		if req.method == "desktop_locale" {
			#[derive(Default, serde::Deserialize)]
			#[serde(rename_all = "camelCase", deny_unknown_fields)]
			struct Args {
				locale: Option<String>,
			}
			let args: Args = match serde_json::from_value(req.params) {
				Ok(a) => a,
				Err(e) => {
					let _ = req.reply.send(Err(IpcError::invalid_params(format!("Invalid arguments for desktop_locale: {e}"))));
					return;
				}
			};
			if let Some(locale) = args.locale {
				preferences::write_locale(&locale);
				self.locale = preferences::read_locale();
				if self.ui_initialized {
					self.ui.send(UiCommand::SetLocale(self.locale.clone()));
				}
			}
			let _ = req.reply.send(Ok(serde_json::json!({ "locale": self.locale })));
			return;
		}
		if req.method == "desktop_pose_ui_state" {
			#[cfg(feature = "ui_egui")]
			{
				self.ui.send(UiCommand::Refresh);
				self.ui.send(UiCommand::BeginFrame);
				self.frame_pacer.request_runtime_update();
				let snapshot = graphite_desktop_ui_egui::pose_ui_snapshot();
				let result = serde_json::to_value(snapshot).map_err(|e| IpcError::new("InternalError", e.to_string()));
				let _ = req.reply.send(result);
			}
			#[cfg(not(feature = "ui_egui"))]
			{
				let _ = req.reply.send(Err(IpcError::new("Unsupported", "desktop_pose_ui_state requires ui_egui")));
			}
			return;
		}
		if req.method == "desktop_ui_pointer" {
			#[derive(serde::Deserialize)]
			#[serde(rename_all = "camelCase", deny_unknown_fields)]
			struct Args {
				action: String,
				#[serde(default)]
				screen_position: Option<[f64; 2]>,
				#[serde(default)]
				document_position: Option<[f64; 2]>,
				#[serde(default)]
				button: Option<String>,
				#[serde(default)]
				shift: bool,
			}
			let args: Args = match serde_json::from_value(req.params) {
				Ok(a) => a,
				Err(e) => {
					let _ = req.reply.send(Err(IpcError::invalid_params(format!("Invalid arguments for desktop_ui_pointer: {e}"))));
					return;
				}
			};
			let logical = if let Some([x, y]) = args.screen_position {
				DVec2::new(x, y)
			} else if let Some([x, y]) = args.document_position {
				match self.desktop_wrapper.document_point_to_viewport(DVec2::new(x, y)) {
					Ok(pt) => pt + self.viewport_logical_offset,
					Err(err) => {
						let _ = req.reply.send(Err(err));
						return;
					}
				}
			} else {
				let _ = req.reply.send(Err(IpcError::invalid_params("desktop_ui_pointer requires screenPosition or documentPosition")));
				return;
			};
			let button = match args.button.as_deref().unwrap_or("left") {
				"left" => MouseButton::Left,
				"middle" => MouseButton::Middle,
				"right" => MouseButton::Right,
				other => {
					let _ = req.reply.send(Err(IpcError::invalid_params(format!("Invalid button: {other}"))));
					return;
				}
			};
			let physical = PhysicalPosition::new(logical.x * self.window_scale, logical.y * self.window_scale);
			let pointer = InputEvent::pointer().position(physical);
			let event = match args.action.as_str() {
				"move" => pointer.moved(),
				"down" => pointer.pressed(button, 1),
				"up" => pointer.released(button, 1),
				other => {
					let _ = req.reply.send(Err(IpcError::invalid_params(format!("Invalid action: {other}"))));
					return;
				}
			};
			self.ui.send(UiCommand::Input(InputEvent::window_focused(true).build()));
			self.ui.send(UiCommand::Input(event.shift(args.shift).build()));
			self.ui.send(UiCommand::BeginFrame);
			self.frame_pacer.request_runtime_update();
			let _ = req.reply.send(Ok(serde_json::json!({
				"ok": true,
				"logical": [logical.x, logical.y],
				"scale": self.window_scale,
			})));
			return;
		}
		if req.method == "desktop_ai_workbench_state" {
			self.sync_ai_workbench_document();
			let snapshot = self.ai_workbench.snapshot();
			let preview_flags: Vec<bool> = snapshot.candidates.iter().map(|c| c.preview_png.is_some()).collect();
			let mut value = match serde_json::to_value(&snapshot) {
				Ok(v) => v,
				Err(e) => {
					let _ = req.reply.send(Err(IpcError::new("InternalError", e.to_string())));
					return;
				}
			};
			if let Some(candidates) = value.get_mut("candidates").and_then(serde_json::Value::as_array_mut) {
				for (item, has_png) in candidates.iter_mut().zip(preview_flags) {
					if let Some(obj) = item.as_object_mut() {
						obj.insert("hasPreviewPng".into(), serde_json::Value::Bool(has_png));
					}
				}
			}
			let _ = req.reply.send(Ok(value));
			return;
		}
		if req.method == "desktop_ai_workbench_accept" {
			#[derive(serde::Deserialize)]
			#[serde(rename_all = "camelCase", deny_unknown_fields)]
			struct Args {
				candidate_id: String,
			}
			let args: Args = match serde_json::from_value(req.params) {
				Ok(a) => a,
				Err(e) => {
					let _ = req.reply.send(Err(IpcError::invalid_params(format!("Invalid arguments for desktop_ai_workbench_accept: {e}"))));
					return;
				}
			};
			self.accept_ai_candidate(&args.candidate_id, Some(req.reply));
			return;
		}
		if req.method == "desktop_ai_propose_svg_candidates" || req.method == "propose_svg_candidates" {
			self.sync_ai_workbench_document();
			match self.ai_workbench.propose_svg_candidates(&req.params) {
				Ok(_) => {
					self.push_ai_workbench_snapshot();
					let result = serde_json::to_value(self.ai_workbench.snapshot()).map_err(|e| IpcError::new("InternalError", e.to_string()));
					let _ = req.reply.send(result);
				}
				Err(err) => {
					let _ = req.reply.send(Err(err));
				}
			}
			return;
		}
		if req.method == "desktop_ai_workbench_reject" {
			#[derive(serde::Deserialize)]
			#[serde(rename_all = "camelCase", deny_unknown_fields)]
			struct Args {
				candidate_id: String,
			}
			let args: Args = match serde_json::from_value(req.params) {
				Ok(a) => a,
				Err(e) => {
					let _ = req.reply.send(Err(IpcError::invalid_params(format!("Invalid arguments for desktop_ai_workbench_reject: {e}"))));
					return;
				}
			};
			match self.ai_workbench.reject_candidate(&args.candidate_id) {
				Ok(()) => {
					self.push_ai_workbench_snapshot();
					let result = serde_json::to_value(self.ai_workbench.snapshot()).map_err(|e| IpcError::new("InternalError", e.to_string()));
					let _ = req.reply.send(result);
				}
				Err(err) => {
					let _ = req.reply.send(Err(err));
				}
			}
			return;
		}

		let before_state = self.desktop_wrapper.active_document_state();
		self.ai_workbench.sync_document(before_state.as_ref());
		let track = ai_workbench::is_tracked_method(&req.method).then(|| McpActivityTrack {
			method: req.method.clone(),
			request_id: req.params.get("requestId").and_then(serde_json::Value::as_str).map(str::to_owned),
			params: req.params.clone(),
			revision_before: before_state.as_ref().map(|s| s.revision.clone()),
			history_len_before: before_state.as_ref().map_or(0, |s| s.history_len),
			accepted_candidate_id: None,
		});

		#[cfg(feature = "interaction-bench")]
		let start = Instant::now();
		let dispatched = self.desktop_wrapper.dispatch_ipc(&req.method, req.params, self.viewport_logical_offset);
		#[cfg(feature = "interaction-bench")]
		benchmark::elapsed("ipc_editor", start);
		self.handle_desktop_frontend_messages(dispatched.frontend_messages);
		match dispatched.outcome {
			Ok(IpcDispatchOutcome::ExportG2da(job)) => mcp_ipc::export_g2da(&self.async_runtime_handle, job, req.reply),
			Ok(IpcDispatchOutcome::ExportSequence(job)) => mcp_ipc::export_sequence(&self.async_runtime_handle, job, req.reply),
			Ok(IpcDispatchOutcome::Immediate(value)) => {
				if let Some(track) = track {
					let history_after = self.desktop_wrapper.active_document_state().map_or(track.history_len_before, |s| s.history_len);
					let delta = (history_after as i32) - (track.history_len_before as i32);
					self.ai_workbench.record_success(
						&track.method,
						track.request_id,
						&track.params,
						&value,
						track.revision_before,
						delta,
						track.accepted_candidate_id.as_deref(),
					);
					self.push_ai_workbench_snapshot();
				}
				let _ = req.reply.send(Ok(value));
			}
			Ok(IpcDispatchOutcome::WaitOpen { previous }) => {
				self.active_mcp_ipc = Some(PendingMcpIpc {
					kind: PendingMcpKind::WaitOpen { previous },
					track,
					reply: Some(req.reply),
				});
				self.poll_active_mcp_ipc();
			}
			Ok(IpcDispatchOutcome::WaitSnapshot) => {
				self.active_mcp_ipc = Some(PendingMcpIpc {
					kind: PendingMcpKind::WaitSnapshot,
					track,
					reply: Some(req.reply),
				});
				self.poll_active_mcp_ipc();
			}
			Ok(IpcDispatchOutcome::WaitOutcome(outcome_val)) => {
				self.active_mcp_ipc = Some(PendingMcpIpc {
					kind: PendingMcpKind::WaitOutcome { outcome: outcome_val },
					track,
					reply: Some(req.reply),
				});
				self.poll_active_mcp_ipc();
			}
			Ok(IpcDispatchOutcome::WaitSave { path }) => {
				self.active_mcp_ipc = Some(PendingMcpIpc {
					kind: PendingMcpKind::WaitSave { path, saved_bytes: None },
					track: None,
					reply: Some(req.reply),
				});
				self.poll_active_mcp_ipc();
			}
			Ok(IpcDispatchOutcome::WaitExportPng { path }) => {
				self.active_mcp_ipc = Some(PendingMcpIpc {
					kind: PendingMcpKind::WaitExportPng { path, png_bytes: None },
					track: None,
					reply: Some(req.reply),
				});
				self.poll_active_mcp_ipc();
			}
			Err(err) => {
				if let Some(track) = track {
					self.ai_workbench.record_error(&track.method, track.request_id, &track.params, &err, track.revision_before);
					self.push_ai_workbench_snapshot();
				}
				let _ = req.reply.send(Err(err));
			}
		}
	}

	fn accept_ai_candidate(&mut self, candidate_id: &str, reply: Option<oneshot::Sender<Result<serde_json::Value, IpcError>>>) {
		let before_state = self.desktop_wrapper.active_document_state();
		self.ai_workbench.sync_document(before_state.as_ref());
		let revision_before = before_state.as_ref().map(|s| s.revision.clone());
		let history_len_before = before_state.as_ref().map_or(0, |s| s.history_len);

		let (method, request_id, payload) = match self.ai_workbench.candidate_accept_payload(candidate_id, before_state.as_ref()) {
			Ok(triple) => triple,
			Err(err) => {
				self.ai_workbench.record_candidate_error(candidate_id, &err, revision_before);
				self.push_ai_workbench_snapshot();
				if let Some(reply) = reply {
					let _ = reply.send(Err(err));
				}
				return;
			}
		};

		let track = McpActivityTrack {
			method: method.to_string(),
			request_id: Some(request_id),
			params: payload.clone(),
			revision_before: revision_before.clone(),
			history_len_before,
			accepted_candidate_id: Some(candidate_id.to_string()),
		};

		let dispatched = self.desktop_wrapper.dispatch_ipc(method, payload, self.viewport_logical_offset);
		self.handle_desktop_frontend_messages(dispatched.frontend_messages);
		match dispatched.outcome {
			Ok(IpcDispatchOutcome::WaitOutcome(outcome_val)) => {
				self.active_mcp_ipc = Some(PendingMcpIpc {
					kind: PendingMcpKind::WaitOutcome { outcome: outcome_val },
					track: Some(track),
					reply,
				});
				self.poll_active_mcp_ipc();
			}
			Ok(IpcDispatchOutcome::Immediate(value)) => {
				let history_after = self.desktop_wrapper.active_document_state().map_or(history_len_before, |s| s.history_len);
				let delta = (history_after as i32) - (history_len_before as i32);
				self.ai_workbench.record_success(
					&track.method,
					track.request_id,
					&track.params,
					&value,
					track.revision_before,
					delta,
					track.accepted_candidate_id.as_deref(),
				);
				self.push_ai_workbench_snapshot();
				if let Some(reply) = reply {
					let _ = reply.send(Ok(value));
				}
			}
			Ok(_) => {
				let err = IpcError::new("InternalError", "Unexpected dispatch outcome while accepting AI candidate");
				self.ai_workbench.record_candidate_error(candidate_id, &err, revision_before);
				self.push_ai_workbench_snapshot();
				if let Some(reply) = reply {
					let _ = reply.send(Err(err));
				}
			}
			Err(err) => {
				self.ai_workbench.record_candidate_error(candidate_id, &err, revision_before);
				self.push_ai_workbench_snapshot();
				if let Some(reply) = reply {
					let _ = reply.send(Err(err));
				}
			}
		}
	}

	fn start_mcp_ipc(&mut self) {
		if self.mcp_ipc_handle.is_some() {
			return;
		}
		let config = self.mcp_ipc_default_config.clone().unwrap_or_else(McpIpcConfig::default_local);
		match mcp_ipc::start(&self.async_runtime_handle, config, self.app_event_scheduler.clone()) {
			Ok(handle) => {
				let socket = handle.socket_path().to_path_buf();
				let discovery = handle.discovery_path().map(std::path::Path::to_path_buf);
				let config_json = mcp_ipc::build_client_mcp_config_json(&mcp_ipc::resolve_mcp_binary_path(), discovery.as_deref());
				self.ai_workbench.set_ipc_running(socket, discovery, config_json);
				self.mcp_ipc_handle = Some(handle);
			}
			Err(err) => {
				tracing::error!("Failed to start MCP IPC listener: {err}");
				self.ai_workbench.set_status_notice(Some(format!("Failed to start MCP IPC: {err}")));
			}
		}
		self.push_ai_workbench_snapshot();
	}

	fn stop_mcp_ipc(&mut self) {
		drop(self.mcp_ipc_handle.take());
		let discovery = self.mcp_ipc_default_config.as_ref().and_then(McpIpcConfig::discovery_path);
		let config_json = mcp_ipc::build_client_mcp_config_json(&mcp_ipc::resolve_mcp_binary_path(), discovery);
		self.ai_workbench.set_ipc_stopped(config_json);
		self.push_ai_workbench_snapshot();
	}

	fn copy_mcp_config(&mut self) {
		let discovery = self
			.mcp_ipc_handle
			.as_ref()
			.and_then(McpIpcHandle::discovery_path)
			.or_else(|| self.mcp_ipc_default_config.as_ref().and_then(McpIpcConfig::discovery_path));
		let config_json = mcp_ipc::build_client_mcp_config_json(&mcp_ipc::resolve_mcp_binary_path(), discovery);
		if let Some(item) = DataTransferItem::from_raw(DataType::Text, RawData::Text(config_json.clone())) {
			self.app_event_scheduler.schedule(AppEvent::ClipboardWrite(DataTransfer(vec![item])));
		}
		self.ai_workbench.set_mcp_config_copied(config_json);
		self.push_ai_workbench_snapshot();
	}

	fn import_svg_from_panel(&mut self, svg: String, name: Option<String>) {
		let before_state = self.desktop_wrapper.active_document_state();
		self.ai_workbench.sync_document(before_state.as_ref());
		let revision_before = before_state.as_ref().map(|s| s.revision.clone());
		let history_len_before = before_state.as_ref().map_or(0, |s| s.history_len);

		let Some(state) = before_state else {
			let err = IpcError::new("NoDocument", "No active document");
			self.ai_workbench.record_error("import_svg", None, &serde_json::json!({}), &err, None);
			self.push_ai_workbench_snapshot();
			return;
		};

		let mut params = serde_json::Map::new();
		params.insert("documentId".into(), serde_json::Value::String(state.document_id.0.to_string()));
		params.insert("revision".into(), serde_json::Value::String(state.revision.clone()));
		params.insert("svg".into(), serde_json::Value::String(svg));
		if let Some(name) = name.filter(|n| !n.trim().is_empty()) {
			params.insert("name".into(), serde_json::Value::String(name));
		}
		let params = serde_json::Value::Object(params);
		let track = McpActivityTrack {
			method: "import_svg".to_string(),
			request_id: None,
			params: params.clone(),
			revision_before: revision_before.clone(),
			history_len_before,
			accepted_candidate_id: None,
		};

		let dispatched = self.desktop_wrapper.dispatch_ipc("import_svg", params, self.viewport_logical_offset);
		self.handle_desktop_frontend_messages(dispatched.frontend_messages);
		match dispatched.outcome {
			Ok(IpcDispatchOutcome::WaitOutcome(outcome_val)) => {
				self.active_mcp_ipc = Some(PendingMcpIpc {
					kind: PendingMcpKind::WaitOutcome { outcome: outcome_val },
					track: Some(track),
					reply: None,
				});
				self.poll_active_mcp_ipc();
			}
			Ok(IpcDispatchOutcome::Immediate(value)) => {
				let history_after = self.desktop_wrapper.active_document_state().map_or(history_len_before, |s| s.history_len);
				let delta = (history_after as i32) - (history_len_before as i32);
				self.ai_workbench.record_success("import_svg", None, &track.params, &value, track.revision_before, delta, None);
				self.push_ai_workbench_snapshot();
			}
			Ok(_) => {
				let err = IpcError::new("InternalError", "Unexpected dispatch outcome while importing SVG");
				self.ai_workbench.record_error("import_svg", None, &track.params, &err, revision_before);
				self.push_ai_workbench_snapshot();
			}
			Err(err) => {
				self.ai_workbench.record_error("import_svg", None, &track.params, &err, revision_before);
				self.push_ai_workbench_snapshot();
			}
		}
	}

	fn push_ai_workbench_snapshot(&self) {
		if self.ui_initialized {
			self.ui.send(UiCommand::UpdateAiWorkbench(self.ai_workbench.snapshot()));
		}
	}

	fn sync_ai_workbench_document(&mut self) {
		let state = self.desktop_wrapper.active_document_state();
		if self.ai_workbench.sync_document(state.as_ref()) {
			self.push_ai_workbench_snapshot();
		}
	}

	fn finish_tracked_mcp(&mut self, track: Option<McpActivityTrack>, result: &Result<serde_json::Value, IpcError>, state: Option<&crate::wrapper::mcp_ipc::ActiveDocumentState>) {
		let Some(track) = track else {
			self.sync_ai_workbench_document();
			return;
		};
		match result {
			Ok(value) => {
				let history_after = state.map_or(track.history_len_before, |s| s.history_len);
				let delta = (history_after as i32) - (track.history_len_before as i32);
				self.ai_workbench.record_success(
					&track.method,
					track.request_id,
					&track.params,
					value,
					track.revision_before,
					delta,
					track.accepted_candidate_id.as_deref(),
				);
			}
			Err(err) => {
				if let Some(candidate_id) = track.accepted_candidate_id.as_deref() {
					self.ai_workbench.record_candidate_error(candidate_id, err, track.revision_before);
				} else {
					self.ai_workbench.record_error(&track.method, track.request_id, &track.params, err, track.revision_before);
				}
			}
		}
		self.ai_workbench.sync_document(state);
		self.push_ai_workbench_snapshot();
	}

	fn poll_active_mcp_ipc(&mut self) {
		let Some(mut pending) = self.active_mcp_ipc.take() else {
			self.drain_mcp_ipc_queue();
			return;
		};

		let state = self.desktop_wrapper.active_document_state();
		match &mut pending.kind {
			PendingMcpKind::WaitOpen { previous } => {
				self.frame_pacer.request_runtime_update();
				if state.as_ref().is_some_and(|s| Some(s.document_id) != *previous && s.storage_ready) {
					pending.kind = PendingMcpKind::WaitSnapshot;
					self.active_mcp_ipc = Some(pending);
					self.poll_active_mcp_ipc();
					return;
				}
				self.active_mcp_ipc = Some(pending);
			}
			PendingMcpKind::WaitSnapshot => {
				self.frame_pacer.request_runtime_update();
				if state.as_ref().is_some_and(|s| !s.geometry_pending) {
					let result = self
						.desktop_wrapper
						.ipc_document_snapshot()
						.and_then(|snap| serde_json::to_value(snap).map_err(|e| IpcError::new("InternalError", e.to_string())));
					self.finish_tracked_mcp(pending.track.take(), &result, state.as_ref());
					if let Some(reply) = pending.reply {
						let _ = reply.send(result);
					}
					self.drain_mcp_ipc_queue();
				} else {
					self.active_mcp_ipc = Some(pending);
				}
			}
			PendingMcpKind::WaitOutcome { outcome } => {
				if let Some(ready) = state.as_ref().filter(|s| !s.geometry_pending) {
					#[cfg(feature = "interaction-bench")]
					let start = Instant::now();
					let result = self.desktop_wrapper.ipc_write_result(ready, outcome.take());
					#[cfg(feature = "interaction-bench")]
					benchmark::elapsed("write_result", start);
					self.finish_tracked_mcp(pending.track.take(), &result, state.as_ref());
					if let Some(reply) = pending.reply {
						let _ = reply.send(result);
					}
					self.advance_animation();
					self.drain_mcp_ipc_queue();
				} else {
					#[cfg(feature = "interaction-bench")]
					benchmark::record("write_wait", 1);
					self.frame_pacer.request_runtime_update();
					self.active_mcp_ipc = Some(pending);
				}
			}
			PendingMcpKind::WaitSave { path, saved_bytes } => {
				if let Some(byte_length) = *saved_bytes {
					let result = self.desktop_wrapper.ipc_document_snapshot().map(|snap| {
						serde_json::json!({
							"path": path.to_string_lossy(),
							"byteLength": byte_length,
							"documentId": snap.document_id,
							"revision": snap.revision,
						})
					});
					if let Some(reply) = pending.reply {
						let _ = reply.send(result);
					}
					self.drain_mcp_ipc_queue();
				} else {
					self.active_mcp_ipc = Some(pending);
				}
			}
			PendingMcpKind::WaitExportPng { path, png_bytes } => {
				if let Some(bytes) = png_bytes.take() {
					let dims = png_dimensions(&bytes);
					let result = self.desktop_wrapper.ipc_document_snapshot().map(|snap| {
						serde_json::json!({
							"pngBase64": BASE64_STANDARD.encode(&bytes),
							"path": path.as_ref().map(|p| p.to_string_lossy().into_owned()),
							"width": dims.map(|(w, _)| w),
							"height": dims.map(|(_, h)| h),
							"documentId": snap.document_id,
							"revision": snap.revision,
						})
					});
					if let Some(reply) = pending.reply {
						let _ = reply.send(result);
					}
					self.drain_mcp_ipc_queue();
				} else {
					self.frame_pacer.request_runtime_update();
					self.active_mcp_ipc = Some(pending);
				}
			}
			PendingMcpKind::WaitPresented {
				expected_revision,
				min_viewport_frame,
				min_presented_frame,
				runtime_sync_seq,
				sample_document_point,
			} => {
				let rev_ready = state.as_ref().is_some_and(|s| !s.geometry_pending && s.revision == *expected_revision);
				if rev_ready && self.viewport_frames_bound < *min_viewport_frame && runtime_sync_seq.is_none() {
					*runtime_sync_seq = Some(self.runtime_updates_sent.wrapping_add(1));
				}
				let viewport_synced = self.viewport_frames_bound >= *min_viewport_frame
					|| (self.viewport_frames_bound >= 1 && runtime_sync_seq.is_some_and(|seq| self.runtime_updates_completed >= seq));
				let frame_ready = viewport_synced && self.viewport_frame_presented >= self.viewport_frames_bound && self.window_frames_presented >= *min_presented_frame;
				let viewport_texture = self.render_state.as_ref().and_then(RenderState::viewport_texture).cloned();

				if rev_ready && frame_ready && let Some(texture) = viewport_texture {
					let pixel_info = if let Some(doc_pt) = *sample_document_point {
						match self.sample_viewport_pixel_at_document_point(&texture, doc_pt) {
							Ok(info) => Some(info),
							Err(err) => {
								if let Some(reply) = pending.reply {
									let _ = reply.send(Err(err));
								}
								self.drain_mcp_ipc_queue();
								return;
							}
						}
					} else {
						None
					};
					let state = state.unwrap();
					if let Some(reply) = pending.reply {
						let _ = reply.send(Ok(serde_json::json!({
							"documentId": state.document_id.0.to_string(),
							"revision": state.revision,
							"viewportFramesBound": self.viewport_frames_bound,
							"windowFramesPresented": self.window_frames_presented,
							"animationViewsSent": self.animation_views_sent,
							"animationPanelsSent": self.animation_panels_sent,
							"playheadUpdatesSent": self.playhead_updates_sent,
							"viewportSize": [texture.width(), texture.height()],
							"pixel": pixel_info,
						})));
					}
					self.drain_mcp_ipc_queue();
				} else {
					if !rev_ready || !viewport_synced {
						self.frame_pacer.request_runtime_update();
					} else if let Some(window) = &self.window {
						window.request_redraw();
					}
					self.active_mcp_ipc = Some(pending);
				}
			}
		}
	}

	fn sample_viewport_pixel_at_document_point(&self, texture: &crate::wrapper::Texture, doc_point: DVec2) -> Result<serde_json::Value, IpcError> {
		let viewport_pt = self.desktop_wrapper.document_point_to_viewport(doc_point)?;
		let px = (viewport_pt.x * self.window_scale).round() as i64;
		let py = (viewport_pt.y * self.window_scale).round() as i64;
		let width = texture.width();
		let height = texture.height();
		if px < 0 || py < 0 || px >= width as i64 || py >= height as i64 {
			return Err(IpcError::new(
				"OutOfViewport",
				format!(
					"Document point ({:.2}, {:.2}) maps to viewport physical pixel ({px}, {py}) outside {}x{}",
					doc_point.x, doc_point.y, width, height
				),
			));
		}
		let download = self.wgpu_executor.download_region(texture.clone(), UVec2::new(px as u32, py as u32), UVec2::new(1, 1));
		let image = self
			.async_runtime_handle
			.block_on(download)
			.map_err(|e| IpcError::new("ReadbackError", format!("Failed to read presented viewport texture: {e:?}")))?;
		let (rgba, _, _) = image.to_flat_u8();
		if rgba.len() < 4 {
			return Err(IpcError::new("ReadbackError", "Downloaded viewport pixel buffer is empty"));
		}
		let [r, g, b, a] = [rgba[0], rgba[1], rgba[2], rgba[3]];
		Ok(serde_json::json!({
			"viewportLogical": [viewport_pt.x, viewport_pt.y],
			"viewportPhysical": [px, py],
			"rgba": [r, g, b, a],
			"hex": format!("#{r:02x}{g:02x}{b:02x}"),
		}))
	}

	fn send_or_queue_ui_message(&mut self, mut messages: Vec<FrontendMessage>) {
		coalesce_playheads(&mut messages, &mut self.pending_playheads);
		if !messages.is_empty() {
			self.send_ui_batch(messages);
		}
	}

	fn send_ui_batch(&mut self, message: Vec<FrontendMessage>) {
		if self.mcp_ipc_handle.is_some() {
			if message.iter().any(|item| matches!(item, FrontendMessage::UpdateAnimationView { .. })) {
				self.animation_views_sent += 1;
			}
			if message.iter().any(|item| matches!(item, FrontendMessage::UpdateAnimationPanel { .. })) {
				self.animation_panels_sent += 1;
			}
			if message.iter().any(|item| matches!(item, FrontendMessage::UpdateAnimationPlayhead { .. })) {
				self.playhead_updates_sent += 1;
			}
		}
		if self.ui_initialized {
			self.ui.send(UiCommand::Message(message));
		} else {
			self.ui_startup_buffer.push(message);
		}
	}

	fn user_event(&mut self, event_loop: &dyn ActiveEventLoop, event: AppEvent) {
		match event {
			AppEvent::UiInitialized => {
				self.ui_initialized = true;
				self.ui_frame_received = false;
				self.ui.send(UiCommand::SetLocale(self.locale.clone()));
				#[cfg(feature = "ui_egui")]
				self.ui.send(UiCommand::SetCanvasBackground(preferences::read_canvas_background()));
				self.sync_ai_workbench_document();
				self.push_ai_workbench_snapshot();
				for message in self.ui_startup_buffer.drain(..) {
					self.ui.send(UiCommand::Message(message));
				}
			}
			AppEvent::TextFieldFocus { focused, answered_presses } => {
				let released = self.press_hold.answer(focused, answered_presses);
				self.dispatch_input(released);
			}
			AppEvent::ImeAreaChange(area) => {
				if let Some(window) = &mut self.window {
					window.update_ime(area);
				}
			}
			#[cfg(feature = "ui_egui")]
			AppEvent::CanvasBackgroundChanged(background) => {
				self.wgpu_executor.set_viewport_checker(background.colors());
				preferences::write_canvas_background(background);
			}
			AppEvent::LocaleChanged(locale) => {
				if self.locale != locale {
					self.locale = locale.clone();
					preferences::write_locale(&locale);
				}
			}
			AppEvent::AiWorkbenchAction(action) => match action {
				AiWorkbenchAction::StartMcpIpc => self.start_mcp_ipc(),
				AiWorkbenchAction::StopMcpIpc => self.stop_mcp_ipc(),
				AiWorkbenchAction::CopyMcpConfig => self.copy_mcp_config(),
				AiWorkbenchAction::ImportSvg { svg, name } => self.import_svg_from_panel(svg, name),
				AiWorkbenchAction::AcceptCandidate { candidate_id } => self.accept_ai_candidate(&candidate_id, None),
				AiWorkbenchAction::RejectCandidate { candidate_id } => {
					if self.ai_workbench.reject_candidate(&candidate_id).is_ok() {
						self.push_ai_workbench_snapshot();
					}
				}
				AiWorkbenchAction::ClearActivities => {
					self.ai_workbench.clear_activities();
					self.push_ai_workbench_snapshot();
				}
			},
			AppEvent::DesktopWrapperMessage(message) => {
				self.dispatch_desktop_wrapper_message(message);
				self.sync_ai_workbench_document();
			}
			AppEvent::McpIpcRequest(request) => self.enqueue_mcp_ipc_request(request),
			AppEvent::ViewportTexture { texture, updated, update_seq } => {
				if let Some(seq) = update_seq {
					self.runtime_updates_completed = self.runtime_updates_completed.max(seq);
				}
				self.frame_pacer.runtime_answered(updated, texture.is_some());
				if let Some(texture) = texture
					&& let Some(render_state) = self.render_state.as_mut()
				{
					render_state.bind_viewport_texture(texture);
					#[cfg(feature = "interaction-bench")]
					benchmark::record("bind_viewport", 0);
					self.viewport_frames_bound = self.viewport_frames_bound.wrapping_add(1);
					if let Some(window) = &self.window {
						window.request_redraw();
					}
				}
				self.poll_active_mcp_ipc();
			}
			AppEvent::BeginFrame => {
				// The system's own loop doesn't wake the app at the last frame's deadline, so it's checked here
				self.ticks_since_wait += 1;
				if self.ticks_since_wait > 1 {
					self.advance_frame();
				}

				if let Some(tick) = self.frame_clock.take_tick() {
					self.begin_frame(tick);
				}
			}
			AppEvent::UiUpdate(texture) => {
				if let Some(render_state) = self.render_state.as_mut() {
					render_state.bind_ui_texture(texture);
					#[cfg(feature = "interaction-bench")]
					benchmark::record("bind_ui", 0);
				}
				if !self.ui_frame_received {
					self.ui_frame_received = true;
					if self.ui_initialized
						&& let Some(window) = &self.window
						&& let Some(render_state) = &self.render_state
					{
						print_graphics_info(event_loop, window, render_state, self.wgpu_executor.context());
					}
				}
			}
			AppEvent::ClipboardRead(action) => match event_loop.clipboard() {
				Ok(Some(id)) => {
					if let Err(e) = self.transfer_reads.start(event_loop, id, TransferTarget::Ingest(action)) {
						tracing::error!("Failed to read from clipboard: {e}");
					}
				}
				Ok(None) => {}
				Err(e) => tracing::error!("Failed to read from clipboard: {e}"),
			},
			AppEvent::ClipboardWrite(content) => {
				if let Err(e) = event_loop.set_clipboard(data_transfer::send(content)) {
					tracing::error!("Failed to write to clipboard: {e}");
				}
			}
			AppEvent::CursorChange(cursor) => {
				if let Some(window) = &mut self.window {
					window.set_cursor(event_loop, cursor);
				}
			}
			AppEvent::DropTargetChange(target) => {
				let Some(drag) = &mut self.incoming_drag else { return };

				if target.is_some() != drag.target.is_some() {
					set_accepts_drag(event_loop, drag.id, target.is_some());
				}
				drag.target = target;
			}
			AppEvent::KeptAreasChange(areas) => self.input_state.set_kept_areas(areas),
			AppEvent::Exit => {
				tracing::info!("Exiting main event loop");
				if let Some(window) = &mut self.window {
					window.save_placement();
				}
				event_loop.exit();
			}
			AppEvent::UiCrashed if self.ui_initialized => {
				tracing::error!("UI process crashed, restarting it.");
				self.restart_ui();
			}
			AppEvent::UiCrashed => {
				tracing::error!("UI process crashed, exiting.");
				self.exit(Some(ExitReason::Shutdown));
			}
			AppEvent::Focus => {
				if let Some(window) = &self.window {
					window.focus();
				}
			}
			AppEvent::OpenFiles(paths) => {
				// Accumulate launch documents until OpenLaunchDocuments message is received
				if let Some(launch_documents) = &mut self.launch_documents {
					launch_documents.extend(paths);
					return;
				}

				if paths.is_empty() {
					return;
				}
				let app_event_scheduler = self.app_event_scheduler.clone();
				let _ = thread::spawn(move || {
					for path in &paths {
						tracing::info!("Opening file: {}", path.display());
					}
					let files = data_transfer::read_files(paths);
					if !files.is_empty() {
						let message = DesktopWrapperMessage::Ingest {
							content: DataTransfer(files),
							action: IngestAction::Open,
						};
						app_event_scheduler.schedule(AppEvent::DesktopWrapperMessage(message));
					}
				});
			}
			#[cfg(target_os = "macos")]
			AppEvent::MenuEvent { id } => {
				self.dispatch_desktop_wrapper_message(DesktopWrapperMessage::MenuEvent { id });
			}
		}
	}

	/// A file dialog that belongs to the window, which has to be created on the window's thread. The window given with it has to be kept until the dialog closes.
	fn file_dialog(&self) -> (AsyncFileDialog, Option<Arc<dyn winit::window::Window>>) {
		let Some(window) = &self.window else { return (AsyncFileDialog::new(), None) };
		let (dialog, owner) = window.file_dialog();
		(dialog, Some(owner))
	}

	fn drag_over(&self, position: PhysicalPosition<f64>) {
		let Some(drag) = &self.incoming_drag else { return };
		let input = InputEvent::drag(position, drag.has_files).modifiers(self.input_state.modifiers()).build();
		self.ui.send(UiCommand::Input(input));
	}

	fn end_drag(&mut self) -> Option<IncomingDrag> {
		let drag = self.incoming_drag.take()?;
		self.ui.send(UiCommand::Input(InputEvent::drag_ended().modifiers(self.input_state.modifiers()).build()));
		Some(drag)
	}

	fn moved_enough_to_drag_window(&self, position: PhysicalPosition<f64>) -> bool {
		let threshold = WINDOW_DRAG_THRESHOLD * self.window_scale;
		self.left_press_position
			.is_some_and(|press| (position.x - press.x).abs() > threshold || (position.y - press.y).abs() > threshold)
	}
}

impl ApplicationHandler for App {
	fn can_create_surfaces(&mut self, event_loop: &dyn ActiveEventLoop) {
		let window = Window::new(event_loop, self.app_event_scheduler.clone());
		self.frame_pacer.set_redraws_paced(window.paces_redraws());
		self.window = Some(window);

		let mut render_state = RenderState::new(self.window.as_ref().unwrap(), self.wgpu_executor.clone());
		if self.preferences.present_mode.is_some() {
			render_state.set_present_mode(self.preferences.present_mode);
		}
		self.frame_pacer.set_present_mode(render_state.surface_configuration().present_mode);
		self.render_state = Some(render_state);

		if let Some(window) = &self.window.as_ref() {
			window.show();
		}

		self.resize();
	}

	fn proxy_wake_up(&mut self, event_loop: &dyn ActiveEventLoop) {
		while let Ok(event) = self.app_event_receiver.try_recv() {
			self.user_event(event_loop, event);
		}

		if self.ticks_since_wait > 1 {
			self.advance_frame();
		}
	}

	fn window_event(&mut self, event_loop: &dyn ActiveEventLoop, window_id: WindowId, event: WindowEvent) {
		// A button let go while another window has the mouse, like after Alt+Tab, counts as released once the mouse is back
		if let WindowEvent::PointerMoved {
			position,
			source: PointerSource::Mouse,
			..
		} = &event
			&& self.window_drag_position.is_none()
			&& let Some(held) = self.window.as_ref().and_then(Window::held_mouse_buttons)
		{
			for button in self.input_state.buttons_let_go(held) {
				let released = WindowEvent::PointerButton {
					device_id: None,
					state: ElementState::Released,
					position: *position,
					primary: true,
					button: button.into(),
					is_macos_activation_click: false,
				};
				self.window_event(event_loop, window_id, released);
			}
		}

		// Handle pointer lock release
		let ends_pointer_lock = match &event {
			WindowEvent::PointerButton {
				state: ElementState::Released,
				button,
				..
			} => button.clone().mouse_button() == Some(MouseButton::Left),
			// These cancel what's being dragged
			WindowEvent::PointerButton {
				state: ElementState::Pressed, button, ..
			} => button.clone().mouse_button() == Some(MouseButton::Right),
			WindowEvent::KeyboardInput { event, .. } => event.state.is_pressed() && event.logical_key == Key::Named(NamedKey::Escape),
			WindowEvent::Focused(focused) => !focused,
			_ => false,
		};
		if ends_pointer_lock && let Some(pointer_lock_position) = self.input_state.unlock_pointer() {
			if let Some(window) = &self.window {
				window.end_pointer_lock();
			}
			self.ui.send(UiCommand::Input(
				InputEvent::pointer().position(pointer_lock_position).moved().modifiers(self.input_state.modifiers()).build(),
			));
		}

		// Winit reports the release that ends a window drag at the window's corner, so it's replaced with one that isn't a click there
		if let WindowEvent::PointerButton {
			state: ElementState::Released,
			button,
			..
		} = &event
			&& button.clone().mouse_button() == Some(MouseButton::Left)
			&& let Some(position) = self.window_drag_position.take()
		{
			self.left_press_position = None;
			self.input_state.finish_window_drag(position, button, |input| self.ui.send(UiCommand::Input(input)));
			return;
		}

		// Restoring the window always asks for a redraw, and the clock pauses again if the window is still minimized
		self.frame_clock.set_paused(false);

		self.process_input(&event);

		match event {
			WindowEvent::CloseRequested => {
				self.app_event_scheduler.schedule(AppEvent::Exit);
			}
			WindowEvent::SurfaceResized(_) | WindowEvent::ScaleFactorChanged { .. } => {
				self.resize();
			}
			// Saved ahead of closing too, since the system may shut down or the app may crash first
			WindowEvent::Focused(false) => {
				if let Some(window) = &mut self.window {
					window.save_placement();
				}
			}
			WindowEvent::RedrawRequested => {
				#[cfg(target_os = "macos")]
				self.resize();

				let Some(render_state) = &mut self.render_state else { return };
				if let Some(window) = &self.window {
					if !window.can_render() {
						self.frame_pacer.draw_skipped();
						return;
					}

					match render_state.render(window) {
						Ok(_) => {
							self.viewport_frame_presented = self.viewport_frames_bound;
							self.window_frames_presented = self.window_frames_presented.wrapping_add(1);
						}
						Err(RenderError::OutdatedUITextureError) => {
							self.ui.send(UiCommand::Refresh);
						}
						Err(RenderError::SurfaceLost) => {
							tracing::warn!("lost surface");
						}
						Err(other) => tracing::error!("Render error: {:?}", other),
					}
					self.frame_pacer.drawn();
					self.poll_active_mcp_ipc();
				}
			}
			WindowEvent::DragEntered { id, position } => {
				let data_transfer = event_loop.data_transfer(id);
				let has_type = |hint: TypeHint| data_transfer.as_ref().is_ok_and(|data_transfer| data_transfer.has_type(&hint));
				let has_files = has_type(TypeHint::UriList) || has_type(TypeHint::Image { extension_hint: None });
				let accepts = has_files || has_type(TypeHint::Plaintext);

				set_accepts_drag(event_loop, id, accepts);
				self.incoming_drag = accepts.then_some(IncomingDrag {
					id,
					has_files,
					target: Some(TransferTarget::Ingest(IngestAction::Import)),
				});

				if let Some(position) = position {
					self.drag_over(position);
				}
			}
			WindowEvent::DragPosition { position, .. } => self.drag_over(position),
			WindowEvent::DragLeft { .. } => {
				self.end_drag();
			}
			WindowEvent::DragDropped { id, .. } => {
				if let Some(target) = self.end_drag().and_then(|drag| drag.target)
					&& let Err(e) = self.transfer_reads.start(event_loop, id, target)
				{
					tracing::error!("Failed to fetch dropped data: {e}");
				}
			}
			WindowEvent::DataTransferReceived { serial, ref value, .. } => {
				if let Some((content, target)) = self.transfer_reads.receive(serial, value.as_ref())
					&& let Some(message) = target.receive(content)
				{
					self.app_event_scheduler.schedule(AppEvent::DesktopWrapperMessage(message));
				}
			}

			// Dragging the window swallows the button's release, so a click has to be told apart from a drag for double-clicks to work
			WindowEvent::PointerMoved { position, .. } | WindowEvent::PointerLeft { position: Some(position), .. } | WindowEvent::PointerEntered { position, .. }
				if !self.input_state.pointer_locked() && self.window_pending_drag && self.moved_enough_to_drag_window(position) =>
			{
				self.window_pending_drag = false;
				self.window_drag_position = Some(position);
				if let Some(window) = &self.window {
					window.start_drag();
				}
			}

			WindowEvent::PointerButton { button, state, position, .. } if button.clone().mouse_button() == Some(MouseButton::Left) => {
				self.left_press_position = state.is_pressed().then_some(position);
				self.window_drag_position = None;
				self.window_pending_drag = false;
			}

			_ => {}
		}
	}

	fn device_event(&mut self, _event_loop: &dyn ActiveEventLoop, _device_id: Option<winit::event::DeviceId>, event: winit::event::DeviceEvent) {
		if self.input_state.pointer_locked()
			&& let winit::event::DeviceEvent::PointerMotion { delta: (x, y) } = event
		{
			let message = DesktopWrapperMessage::PointerLockMove { x, y };
			self.app_event_scheduler.schedule(AppEvent::DesktopWrapperMessage(message));
		}
	}

	fn about_to_wait(&mut self, event_loop: &dyn ActiveEventLoop) {
		self.ticks_since_wait = 0;
		self.advance_frame();
		event_loop.set_control_flow(self.frame_pacer.deadline().map_or(ControlFlow::Wait, ControlFlow::WaitUntil));
	}
}

/// What another application is dragging over the window.
struct IncomingDrag {
	id: DataTransferId,
	has_files: bool,
	/// Where it would be dropped, which stays an import if the UI doesn't report it, or none where the UI refuses it.
	target: Option<TransferTarget>,
}

fn set_accepts_drag(event_loop: &dyn ActiveEventLoop, id: DataTransferId, accepts: bool) {
	let actions: &[DndAction] = if accepts { &[DndAction::Copy] } else { &[] };
	if let Err(e) = event_loop.set_valid_dnd_actions(id, actions) {
		tracing::error!("Failed to set valid drag and drop actions: {e}");
	}
}

enum RuntimeCommand {
	Update(u64),
	Run,
	Exit,
}

pub(crate) enum ExitReason {
	Shutdown,
	Restart,
}

fn print_graphics_info(event_loop: &dyn ActiveEventLoop, window: &Window, render_state: &RenderState, context: &WgpuContext) {
	let adapter = context.adapter.get_info();
	let mut lines = vec![
		"graphics:".to_string(),
		format!("  adapter: {}", adapter.name),
		format!("    backend: {:?}", adapter.backend),
		format!("    type: {:?}", adapter.device_type),
	];
	let driver = [adapter.driver, adapter.driver_info].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>();
	if !driver.is_empty() {
		lines.push(format!("    driver: {}", driver.join(", ")));
	}
	if adapter.vendor != 0 && adapter.device != 0 {
		lines.push(format!("    pci: {:04x}:{:04x}", adapter.vendor, adapter.device));
	}
	if context.device.features().contains(WgpuFeatures::VULKAN_EXTERNAL_MEMORY_DMA_BUF) {
		lines.push("    features: DMA-BUF import".to_string());
	}

	let configuration = render_state.surface_configuration();
	let offered_present_modes = render_state.surface_capabilities().present_modes.iter().map(|mode| format!("{mode:?}")).collect::<Vec<_>>();
	lines.extend([
		format!("  surface: {}x{}", configuration.width, configuration.height),
		format!("    format: {:?}", configuration.format),
		format!("    present mode: {:?}", configuration.present_mode),
		format!("    offered present modes: {}", offered_present_modes.join(", ")),
		format!("    frame latency: {}", configuration.desired_maximum_frame_latency),
		"  monitors:".to_string(),
	]);

	let window_monitor = window.current_monitor();
	for monitor in event_loop.available_monitors() {
		let mut details = Vec::new();
		if let Some(mode) = monitor.current_video_mode() {
			details.push(format!("{}x{}", mode.size().width, mode.size().height));
			if let Some(refresh_rate) = mode.refresh_rate_millihertz() {
				details.push(format!("{:.1} Hz", refresh_rate.get() as f64 / 1000.));
			}
		}
		details.push(format!("scale {}", (monitor.scale_factor() * 100.).round() / 100.));
		let marker = if window_monitor.as_ref() == Some(&monitor) { " (window)" } else { "" };
		let name = monitor.name().unwrap_or("unknown".into());
		lines.push(format!("    {name}: {}{marker}", details.join(", ")));
	}

	println!("{}", lines.join("\n"));
}

fn write_file_atomically(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
	if let Some(parent) = path.parent()
		&& !parent.as_os_str().is_empty()
	{
		std::fs::create_dir_all(parent)?;
	}
	let mut staging = path.as_os_str().to_owned();
	let stamp = std::time::SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
	staging.push(format!(".{}.{}.writing", std::process::id(), stamp));
	let mut file = std::fs::File::create_new(&staging)?;
	let written = file.write_all(bytes);
	drop(file);
	let result = written.and_then(|()| std::fs::rename(&staging, path));
	if result.is_err() {
		let _ = std::fs::remove_file(staging);
	}
	result
}

fn png_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
	const PNG_SIGNATURE: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
	if bytes.len() < 24 || &bytes[..8] != PNG_SIGNATURE {
		return None;
	}
	let width = u32::from_be_bytes(bytes[16..20].try_into().ok()?);
	let height = u32::from_be_bytes(bytes[20..24].try_into().ok()?);
	Some((width, height))
}

fn coalesce_playheads(messages: &mut Vec<FrontendMessage>, pending: &mut BTreeMap<DocumentId, u64>) {
	// The editor has processed every edit. Only tick notifications are replaceable,
	// and a later full view already includes its own tick.
	messages.retain(|message| match message {
		FrontendMessage::UpdateAnimationPlayhead { document_id, tick } => {
			pending.insert(*document_id, *tick);
			false
		}
		FrontendMessage::UpdateAnimationView { view } => {
			pending.remove(&view.document_id);
			true
		}
		FrontendMessage::UpdateOpenDocumentsList { open_documents, .. } => {
			pending.retain(|id, _| open_documents.iter().any(|document| document.id == *id));
			true
		}
		_ => true,
	});
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn latest_tick_per_open_document_survives_across_batches() {
		let mut pending = BTreeMap::new();
		let tick = |id, tick| FrontendMessage::UpdateAnimationPlayhead { document_id: DocumentId(id), tick };
		let mut first = vec![tick(1, 200), FrontendMessage::UpdateActiveDocument { document_id: DocumentId(2) }, tick(2, 300)];
		coalesce_playheads(&mut first, &mut pending);
		assert!(matches!(first.as_slice(), [FrontendMessage::UpdateActiveDocument { document_id: DocumentId(2) }]));
		let mut next = vec![tick(1, 500), tick(1, 100)];
		coalesce_playheads(&mut next, &mut pending);
		assert!(next.is_empty());
		assert_eq!(pending, BTreeMap::from([(DocumentId(1), 100), (DocumentId(2), 300)]));
		let mut closed = vec![FrontendMessage::UpdateOpenDocumentsList {
			open_documents: Vec::new(),
			loading_documents: Vec::new(),
		}];
		coalesce_playheads(&mut closed, &mut pending);
		assert!(pending.is_empty());
	}
}
