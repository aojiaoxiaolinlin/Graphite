//! Shared backend abstraction and local desktop IPC client (`DesktopIpcBackend`).

pub use crate::endpoint::DiscoveryInfo;
use crate::endpoint::{IpcStream, runtime_dir, tcp_address};
use crate::engine::{DragTool, EngineError, EngineResult, ExportedPng, HeadlessEngine, SaveOutcome, png_dimensions};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use glam::DVec2;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + 'a>>;

/// Asynchronous backend interface shared by the in-process headless engine and the desktop IPC client.
///
/// Arguments and return values are JSON values matching the exact `serde` schemas of
/// `graphite_editor::selection` and `graphite-mcp`, so `DesktopIpcBackend` can forward requests
/// over the local socket without re-defining or duplicating editor selection types.
pub trait EngineBackend {
	fn animation<'a>(&'a mut self, method: &'a str, args: Value) -> BoxFuture<'a, EngineResult<Value>>;
	fn new_document(&mut self, name: String) -> BoxFuture<'_, EngineResult<Value>>;
	fn open_document(&mut self, path: PathBuf) -> BoxFuture<'_, EngineResult<Value>>;
	fn save_document(&mut self, path: PathBuf) -> BoxFuture<'_, EngineResult<SaveOutcome>>;
	fn read_document(&mut self) -> BoxFuture<'_, EngineResult<Value>>;
	fn read_layers(&mut self, args: Value) -> BoxFuture<'_, EngineResult<Value>>;
	fn read_paths(&mut self, args: Value) -> BoxFuture<'_, EngineResult<Value>>;
	fn read_layer_parameters(&mut self, args: Value) -> BoxFuture<'_, EngineResult<Value>>;
	fn create_shapes(&mut self, args: Value) -> BoxFuture<'_, EngineResult<Value>>;
	fn import_svg(&mut self, args: Value) -> BoxFuture<'_, EngineResult<Value>>;
	fn edit_layers(&mut self, args: Value) -> BoxFuture<'_, EngineResult<Value>>;
	fn edit_layer_parameters(&mut self, args: Value) -> BoxFuture<'_, EngineResult<Value>>;
	fn add_procedural_modifier(&mut self, args: Value) -> BoxFuture<'_, EngineResult<Value>>;
	fn group_layers(&mut self, args: Value) -> BoxFuture<'_, EngineResult<Value>>;
	fn boolean_layers(&mut self, args: Value) -> BoxFuture<'_, EngineResult<Value>>;
	fn delete_layers(&mut self, args: Value) -> BoxFuture<'_, EngineResult<Value>>;
	fn duplicate_layers(&mut self, args: Value) -> BoxFuture<'_, EngineResult<Value>>;
	fn move_layers(&mut self, args: Value) -> BoxFuture<'_, EngineResult<Value>>;
	fn apply_document_batch(&mut self, args: Value) -> BoxFuture<'_, EngineResult<Value>>;
	fn undo(&mut self) -> BoxFuture<'_, EngineResult<Value>>;
	fn redo(&mut self) -> BoxFuture<'_, EngineResult<Value>>;
	fn select_layers(&mut self, layer_ids: Vec<String>) -> BoxFuture<'_, EngineResult<Value>>;
	fn pointer_drag(&mut self, tool: DragTool, from: DVec2, to: DVec2) -> BoxFuture<'_, EngineResult<Value>>;
	fn export_png(&mut self, args: Value) -> BoxFuture<'_, EngineResult<ExportedPng>>;
}

/// Alias highlighting the in-process headless backend implementation.
pub type HeadlessBackend = HeadlessEngine;

impl EngineBackend for HeadlessEngine {
	fn animation<'a>(&'a mut self, method: &'a str, args: Value) -> BoxFuture<'a, EngineResult<Value>> {
		Box::pin(async move {
			if crate::animation::is_sequence_tool(method) {
				return self.dispatch_sequence(method, args).await;
			}
			let request = crate::schema::AnimationRequest::parse(method, args).map_err(EngineError::invalid_params)?;
			self.dispatch_animation(request).await
		})
	}

