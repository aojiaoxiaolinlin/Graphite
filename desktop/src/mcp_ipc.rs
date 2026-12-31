//! Local Unix Domain Socket IPC listener for real-time `graphite-mcp` co-editing.
//!
//! Each newline-delimited JSON frame on the socket is validated for its optional bearer token,
//! forwarded via `AppEventScheduler::schedule(AppEvent::McpIpcRequest(...))` onto the desktop main
//! event loop (waking winit via `EventLoopProxy::wake_up()`), and answered over a oneshot channel
//! once the desktop thread finishes executing and rendering the request.

use crate::event::{AppEvent, AppEventScheduler};
use crate::wrapper::mcp_ipc::{ExportJob, IpcError};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};
use tokio::sync::oneshot;

/// Configuration for starting the desktop MCP IPC server.
#[derive(Debug, Clone)]
pub(crate) struct McpIpcConfig {
	pub(crate) socket_path: PathBuf,
	pub(crate) discovery_path: Option<PathBuf>,
	pub(crate) token: Option<String>,
}

impl McpIpcConfig {
	pub(crate) fn from_cli(mcp_ipc: Option<&str>, discovery: Option<PathBuf>, token_override: Option<String>) -> Option<Self> {
		let arg = mcp_ipc?;
		let runtime_dir = runtime_dir();
		let socket_path = if arg == "auto" || arg.trim().is_empty() {
			runtime_dir.join(format!("graphite-desktop-{}.sock", std::process::id()))
		} else {
			PathBuf::from(arg)
		};
		let discovery_path = Some(discovery.unwrap_or_else(|| runtime_dir.join("graphite-desktop.json")));
		let token = match token_override {
			Some(t) if t.is_empty() => None,
			Some(t) => Some(t),
			None => Some(generate_token()),
		};
		Some(Self {
			socket_path,
			discovery_path,
			token,
		})
	}
}

fn runtime_dir() -> PathBuf {
	if let Ok(dir) = std::env::var("XDG_RUNTIME_DIR")
		&& !dir.trim().is_empty()
	{
		return PathBuf::from(dir);
	}
	std::env::temp_dir()
}

fn generate_token() -> String {
	use rand::RngExt;
	let mut rng = rand::rng();
	let a: u64 = rng.random();
	let b: u64 = rng.random();
	format!("{a:016x}{b:016x}")
}

/// Graph evaluation owns a snapshot and can run independently of the window's event loop.
pub(crate) fn export_g2da(runtime: &tokio::runtime::Handle, job: Box<ExportJob>, reply: oneshot::Sender<Result<Value, IpcError>>) {
	let handle = runtime.clone();
	runtime.spawn_blocking(move || {
		let result = handle.block_on(job.run()).map_err(IpcError::from);
		let _ = reply.send(result);
	});
}

/// Offline PNG/SVG sequence rendering owns a document snapshot and runs off the UI event loop.
pub(crate) fn export_sequence(
	runtime: &tokio::runtime::Handle,
	job: Box<crate::wrapper::messages::SequenceExportJob>,
	reply: oneshot::Sender<Result<Value, IpcError>>,
) {
	let handle = runtime.clone();
	runtime.spawn_blocking(move || {
		let result = handle.block_on(job.run()).map_err(IpcError::from);
		let _ = reply.send(result);
	});
}

