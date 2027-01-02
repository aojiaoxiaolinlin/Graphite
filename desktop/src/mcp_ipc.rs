//! Local Unix socket and loopback TCP listener for real-time `graphite-mcp` co-editing.
//!
//! Each newline-delimited JSON frame on the socket is validated for its optional bearer token,
//! forwarded via `AppEventScheduler::schedule(AppEvent::McpIpcRequest(...))` onto the desktop main
//! event loop (waking winit via `EventLoopProxy::wake_up()`), and answered over a oneshot channel
//! once the desktop thread finishes executing and rendering the request.

#[path = "../../tools/graphite-mcp/src/endpoint.rs"]
mod endpoint;

use crate::event::{AppEvent, AppEventScheduler};
use crate::wrapper::mcp_ipc::{ExportJob, IpcError};
use endpoint::{DiscoveryInfo, IpcStream, runtime_dir, tcp_address};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::{fs, io};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::oneshot;

// Extend the desktop's derived clap command at its existing Cli::parse() entry point.
impl crate::cli::Cli {
	pub(crate) fn parse() -> Self {
		use clap::FromArgMatches;
		let mut matches = command_with_ipc::<Self>().get_matches();
		Self::from_arg_matches_mut(&mut matches).unwrap_or_else(|error| error.exit())
	}
}

fn command_with_ipc<C: crate::Parser>() -> clap::Command {
	C::command()
		.mut_arg("mcp_ipc", |arg| {
			arg.visible_alias("mcp-socket")
				.value_name("ENDPOINT")
				.help("Enable local MCP IPC. Use a Unix socket path, a Windows discovery file, or tcp://127.0.0.1:PORT (0 for automatic allocation)")
				.value_parser(|value: &str| tcp_address(Path::new(value)).map(|_| value.to_owned()))
		})
		.mut_arg("mcp_ipc_discovery", |arg| {
			arg.help("Write discovery JSON (defaults to graphite-desktop.json in XDG_RUNTIME_DIR or the temporary directory)")
		})
}

#[derive(Clone)]
pub(crate) struct McpIpcConfig {
	socket_path: PathBuf,
	discovery_paths: Vec<PathBuf>,
	token: Option<String>,
}

impl McpIpcConfig {
	pub(crate) fn default_local() -> Self {
		Self::from_cli(Some("auto"), None, None).expect("default local MCP IPC config is always valid")
	}

	pub(crate) fn discovery_path(&self) -> Option<&Path> {
		self.discovery_paths.first().map(PathBuf::as_path)
	}