	fn new_document(&mut self, name: String) -> BoxFuture<'_, EngineResult<Value>> {
		Box::pin(async move { to_value(HeadlessEngine::new_document(self, name).await?) })
	}

	fn open_document(&mut self, path: PathBuf) -> BoxFuture<'_, EngineResult<Value>> {
		Box::pin(async move { to_value(HeadlessEngine::open_document(self, path).await?) })
	}

	fn save_document(&mut self, path: PathBuf) -> BoxFuture<'_, EngineResult<SaveOutcome>> {
		Box::pin(async move { HeadlessEngine::save_document(self, path).await })
	}

	fn read_document(&mut self) -> BoxFuture<'_, EngineResult<Value>> {
		Box::pin(async move { to_value(HeadlessEngine::read_document(self)?) })
	}

	fn read_layers(&mut self, args: Value) -> BoxFuture<'_, EngineResult<Value>> {
		Box::pin(async move {
			let request = serde_json::from_value(args).map_err(|e| EngineError::invalid_params(format!("Invalid arguments for read_layers: {e}")))?;
			to_value(HeadlessEngine::read_layers(self, &request)?)
		})
	}

	fn read_paths(&mut self, args: Value) -> BoxFuture<'_, EngineResult<Value>> {
		Box::pin(async move {
			let request = serde_json::from_value(args).map_err(|e| EngineError::invalid_params(format!("Invalid arguments for read_paths: {e}")))?;
			to_value(HeadlessEngine::read_paths(self, &request)?)
		})
	}

	fn read_layer_parameters(&mut self, args: Value) -> BoxFuture<'_, EngineResult<Value>> {
		Box::pin(async move {
			let request = serde_json::from_value(args).map_err(|e| EngineError::invalid_params(format!("Invalid arguments for read_layer_parameters: {e}")))?;
			to_value(HeadlessEngine::read_layer_parameters(self, &request)?)
		})
	}

	fn create_shapes(&mut self, args: Value) -> BoxFuture<'_, EngineResult<Value>> {
		Box::pin(async move {
			let request = serde_json::from_value(args).map_err(|e| EngineError::invalid_params(format!("Invalid arguments for create_shapes: {e}")))?;
			to_value(HeadlessEngine::create_shapes(self, &request).await?)
		})
	}

	fn import_svg(&mut self, args: Value) -> BoxFuture<'_, EngineResult<Value>> {
		Box::pin(async move {
			let request = serde_json::from_value(args).map_err(|e| EngineError::invalid_params(format!("Invalid arguments for import_svg: {e}")))?;
			to_value(HeadlessEngine::import_svg(self, &request).await?)
		})
	}

	fn edit_layers(&mut self, args: Value) -> BoxFuture<'_, EngineResult<Value>> {
		Box::pin(async move {
			let request = serde_json::from_value(args).map_err(|e| EngineError::invalid_params(format!("Invalid arguments for edit_layers: {e}")))?;
			to_value(HeadlessEngine::edit_layers(self, &request).await?)
		})
	}

	fn edit_layer_parameters(&mut self, args: Value) -> BoxFuture<'_, EngineResult<Value>> {
		Box::pin(async move {
			let request = serde_json::from_value(args).map_err(|e| EngineError::invalid_params(format!("Invalid arguments for edit_layer_parameters: {e}")))?;
			to_value(HeadlessEngine::edit_layer_parameters(self, &request).await?)
		})
	}

	fn add_procedural_modifier(&mut self, args: Value) -> BoxFuture<'_, EngineResult<Value>> {
		Box::pin(async move {
			let request = serde_json::from_value(args).map_err(|e| EngineError::invalid_params(format!("Invalid arguments for add_procedural_modifier: {e}")))?;
			to_value(HeadlessEngine::add_procedural_modifier(self, &request).await?)
		})
	}

	fn group_layers(&mut self, args: Value) -> BoxFuture<'_, EngineResult<Value>> {
		Box::pin(async move {
			let request = serde_json::from_value(args).map_err(|e| EngineError::invalid_params(format!("Invalid arguments for group_layers: {e}")))?;
			to_value(HeadlessEngine::group_layers(self, &request).await?)
		})
	}

	fn boolean_layers(&mut self, args: Value) -> BoxFuture<'_, EngineResult<Value>> {
		Box::pin(async move {
			let request = serde_json::from_value(args).map_err(|e| EngineError::invalid_params(format!("Invalid arguments for boolean_layers: {e}")))?;
			to_value(HeadlessEngine::boolean_layers(self, &request).await?)
		})
	}

	fn delete_layers(&mut self, args: Value) -> BoxFuture<'_, EngineResult<Value>> {
		Box::pin(async move {
			let request = serde_json::from_value(args).map_err(|e| EngineError::invalid_params(format!("Invalid arguments for delete_layers: {e}")))?;
			to_value(HeadlessEngine::delete_layers(self, &request).await?)
		})
	}

	fn duplicate_layers(&mut self, args: Value) -> BoxFuture<'_, EngineResult<Value>> {
		Box::pin(async move {
			let request = serde_json::from_value(args).map_err(|e| EngineError::invalid_params(format!("Invalid arguments for duplicate_layers: {e}")))?;
			to_value(HeadlessEngine::duplicate_layers(self, &request).await?)
		})
	}

	fn move_layers(&mut self, args: Value) -> BoxFuture<'_, EngineResult<Value>> {
		Box::pin(async move {
			let request = serde_json::from_value(args).map_err(|e| EngineError::invalid_params(format!("Invalid arguments for move_layers: {e}")))?;
			to_value(HeadlessEngine::move_layers(self, &request).await?)
		})
	}

	fn apply_document_batch(&mut self, args: Value) -> BoxFuture<'_, EngineResult<Value>> {
		Box::pin(async move {
			let request = serde_json::from_value(args).map_err(|e| EngineError::invalid_params(format!("Invalid arguments for apply_document_batch: {e}")))?;
			to_value(HeadlessEngine::apply_document_batch(self, &request).await?)
		})
	}

	fn undo(&mut self) -> BoxFuture<'_, EngineResult<Value>> {
		Box::pin(async move { to_value(HeadlessEngine::undo(self).await?) })
	}

	fn redo(&mut self) -> BoxFuture<'_, EngineResult<Value>> {
		Box::pin(async move { to_value(HeadlessEngine::redo(self).await?) })
	}

	fn select_layers(&mut self, layer_ids: Vec<String>) -> BoxFuture<'_, EngineResult<Value>> {
		Box::pin(async move { to_value(HeadlessEngine::select_layers(self, layer_ids).await?) })
	}

	fn pointer_drag(&mut self, tool: DragTool, from: DVec2, to: DVec2) -> BoxFuture<'_, EngineResult<Value>> {
		Box::pin(async move { to_value(HeadlessEngine::pointer_drag(self, tool, from, to).await?) })
	}

	fn export_png(&mut self, args: Value) -> BoxFuture<'_, EngineResult<ExportedPng>> {
		Box::pin(async move {
			#[derive(Deserialize)]
			#[serde(rename_all = "camelCase", deny_unknown_fields)]
			struct ExportArgs {
				path: Option<PathBuf>,
				#[allow(dead_code)]
				include_image: Option<bool>,
				#[serde(flatten)]
				options: graphite_editor::selection::ExportPngOptions,
			}
			let parsed: ExportArgs = serde_json::from_value(args).map_err(|e| EngineError::invalid_params(format!("Invalid arguments for export_png: {e}")))?;
			HeadlessEngine::export_png(self, parsed.path, parsed.options).await
		})
	}
}

