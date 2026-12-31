//! Shared backend abstraction and local Unix Domain Socket IPC client (`DesktopIpcBackend`).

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

/// Discovery JSON written by `graphite --mcp-ipc` (e.g. `$XDG_RUNTIME_DIR/graphite-desktop.json`).
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveryInfo {
	pub pid: u32,
	pub socket_path: PathBuf,
	#[serde(default)]
	pub token: Option<String>,
}

/// Resolved connection target for [`DesktopIpcBackend`].
#[derive(Debug, Clone)]
pub struct DesktopIpcTarget {
	pub socket_path: PathBuf,
	pub token: Option<String>,
}

impl DesktopIpcTarget {
	/// Resolve a `--connect` target path (either a Unix socket path or a discovery `.json` file),
	/// optionally overriding the bearer token.
	pub fn resolve(connect_path: &Path, explicit_token: Option<String>) -> Result<Self, String> {
		let is_discovery_json = connect_path.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("json"));
		if is_discovery_json {
			let raw = std::fs::read_to_string(connect_path).map_err(|e| format!("Failed to read desktop IPC discovery file {}: {e}", connect_path.display()))?;
			let info: DiscoveryInfo = serde_json::from_str(&raw).map_err(|e| format!("Invalid desktop IPC discovery JSON in {}: {e}", connect_path.display()))?;
			return Ok(Self {
				socket_path: info.socket_path,
				token: explicit_token.or(info.token),
			});
		}

		// If the user passed a socket path directly without an explicit token, check for a sibling
		// discovery file (`graphite-desktop.json`) pointing at the same socket so auth works seamlessly.
		let discovered_token = if explicit_token.is_none() {
			find_token_for_socket(connect_path)
		} else {
			None
		};

		Ok(Self {
			socket_path: connect_path.to_path_buf(),
			token: explicit_token.or(discovered_token),
		})
	}
}

fn find_token_for_socket(socket_path: &Path) -> Option<String> {
	let mut candidates = Vec::new();
	if let Some(parent) = socket_path.parent() {
		candidates.push(parent.join("graphite-desktop.json"));
	}
	if let Ok(runtime_dir) = std::env::var("XDG_RUNTIME_DIR")
		&& !runtime_dir.is_empty()
	{
		candidates.push(PathBuf::from(runtime_dir).join("graphite-desktop.json"));
	}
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

/// Client backend communicating with a running `graphite` desktop instance over a local Unix Domain Socket.
#[cfg(unix)]
pub struct DesktopIpcBackend {
	socket_path: PathBuf,
	token: Option<String>,
	reader: BufReader<tokio::net::unix::OwnedReadHalf>,
	writer: tokio::net::unix::OwnedWriteHalf,
	next_id: u64,
}

#[cfg(unix)]
impl DesktopIpcBackend {
	pub async fn connect(target: DesktopIpcTarget) -> Result<Self, String> {
		let stream = tokio::net::UnixStream::connect(&target.socket_path)
			.await
			.map_err(|e| format!("Failed to connect to desktop IPC socket {}: {e}", target.socket_path.display()))?;
		let (read_half, write_half) = stream.into_split();
		Ok(Self {
			socket_path: target.socket_path,
			token: target.token,
			reader: BufReader::new(read_half),
			writer: write_half,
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

		self.writer
			.write_all(encoded.as_bytes())
			.await
			.map_err(|e| EngineError::runtime(format!("Desktop IPC write failed ({}): {e}", self.socket_path.display())))?;
		self.writer
			.flush()
			.await
			.map_err(|e| EngineError::runtime(format!("Desktop IPC flush failed ({}): {e}", self.socket_path.display())))?;

		let mut line = String::new();
		let read_bytes = self
			.reader
			.read_line(&mut line)
			.await
			.map_err(|e| EngineError::runtime(format!("Desktop IPC read failed ({}): {e}", self.socket_path.display())))?;
		if read_bytes == 0 {
			return Err(EngineError::runtime(format!("Desktop IPC connection closed while waiting for '{method}'")));
		}

		let response: IpcResponse = serde_json::from_str(line.trim()).map_err(|e| EngineError::runtime(format!("Malformed desktop IPC response for '{method}': {e}")))?;
		if response.id != id {
			return Err(EngineError::runtime(format!(
				"Desktop IPC response id mismatch for '{method}': expected {id}, got {}",
				response.id
			)));
		}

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

#[cfg(unix)]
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
	use std::time::{SystemTime, UNIX_EPOCH};
	use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

	#[cfg(unix)]
	#[tokio::test]
	async fn desktop_ipc_client_preserves_busy_and_stale_document_errors() {
		let stamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
		let dir = std::env::temp_dir().join(format!("graphite-mcp-ipc-test-{}-{stamp}", std::process::id()));
		std::fs::create_dir_all(&dir).unwrap();
		let sock_path = dir.join("desktop.sock");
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

		let listener = tokio::net::UnixListener::bind(&sock_path).unwrap();
		let server_task = tokio::spawn(async move {
			let (stream, _) = listener.accept().await.unwrap();
			let (r, mut w) = stream.into_split();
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
}