	pub(crate) fn from_cli(mcp_ipc: Option<&str>, discovery: Option<PathBuf>, token_override: Option<String>) -> Option<Self> {
		let arg = mcp_ipc?;
		let auto = arg == "auto" || arg.trim().is_empty();
		let mut discovery_paths: Vec<_> = discovery.into_iter().collect();
		#[cfg(unix)]
		let socket_path = if auto {
			runtime_dir().join(format!("graphite-desktop-{}.sock", std::process::id()))
		} else {
			PathBuf::from(arg)
		};
		#[cfg(not(unix))]
		let socket_path = if arg.contains("://") {
			PathBuf::from(arg)
		} else {
			// A path in place of a Unix socket is itself a connectable discovery file.
			if !auto && !discovery_paths.iter().any(|path| path == Path::new(arg)) {
				discovery_paths.insert(0, PathBuf::from(arg));
			}
			PathBuf::from("tcp://127.0.0.1:0")
		};
		if discovery_paths.is_empty() {
			discovery_paths.push(runtime_dir().join("graphite-desktop.json"));
		}
		let token = token_override.or_else(|| Some(generate_token())).filter(|s| !s.is_empty());
		Some(Self { socket_path, discovery_paths, token })
	}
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
pub(crate) fn export_sequence(runtime: &tokio::runtime::Handle, job: Box<crate::wrapper::messages::SequenceExportJob>, reply: oneshot::Sender<Result<Value, IpcError>>) {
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

enum Listener {
	Tcp(tokio::net::TcpListener),
	#[cfg(unix)]
	Unix(tokio::net::UnixListener),
}

impl Listener {
	fn bind(path: &Path) -> io::Result<(Self, PathBuf)> {
		if let Some(addr) = tcp_address(path)? {
			let listener = std::net::TcpListener::bind(addr)?;
			listener.set_nonblocking(true)?;
			let endpoint = PathBuf::from(format!("tcp://{}", listener.local_addr()?));
			return Ok((Self::Tcp(tokio::net::TcpListener::from_std(listener)?), endpoint));
		}
		#[cfg(unix)]
		{
			use std::os::unix::fs::{FileTypeExt, PermissionsExt};
			ensure_parent(path)?;
			if fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_socket()) {
				fs::remove_file(path)?;
			}
			let listener = tokio::net::UnixListener::bind(path)?;
			fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
			Ok((Self::Unix(listener), path.to_owned()))
		}
		#[cfg(not(unix))]
		Err(io::Error::new(io::ErrorKind::InvalidInput, "Expected a loopback TCP endpoint"))
	}

	async fn accept(&self) -> io::Result<Box<dyn IpcStream>> {
		match self {
			Self::Tcp(listener) => {
				let (stream, _) = listener.accept().await?;
				stream.set_nodelay(true)?;
				Ok(Box::new(stream))
			}
			#[cfg(unix)]
			Self::Unix(listener) => Ok(Box::new(listener.accept().await?.0)),
		}
	}
}

pub(crate) struct McpIpcHandle {
	info: DiscoveryInfo,
	discovery_paths: Vec<PathBuf>,
	task: tokio::task::JoinHandle<()>,
}

impl McpIpcHandle {
	pub(crate) fn socket_path(&self) -> &Path {
		&self.info.socket_path
	}