pub(crate) fn to_value<T: Serialize>(value: T) -> EngineResult<Value> {
	serde_json::to_value(value).map_err(|e| EngineError::runtime(format!("Serialization error: {e}")))
}

/// Resolved connection target for [`DesktopIpcBackend`].
#[derive(Debug, Clone)]
pub struct DesktopIpcTarget {
	pub socket_path: PathBuf,
	pub token: Option<String>,
}

impl DesktopIpcTarget {
	/// Resolve a `--connect` target path (Unix socket, loopback TCP URI or discovery file),
	/// optionally overriding the bearer token.
	pub fn resolve(connect_path: &Path, explicit_token: Option<String>) -> Result<Self, String> {
		let tcp = tcp_address(connect_path).map_err(|err| err.to_string())?;
		let is_discovery_json = connect_path.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("json"));
		if tcp.is_none() && (is_discovery_json || connect_path.is_file()) {
			let raw = std::fs::read_to_string(connect_path).map_err(|e| format!("Failed to read desktop IPC discovery file {}: {e}", connect_path.display()))?;
			let info: DiscoveryInfo = serde_json::from_str(&raw).map_err(|e| format!("Invalid desktop IPC discovery JSON in {}: {e}", connect_path.display()))?;
			validate_target(tcp_address(&info.socket_path).map_err(|err| err.to_string())?)?;
			return Ok(Self {
				socket_path: info.socket_path,
				token: explicit_token.or(info.token),
			});
		}