/// Incoming request queued from the async socket listener onto the desktop main thread.
pub(crate) struct McpIpcRequest {
	pub(crate) method: String,
	pub(crate) params: Value,
	pub(crate) reply: oneshot::Sender<Result<Value, IpcError>>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireRequest {
	id: u64,
	#[serde(default)]
	token: Option<String>,
	method: String,
	#[serde(default)]
	params: Value,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct WireResponse {
	id: u64,
	ok: bool,
	#[serde(skip_serializing_if = "Option::is_none")]
	result: Option<Value>,
	#[serde(skip_serializing_if = "Option::is_none")]
	error: Option<WireError>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct WireError {
	code: String,
	message: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct DiscoveryFile {
	pid: u32,
	socket_path: PathBuf,
	#[serde(skip_serializing_if = "Option::is_none")]
	token: Option<String>,
}

pub(crate) struct McpIpcHandle {
	socket_path: PathBuf,
	discovery_path: Option<PathBuf>,
	shutdown: Option<oneshot::Sender<()>>,
	#[cfg(unix)]
	_task: tokio::task::JoinHandle<()>,
}

impl McpIpcHandle {
	pub(crate) fn socket_path(&self) -> &Path {
		&self.socket_path
	}
}

impl Drop for McpIpcHandle {
	fn drop(&mut self) {
		if let Some(tx) = self.shutdown.take() {
			let _ = tx.send(());
		}
		let _ = std::fs::remove_file(&self.socket_path);
		if let Some(discovery) = &self.discovery_path {
			// Only remove the discovery file if it still points to our socket.
			let owns_discovery = std::fs::read_to_string(discovery)
				.ok()
				.and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
				.and_then(|v| v.get("socketPath").and_then(Value::as_str).map(|s| Path::new(s) == self.socket_path))
				.unwrap_or(false);
			if owns_discovery {
				let _ = std::fs::remove_file(discovery);
			}
		}
	}
}

#[cfg(unix)]
pub(crate) fn start(runtime: &tokio::runtime::Handle, config: McpIpcConfig, scheduler: AppEventScheduler) -> std::io::Result<McpIpcHandle> {
	use std::os::unix::fs::PermissionsExt;
	use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

	if let Some(parent) = config.socket_path.parent()
		&& !parent.as_os_str().is_empty()
	{
		std::fs::create_dir_all(parent)?;
	}
	if config.socket_path.exists() {
		let _ = std::fs::remove_file(&config.socket_path);
	}

	let _guard = runtime.enter();
	let listener = tokio::net::UnixListener::bind(&config.socket_path)?;
	std::fs::set_permissions(&config.socket_path, std::fs::Permissions::from_mode(0o600))?;

	if let Some(discovery_path) = &config.discovery_path {
		write_discovery_file(discovery_path, &config.socket_path, config.token.as_deref())?;
	}

	tracing::info!(
		"MCP IPC listening on {} (discovery: {:?}, auth: {})",
		config.socket_path.display(),
		config.discovery_path,
		if config.token.is_some() { "bearer-token" } else { "none" }
	);

	let (shutdown_tx, mut shutdown_rx) = oneshot::channel::<()>();
	let expected_token = config.token.clone();

	let task = runtime.spawn(async move {
		loop {
			tokio::select! {
				_ = &mut shutdown_rx => break,
				accepted = listener.accept() => {
					let (stream, _) = match accepted {
						Ok(pair) => pair,
						Err(err) => {
							tracing::error!("MCP IPC accept failed: {err}");
							continue;
						}
					};
					let scheduler = scheduler.clone();
					let expected_token = expected_token.clone();
					tokio::spawn(async move {
						let (read_half, mut write_half) = stream.into_split();
						let mut lines = BufReader::new(read_half).lines();
						while let Ok(Some(line)) = lines.next_line().await {
							let trimmed = line.trim();
							if trimmed.is_empty() {
								continue;
							}
							let response = match serde_json::from_str::<WireRequest>(trimmed) {
								Err(err) => WireResponse {
									id: 0,
									ok: false,
									result: None,
									error: Some(WireError {
										code: "ParseError".to_string(),
										message: format!("Malformed IPC request: {err}"),
									}),
								},
								Ok(req) => {
									if let Some(expected) = expected_token.as_deref()
										&& req.token.as_deref() != Some(expected)
									{
										WireResponse {
											id: req.id,
											ok: false,
											result: None,
											error: Some(WireError {
												code: "Unauthorized".to_string(),
												message: "Missing or invalid MCP IPC bearer token".to_string(),
											}),
										}
									} else {
										let (reply_tx, reply_rx) = oneshot::channel();
										scheduler.schedule(AppEvent::McpIpcRequest(McpIpcRequest {
											method: req.method,
											params: if req.params.is_null() { serde_json::json!({}) } else { req.params },
											reply: reply_tx,
										}));
										match reply_rx.await {
											Ok(Ok(result)) => WireResponse {
												id: req.id,
												ok: true,
												result: Some(result),
												error: None,
											},
											Ok(Err(err)) => WireResponse {
												id: req.id,
												ok: false,
												result: None,
												error: Some(WireError {
													code: err.code,
													message: err.message,
												}),
											},
											Err(_) => WireResponse {
												id: req.id,
												ok: false,
												result: None,
												error: Some(WireError {
													code: "Closed".to_string(),
													message: "Desktop editor closed before answering IPC request".to_string(),
												}),
											},
										}
									}
								}
							};

							let mut encoded = match serde_json::to_string(&response) {
								Ok(s) => s,
								Err(err) => {
									tracing::error!("Failed to serialize MCP IPC response: {err}");
									break;
								}
							};
							encoded.push('\n');
							if write_half.write_all(encoded.as_bytes()).await.is_err() || write_half.flush().await.is_err() {
								break;
							}
						}
					});
				}
			}
		}
	});

	Ok(McpIpcHandle {
		socket_path: config.socket_path,
		discovery_path: config.discovery_path,
		shutdown: Some(shutdown_tx),
		_task: task,
	})
}

#[cfg(unix)]
fn write_discovery_file(discovery_path: &Path, socket_path: &Path, token: Option<&str>) -> std::io::Result<()> {
	use std::io::Write;
	use std::os::unix::fs::OpenOptionsExt;

	if let Some(parent) = discovery_path.parent()
		&& !parent.as_os_str().is_empty()
	{
		std::fs::create_dir_all(parent)?;
	}
	let payload = DiscoveryFile {
		pid: std::process::id(),
		socket_path: socket_path.to_path_buf(),
		token: token.map(str::to_owned),
	};
	let data = serde_json::to_vec_pretty(&payload).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
	let mut staging = discovery_path.as_os_str().to_owned();
	staging.push(format!(".{}.writing", std::process::id()));
	let staging_path = PathBuf::from(staging);
	let mut file = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&staging_path)?;
	file.write_all(&data)?;
	drop(file);
	std::fs::rename(&staging_path, discovery_path)
}

#[cfg(not(unix))]
pub(crate) fn start(_runtime: &tokio::runtime::Handle, _config: McpIpcConfig, _scheduler: AppEventScheduler) -> std::io::Result<McpIpcHandle> {
	Err(std::io::Error::new(
		std::io::ErrorKind::Unsupported,
		"MCP IPC listener is currently supported on Unix targets",
	))
}