	pub(crate) fn discovery_path(&self) -> Option<&Path> {
		self.discovery_paths.first().map(PathBuf::as_path)
	}
}

/// Resolve the sibling `graphite-mcp` executable next to `graphite`, falling back to `PATH`.
pub(crate) fn resolve_mcp_binary_path() -> PathBuf {
	let binary_name = if cfg!(windows) { "graphite-mcp.exe" } else { "graphite-mcp" };
	if let Ok(exe) = std::env::current_exe()
		&& let Some(dir) = exe.parent()
	{
		let sibling = dir.join(binary_name);
		if sibling.is_file() {
			return sibling;
		}
	}
	PathBuf::from("graphite-mcp")
}

/// Build a standard MCP client configuration JSON snippet (compatible with Claude Desktop / Cursor / generic MCP clients).
pub(crate) fn build_client_mcp_config_json(mcp_binary: &Path, discovery_path: Option<&Path>) -> String {
	let default_discovery = runtime_dir().join("graphite-desktop.json");
	let connect_target = discovery_path.unwrap_or(&default_discovery).to_string_lossy().into_owned();
	let payload = serde_json::json!({
		"mcpServers": {
			"graphite": {
				"command": mcp_binary.to_string_lossy(),
				"args": ["--connect", connect_target],
			}
		}
	});
	serde_json::to_string_pretty(&payload).expect("serializing MCP client config JSON cannot fail")
}

impl Drop for McpIpcHandle {
	fn drop(&mut self) {
		self.task.abort();
		#[cfg(unix)]
		if matches!(tcp_address(self.socket_path()), Ok(None)) {
			let _ = fs::remove_file(self.socket_path());
		}
		for path in &self.discovery_paths {
			// Another instance may have replaced the default file while we were running.
			if fs::read(path).ok().and_then(|data| serde_json::from_slice::<DiscoveryInfo>(&data).ok()).as_ref() == Some(&self.info) {
				let _ = fs::remove_file(path);
			}
		}
	}
}

pub(crate) fn start(runtime: &tokio::runtime::Handle, config: McpIpcConfig, scheduler: AppEventScheduler) -> io::Result<McpIpcHandle> {
	listen(runtime, config, move |request| scheduler.schedule(AppEvent::McpIpcRequest(request)))
}

fn listen(runtime: &tokio::runtime::Handle, config: McpIpcConfig, dispatch: impl Fn(McpIpcRequest) + Clone + Send + Sync + 'static) -> io::Result<McpIpcHandle> {
	let _guard = runtime.enter();
	let (listener, socket_path) = Listener::bind(&config.socket_path)?;
	let info = DiscoveryInfo {
		pid: std::process::id(),
		socket_path,
		token: config.token,
	};
	let token = info.token.clone();
	let task = runtime.spawn(async move {
		let mut clients = tokio::task::JoinSet::new();
		loop {
			tokio::select! {
				_ = clients.join_next(), if !clients.is_empty() => (),
				accepted = listener.accept() => match accepted {
					Ok(stream) => {
						clients.spawn(serve(stream, token.clone(), dispatch.clone()));
					}
					Err(err) => tracing::error!("MCP IPC accept failed: {err}"),
				}
			}
		}
	});
	let mut handle = McpIpcHandle {
		info,
		discovery_paths: Vec::new(),
		task,
	};
	for path in config.discovery_paths {
		write_discovery_file(&path, &handle.info)?;
		handle.discovery_paths.push(path);
	}
	tracing::info!(
		"MCP IPC listening on {} (discovery: {:?}, auth: {})",
		handle.socket_path().display(),
		handle.discovery_paths,
		handle.info.token.is_some()
	);
	Ok(handle)
}

async fn serve(stream: Box<dyn IpcStream>, token: Option<String>, dispatch: impl Fn(McpIpcRequest)) {
	let (reader, mut writer) = tokio::io::split(stream);
	let mut lines = BufReader::new(reader).lines();
	while let Ok(Some(line)) = lines.next_line().await {
		if line.trim().is_empty() {
			continue;
		}
		let (id, outcome) = match serde_json::from_str::<WireRequest>(line.trim()) {
			Err(err) => (0, Err(IpcError::new("ParseError", format!("Malformed IPC request: {err}")))),
			Ok(req) if token.is_some() && req.token != token => (req.id, Err(IpcError::new("Unauthorized", "Missing or invalid MCP IPC bearer token"))),
			Ok(req) => {
				let (reply, response) = oneshot::channel();
				dispatch(McpIpcRequest {
					method: req.method,
					params: if req.params.is_null() { serde_json::json!({}) } else { req.params },
					reply,
				});
				(
					req.id,
					response.await.unwrap_or_else(|_| Err(IpcError::new("Closed", "Desktop editor closed before answering IPC request"))),
				)
			}
		};
		let (result, error) = match outcome {
			Ok(value) => (Some(value), None),
			Err(err) => (None, Some(WireError { code: err.code, message: err.message })),
		};
		let response = WireResponse {
			id,
			ok: error.is_none(),
			result,
			error,
		};
		let mut encoded = match serde_json::to_vec(&response) {
			Ok(bytes) => bytes,
			Err(err) => {
				tracing::error!("Failed to serialize MCP IPC response: {err}");
				break;
			}
		};
		encoded.push(b'\n');
		if writer.write_all(&encoded).await.is_err() || writer.flush().await.is_err() {
			break;
		}
	}
}

fn ensure_parent(path: &Path) -> io::Result<()> {
	if let Some(parent) = path.parent()
		&& !parent.as_os_str().is_empty()
	{
		fs::create_dir_all(parent)?;
	}
	Ok(())
}

fn write_discovery_file(path: &Path, info: &DiscoveryInfo) -> io::Result<()> {
	use std::io::Write;
	ensure_parent(path)?;
	// On Windows an optional IPC path could be a document argument. Only replace
	// an existing endpoint descriptor, never the contents of an unrelated file.
	#[cfg(windows)]
	if path.exists() && serde_json::from_reader::<_, DiscoveryInfo>(fs::File::open(path)?).is_err() {
		return Err(io::Error::new(io::ErrorKind::AlreadyExists, format!("{} is not a desktop discovery file", path.display())));
	}
	let data = serde_json::to_vec_pretty(info)?;
	let mut staging = path.as_os_str().to_owned();
	staging.push(format!(".{}.writing", rand::random::<u64>()));
	let staging = PathBuf::from(staging);
	let mut options = fs::OpenOptions::new();
	#[cfg(unix)]
	{
		use std::os::unix::fs::OpenOptionsExt;
		options.mode(0o600);
	}
	let mut file = options.write(true).create_new(true).open(&staging)?;
	let written = file.write_all(&data);
	drop(file);
	let published = written.and_then(|()| fs::rename(&staging, path));
	if published.is_err() {
		let _ = fs::remove_file(staging);
	}
	published
}

#[cfg(test)]
mod tests {
	use super::*;
	use serde_json::json;
	use tokio::net::TcpStream;
	use tokio::runtime::Handle;