		validate_target(tcp)?;
		// If the user passed a socket path directly without an explicit token, check for a sibling
		// discovery file (`graphite-desktop.json`) pointing at the same socket so auth works seamlessly.
		Ok(Self {
			socket_path: connect_path.to_path_buf(),
			token: explicit_token.or_else(|| find_token_for_socket(connect_path, tcp.is_some())),
		})
	}
}

fn validate_target(address: Option<std::net::SocketAddrV4>) -> Result<(), String> {
	match address {
		Some(addr) if addr.port() == 0 => Err("Use the published desktop IPC port or its discovery file, not port 0".into()),
		#[cfg(not(unix))]
		None => Err("Expected a loopback TCP URI or desktop IPC discovery file".into()),
		_ => Ok(()),
	}
}

fn find_token_for_socket(socket_path: &Path, tcp: bool) -> Option<String> {
	let mut candidates = Vec::new();
	if !tcp && let Some(parent) = socket_path.parent() {
		candidates.push(parent.join("graphite-desktop.json"));
	}
	candidates.push(runtime_dir().join("graphite-desktop.json"));
	for candidate in candidates {
		let Ok(raw) = std::fs::read_to_string(&candidate) else { continue };
		let Ok(info) = serde_json::from_str::<DiscoveryInfo>(&raw) else { continue };
		if info.socket_path == socket_path && info.token.is_some() {
			return info.token;
		}
	}
	None
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct IpcRequest<'a> {
	id: u64,
	#[serde(skip_serializing_if = "Option::is_none")]
	token: Option<&'a str>,
	method: &'a str,
	params: Value,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct IpcResponse {
	id: u64,
	ok: bool,
	#[serde(default)]
	result: Option<Value>,
	#[serde(default)]
	error: Option<IpcErrorPayload>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct IpcErrorPayload {
	code: String,
	message: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct IpcExportedPng {
	png_base64: String,
	#[serde(default)]
	path: Option<String>,
	#[serde(default)]
	width: Option<u32>,
	#[serde(default)]
	height: Option<u32>,
	document_id: String,
	revision: String,
}

/// Client backend for both local desktop transports.
pub struct DesktopIpcBackend {
	socket_path: PathBuf,
	token: Option<String>,
	stream: Option<BufReader<Box<dyn IpcStream>>>,
	next_id: u64,
}

async fn connect_stream(path: &Path) -> Result<BufReader<Box<dyn IpcStream>>, String> {
	let connect_error = |err| format!("Failed to connect to desktop IPC socket {}: {err}", path.display());
	let stream: Box<dyn IpcStream> = match tcp_address(path).map_err(|err| err.to_string())? {
		Some(addr) => {
			let tcp = tokio::net::TcpStream::connect(addr).await.map_err(connect_error)?;
			tcp.set_nodelay(true).map_err(connect_error)?;
			Box::new(tcp)
		}
		#[cfg(unix)]
		None => Box::new(tokio::net::UnixStream::connect(path).await.map_err(connect_error)?),
		#[cfg(not(unix))]
		None => return Err("Expected a loopback TCP URI in the desktop discovery file".into()),
	};
	Ok(BufReader::new(stream))
}

impl DesktopIpcBackend {
	pub async fn connect(target: DesktopIpcTarget) -> Result<Self, String> {
		let stream = connect_stream(&target.socket_path).await?;
		Ok(Self {
			socket_path: target.socket_path,
			token: target.token,
			stream: Some(stream),
			next_id: 1,
		})
	}

	pub fn socket_path(&self) -> &Path {
		&self.socket_path
	}

	async fn call(&mut self, method: &str, params: Value) -> EngineResult<Value> {
		let id = self.next_id;
		self.next_id = self.next_id.wrapping_add(1);
		let request = IpcRequest {
			id,
			token: self.token.as_deref(),
			method,
			params,
		};
		let mut encoded = serde_json::to_string(&request).map_err(|e| EngineError::runtime(format!("Failed to encode IPC request: {e}")))?;
		encoded.push('\n');

		// Keep the stream only after a complete matching response. A cancelled or failed call
		// must not leave a late reply for the next call, or replay a possibly committed write.
		let mut stream = match self.stream.take() {
			Some(stream) => stream,
			None => connect_stream(&self.socket_path).await.map_err(EngineError::runtime)?,
		};
		stream
			.write_all(encoded.as_bytes())
			.await
			.map_err(|e| EngineError::runtime(format!("Desktop IPC write failed ({}): {e}", self.socket_path.display())))?;
		stream
			.flush()
			.await
			.map_err(|e| EngineError::runtime(format!("Desktop IPC flush failed ({}): {e}", self.socket_path.display())))?;

		let mut line = String::new();
		let read_bytes = stream
			.read_line(&mut line)
			.await
			.map_err(|e| EngineError::runtime(format!("Desktop IPC read failed ({}): {e}", self.socket_path.display())))?;
		if read_bytes == 0 {
			return Err(EngineError::runtime(format!("Desktop IPC connection closed while waiting for '{method}'")));
		}

		let response: IpcResponse = serde_json::from_str(line.trim()).map_err(|e| EngineError::runtime(format!("Malformed desktop IPC response for '{method}': {e}")))?;
		if response.id != id {
			return Err(EngineError::runtime(format!("Desktop IPC response id mismatch for '{method}': expected {id}, got {}", response.id)));
		}

		self.stream = Some(stream);
		if response.ok {
			Ok(response.result.unwrap_or(Value::Null))
		} else {
			let err = response.error.unwrap_or(IpcErrorPayload {
				code: "InternalError".to_string(),
				message: "Unknown desktop IPC error".to_string(),
			});
			Err(EngineError::from_code(err.code, err.message))
		}
	}
}

impl EngineBackend for DesktopIpcBackend {
	fn animation<'a>(&'a mut self, method: &'a str, args: Value) -> BoxFuture<'a, EngineResult<Value>> {
		Box::pin(async move { self.call(method, args).await })
	}

	fn new_document(&mut self, name: String) -> BoxFuture<'_, EngineResult<Value>> {
		Box::pin(async move { self.call("new_document", json!({ "name": name })).await })
	}

	fn open_document(&mut self, path: PathBuf) -> BoxFuture<'_, EngineResult<Value>> {
		Box::pin(async move { self.call("open_document", json!({ "path": path })).await })
	}

	fn save_document(&mut self, path: PathBuf) -> BoxFuture<'_, EngineResult<SaveOutcome>> {
		Box::pin(async move {
			let val = self.call("save_document", json!({ "path": path })).await?;
			serde_json::from_value(val).map_err(|e| EngineError::runtime(format!("Invalid save_document response from desktop IPC: {e}")))
		})
	}

	fn read_document(&mut self) -> BoxFuture<'_, EngineResult<Value>> {
		Box::pin(async move { self.call("read_document", json!({})).await })
	}

	fn read_layers(&mut self, args: Value) -> BoxFuture<'_, EngineResult<Value>> {
		Box::pin(async move { self.call("read_layers", args).await })
	}

	fn read_paths(&mut self, args: Value) -> BoxFuture<'_, EngineResult<Value>> {
		Box::pin(async move { self.call("read_paths", args).await })
	}

	fn read_layer_parameters(&mut self, args: Value) -> BoxFuture<'_, EngineResult<Value>> {
		Box::pin(async move { self.call("read_layer_parameters", args).await })
	}

	fn create_shapes(&mut self, args: Value) -> BoxFuture<'_, EngineResult<Value>> {
		Box::pin(async move { self.call("create_shapes", args).await })
	}

	fn import_svg(&mut self, args: Value) -> BoxFuture<'_, EngineResult<Value>> {
		Box::pin(async move { self.call("import_svg", args).await })
	}

	fn edit_layers(&mut self, args: Value) -> BoxFuture<'_, EngineResult<Value>> {
		Box::pin(async move { self.call("edit_layers", args).await })
	}

	fn edit_layer_parameters(&mut self, args: Value) -> BoxFuture<'_, EngineResult<Value>> {
		Box::pin(async move { self.call("edit_layer_parameters", args).await })
	}

	fn add_procedural_modifier(&mut self, args: Value) -> BoxFuture<'_, EngineResult<Value>> {
		Box::pin(async move { self.call("add_procedural_modifier", args).await })
	}

	fn group_layers(&mut self, args: Value) -> BoxFuture<'_, EngineResult<Value>> {
		Box::pin(async move { self.call("group_layers", args).await })
	}

	fn boolean_layers(&mut self, args: Value) -> BoxFuture<'_, EngineResult<Value>> {
		Box::pin(async move { self.call("boolean_layers", args).await })
	}

	fn delete_layers(&mut self, args: Value) -> BoxFuture<'_, EngineResult<Value>> {
		Box::pin(async move { self.call("delete_layers", args).await })
	}

	fn duplicate_layers(&mut self, args: Value) -> BoxFuture<'_, EngineResult<Value>> {
		Box::pin(async move { self.call("duplicate_layers", args).await })
	}

	fn move_layers(&mut self, args: Value) -> BoxFuture<'_, EngineResult<Value>> {
		Box::pin(async move { self.call("move_layers", args).await })
	}

	fn apply_document_batch(&mut self, args: Value) -> BoxFuture<'_, EngineResult<Value>> {
		Box::pin(async move { self.call("apply_document_batch", args).await })
	}

	fn undo(&mut self) -> BoxFuture<'_, EngineResult<Value>> {
		Box::pin(async move { self.call("undo", json!({})).await })
	}

	fn redo(&mut self) -> BoxFuture<'_, EngineResult<Value>> {
		Box::pin(async move { self.call("redo", json!({})).await })
	}

	fn select_layers(&mut self, layer_ids: Vec<String>) -> BoxFuture<'_, EngineResult<Value>> {
		Box::pin(async move { self.call("select_layers", json!({ "layerIds": layer_ids })).await })
	}

	fn pointer_drag(&mut self, tool: DragTool, from: DVec2, to: DVec2) -> BoxFuture<'_, EngineResult<Value>> {
		Box::pin(async move { self.call("pointer_drag", json!({ "tool": tool, "from": [from.x, from.y], "to": [to.x, to.y] })).await })
	}

	fn export_png(&mut self, args: Value) -> BoxFuture<'_, EngineResult<ExportedPng>> {
		Box::pin(async move {
			let val = self.call("export_png", args).await?;
			let payload: IpcExportedPng = serde_json::from_value(val).map_err(|e| EngineError::runtime(format!("Invalid export_png response from desktop IPC: {e}")))?;
			let bytes = BASE64_STANDARD
				.decode(&payload.png_base64)
				.map_err(|e| EngineError::runtime(format!("Invalid base64 PNG from desktop IPC: {e}")))?;
			let dimensions = png_dimensions(&bytes);
			Ok(ExportedPng {
				width: payload.width.or_else(|| dimensions.map(|(w, _)| w)),
				height: payload.height.or_else(|| dimensions.map(|(_, h)| h)),
				bytes,
				path: payload.path,
				document_id: payload.document_id,
				revision: payload.revision,
			})
		})
	}
}

#[cfg(test)]
mod tests {
	use super::{DesktopIpcBackend, DesktopIpcTarget, EngineBackend};
	use serde_json::{Value, json};
	use std::path::{Path, PathBuf};
	use std::time::{SystemTime, UNIX_EPOCH};
	use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
	use tokio::net::TcpListener;

	fn test_dir() -> PathBuf {
		let stamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
		let dir = std::env::temp_dir().join(format!("graphite-mcp-ipc-test-{}-{stamp}", std::process::id()));
		std::fs::create_dir_all(&dir).unwrap();
		dir
	}

	#[cfg(unix)]
	#[tokio::test]
	async fn unix_client_preserves_busy_and_stale_document_errors() {
		let dir = test_dir();
		let path = dir.join("desktop.sock");
		let listener = tokio::net::UnixListener::bind(&path).unwrap();
		check_protocol(dir, path, async move { listener.accept().await.unwrap().0 }).await;
	}

	#[tokio::test]
	async fn tcp_client_preserves_busy_and_stale_document_errors() {
		let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
		let path = PathBuf::from(format!("tcp://{}", listener.local_addr().unwrap()));
		check_protocol(test_dir(), path, async move { listener.accept().await.unwrap().0 }).await;
	}

	async fn check_protocol<S: super::IpcStream>(dir: PathBuf, sock_path: PathBuf, accept: impl Future<Output = S> + Send + 'static) {
		let discovery_path = dir.join("graphite-desktop.json");
		let token = "test-secret-token";
		std::fs::write(
			&discovery_path,
			serde_json::to_string(&json!({
				"pid": std::process::id(),
				"socketPath": sock_path,
				"token": token,
			}))
			.unwrap(),
		)
		.unwrap();

		let server_task = tokio::spawn(async move {
			let (r, mut w) = tokio::io::split(accept.await);
			let mut lines = BufReader::new(r).lines();
			while let Some(line) = lines.next_line().await.unwrap() {
				let req: Value = serde_json::from_str(&line).unwrap();
				assert_eq!(req["token"].as_str(), Some(token));
				let id = req["id"].as_u64().unwrap();
				let reply = match req["method"].as_str().unwrap() {
					"read_document" => json!({
						"id": id,
						"ok": true,
						"result": { "documentId": "1", "revision": "rev-1", "geometryPending": false, "selectedLayerIds": [], "layers": [] }
					}),
					"edit_layers" if req["params"]["requestId"] == "req-busy" => json!({
						"id": id,
						"ok": false,
						"error": { "code": "Busy", "message": "Finish the active edit or history preview first" }
					}),
					"edit_layers" => json!({
						"id": id,
						"ok": false,
						"error": { "code": "StaleDocument", "message": "Document changed, read the selection again" }
					}),
					other => panic!("Unexpected method: {other}"),
				};
				let mut out = serde_json::to_string(&reply).unwrap();
				out.push('\n');
				w.write_all(out.as_bytes()).await.unwrap();
			}
		});

		let target = DesktopIpcTarget::resolve(&discovery_path, None).unwrap();
		let mut client = DesktopIpcBackend::connect(target).await.unwrap();

		let snap = client.read_document().await.unwrap();
		assert_eq!(snap["revision"], "rev-1");

		let busy_err = client
			.edit_layers(json!({ "documentId": "1", "revision": "rev-1", "requestId": "req-busy", "edits": [] }))
			.await
			.unwrap_err();
		assert_eq!(busy_err.code.as_deref(), Some("Busy"));
		assert!(busy_err.to_tool_message().contains("Busy"));
		assert!(busy_err.to_tool_message().contains("Finish the active edit"));

		let stale_err = client
			.edit_layers(json!({ "documentId": "1", "revision": "rev-1", "requestId": "req-stale", "edits": [] }))
			.await
			.unwrap_err();
		assert_eq!(stale_err.code.as_deref(), Some("StaleDocument"));
		assert!(stale_err.to_tool_message().contains("StaleDocument"));
		assert!(stale_err.to_tool_message().contains("Document changed"));

		drop(client);
		server_task.await.unwrap();
		let _ = std::fs::remove_dir_all(&dir);
	}