	fn temp_path() -> PathBuf {
		std::env::temp_dir().join(format!("graphite-ipc-{}.endpoint", rand::random::<u64>()))
	}

	#[test]
	fn both_flags_parse_the_same_validated_endpoint() {
		use crate::cli::Cli;
		use clap::FromArgMatches;
		for flag in ["--mcp-ipc", "--mcp-socket"] {
			let command = command_with_ipc::<Cli>();
			let uri = "tcp://127.0.0.1:0";
			let args = command.clone().try_get_matches_from(["graphite", flag, uri]).unwrap();
			assert_eq!(Cli::from_arg_matches(&args).unwrap().mcp_ipc.as_deref(), Some(uri));
			assert!(command.try_get_matches_from(["graphite", flag, "tcp://0.0.0.0:0"]).is_err());
		}
	}

	#[test]
	fn rejects_non_loopback_and_malformed_tcp_targets_before_binding() {
		for uri in [
			"tcp://0.0.0.0:0",
			"tcp://localhost:80",
			"tcp://127.0.0.2:9",
			"tcp://[::1]:0",
			"tcp://127.0.0.1:+1",
			"tcp://127.0.0.1:65536",
		] {
			assert!(matches!(Listener::bind(Path::new(uri)), Err(e) if e.kind() == io::ErrorKind::InvalidInput));
		}
	}

	#[tokio::test]
	async fn loopback_discovery_auth_and_reconnect_preserve_frames() {
		let path = temp_path();
		let config = McpIpcConfig::from_cli(Some("tcp://127.0.0.1:0"), Some(path.clone()), None).unwrap();
		let handle = listen(&Handle::current(), config, |request| {
			let result = match request.method.as_str() {
				"echo" => Ok(request.params),
				code => Err(IpcError::new(code, "editor error")),
			};
			request.reply.send(result).unwrap();
		})
		.unwrap();
		let info: DiscoveryInfo = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
		assert_eq!(info.pid, std::process::id());
		assert_eq!(info.socket_path, handle.socket_path());
		let addr = tcp_address(&info.socket_path).unwrap().unwrap();
		assert_ne!(addr.port(), 0);
		assert!(info.token.is_some());
		for _ in 0..2 {
			let mut client = BufReader::new(TcpStream::connect(addr).await.unwrap());
			client.write_all(b"\n{\n").await.unwrap();
			let mut line = String::new();
			client.read_line(&mut line).await.unwrap();
			assert_eq!(serde_json::from_str::<Value>(&line).unwrap()["error"]["code"], "ParseError");
			for (id, method) in ["echo", "echo", "Busy", "StaleDocument"].into_iter().enumerate() {
				let token = if id == 0 { None } else { info.token.as_ref() };
				let request = json!({"id": id, "method": method, "token": token, "params": {"name":"画布"}});
				client.write_all(format!("{request}\n").as_bytes()).await.unwrap();
				line.clear();
				client.read_line(&mut line).await.unwrap();
				let reply: Value = serde_json::from_str(&line).unwrap();
				assert_eq!(reply["id"], id);
				match id {
					0 => assert_eq!(reply["error"]["code"], "Unauthorized"),
					1 => assert_eq!(reply["result"], request["params"]),
					_ => assert_eq!(reply["error"], json!({"code": method, "message": "editor error"})),
				}
			}
		}
		drop(handle);
		assert!(!path.exists());
	}

	#[tokio::test]
	async fn older_listener_does_not_remove_a_newer_discovery() {
		let path = temp_path();
		let config = || McpIpcConfig::from_cli(Some("tcp://127.0.0.1:0"), Some(path.clone()), None).unwrap();
		let first = listen(&Handle::current(), config(), drop).unwrap();
		let second = listen(&Handle::current(), config(), drop).unwrap();
		drop(first);
		let current: DiscoveryInfo = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
		assert_eq!(current.socket_path, second.socket_path());
		drop(second);
		assert!(!path.exists());
	}

	#[cfg(windows)]
	#[tokio::test]
	async fn windows_path_is_a_discovery_file_without_an_explicit_json_flag() {
		let path = temp_path();
		let config = McpIpcConfig::from_cli(path.to_str(), None, None).unwrap();
		let handle = listen(&Handle::current(), config, drop).unwrap();
		let info: DiscoveryInfo = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
		let addr = tcp_address(&info.socket_path).unwrap().unwrap();
		assert!(TcpStream::connect(addr).await.is_ok());
		drop(handle);
		assert!(!path.exists());
	}

	#[cfg(windows)]
	#[tokio::test]
	async fn endpoint_path_does_not_replace_a_document() {
		let path = temp_path();
		fs::write(&path, b"document").unwrap();
		let config = McpIpcConfig::from_cli(path.to_str(), None, None).unwrap();
		assert!(matches!(listen(&Handle::current(), config, drop), Err(e) if e.kind() == io::ErrorKind::AlreadyExists));
		assert_eq!(fs::read(&path).unwrap(), b"document");
		fs::remove_file(path).unwrap();
	}

	#[cfg(unix)]
	#[tokio::test]
	async fn unix_paths_keep_socket_and_discovery_private() {
		use std::os::unix::fs::PermissionsExt;
		let path = temp_path();
		let socket = temp_path();
		let config = McpIpcConfig::from_cli(socket.to_str(), Some(path.clone()), None).unwrap();
		let handle = listen(&Handle::current(), config, drop).unwrap();
		for file in [&path, &socket] {
			assert_eq!(fs::metadata(file).unwrap().permissions().mode() & 0o777, 0o600);
		}
		assert!(tokio::net::UnixStream::connect(&socket).await.is_ok());
		drop(handle);
		assert!(!socket.exists() && !path.exists());
	}

	#[tokio::test]
	async fn dynamic_start_stop_restart_maintains_discovery_and_client_config() {
		let path = temp_path();
		let config = McpIpcConfig::from_cli(Some("tcp://127.0.0.1:0"), Some(path.clone()), None).unwrap();

		let first = listen(&Handle::current(), config.clone(), drop).unwrap();
		assert_eq!(first.discovery_path(), Some(path.as_path()));
		let first_info: DiscoveryInfo = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
		let first_addr = tcp_address(&first_info.socket_path).unwrap().unwrap();
		assert!(TcpStream::connect(first_addr).await.is_ok());

		let config_json = build_client_mcp_config_json(Path::new("graphite-mcp"), first.discovery_path());
		let parsed: Value = serde_json::from_str(&config_json).unwrap();
		assert_eq!(parsed["mcpServers"]["graphite"]["command"], "graphite-mcp");
		assert_eq!(parsed["mcpServers"]["graphite"]["args"][0], "--connect");
		assert_eq!(parsed["mcpServers"]["graphite"]["args"][1], path.to_string_lossy().as_ref());

		let fallback_json = build_client_mcp_config_json(Path::new("graphite-mcp"), None);
		let fallback_parsed: Value = serde_json::from_str(&fallback_json).unwrap();
		assert_eq!(fallback_parsed["mcpServers"]["graphite"]["args"][0], "--connect");
		assert!(
			fallback_parsed["mcpServers"]["graphite"]["args"][1]
				.as_str()
				.is_some_and(|p| p.ends_with("graphite-desktop.json")),
			"offline config should point to default discovery file"
		);

		// Stopping removes the discovery file cleanly.
		drop(first);
		assert!(!path.exists());

		// Restarting binds a fresh listener and restores the discovery file.
		let second = listen(&Handle::current(), config, drop).unwrap();
		let second_info: DiscoveryInfo = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
		let second_addr = tcp_address(&second_info.socket_path).unwrap().unwrap();
		assert!(TcpStream::connect(second_addr).await.is_ok());

		drop(second);
		assert!(!path.exists());
	}
}