	#[test]
	fn endpoint_files_validate_addresses_and_allow_token_override() {
		let dir = test_dir();
		let path = dir.join("桌面.endpoint");
		for address in [
			"tcp://127.0.0.1:0",
			"tcp://0.0.0.0:80",
			"tcp://127.0.0.2:80",
			"tcp://localhost:80",
			"tcp://127.0.0.1:65536",
			"tcp://127.0.0.1:80/path",
		] {
			assert!(DesktopIpcTarget::resolve(Path::new(address), None).is_err());
			std::fs::write(&path, json!({"pid": 42, "socketPath": address}).to_string()).unwrap();
			assert!(DesktopIpcTarget::resolve(&path, None).is_err());
		}
		let uri = "tcp://127.0.0.1:4242";
		std::fs::write(&path, json!({"pid": 42, "socketPath": uri, "token": "default"}).to_string()).unwrap();
		let target = DesktopIpcTarget::resolve(&path, Some("override".into())).unwrap();
		assert_eq!(target.socket_path, Path::new(uri));
		assert_eq!(target.token.as_deref(), Some("override"));
		std::fs::remove_dir_all(dir).unwrap();
	}

	#[tokio::test]
	async fn reconnect_after_eof_and_timeout_never_replays_a_write() {
		let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
		let uri = format!("tcp://{}", listener.local_addr().unwrap());
		let target = DesktopIpcTarget::resolve(Path::new(&uri), Some("test".into())).unwrap();
		let mut client = DesktopIpcBackend::connect(target).await.unwrap();
		let server = tokio::spawn(async move {
			for id in 1..=3 {
				let (stream, _) = listener.accept().await.unwrap();
				let mut stream = BufReader::new(stream);
				let mut line = String::new();
				stream.read_line(&mut line).await.unwrap();
				let req: Value = serde_json::from_str(&line).unwrap();
				assert_eq!(req["id"], id);
				assert_eq!(req["method"], if id == 1 { "edit_layers" } else { "read_document" });
				if id == 2 {
					// Wait for timeout cancellation to close this connection.
					assert_eq!(stream.read_line(&mut line).await.unwrap(), 0);
				} else if id == 3 {
					stream.write_all(b"{\"id\":3,\"ok\":true,\"result\":42}\n").await.unwrap();
				}
			}
		});
		assert!(client.edit_layers(json!({})).await.is_err());
		assert!(tokio::time::timeout(std::time::Duration::from_millis(200), client.read_document()).await.is_err());
		assert_eq!(tokio::time::timeout(std::time::Duration::from_secs(5), client.read_document()).await.unwrap().unwrap(), 42);
		server.await.unwrap();
	}
}
