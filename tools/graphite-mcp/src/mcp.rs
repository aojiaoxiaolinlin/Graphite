//! Standard MCP JSON-RPC 2.0 protocol handler over stdio.

use crate::backend::EngineBackend;
use crate::engine::{DragTool, EngineError};
use crate::schema::all_tools;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use glam::DVec2;
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::time::Duration;

const DEFAULT_PROTOCOL_VERSION: &str = "2024-11-05";
const SUPPORTED_PROTOCOL_VERSIONS: &[&str] = &["2025-03-26", "2024-11-05"];

const SERVER_INSTRUCTIONS: &str = "Graphite vector document MCP server (supports headless and live desktop IPC backends). Start a session with `new_document` or `open_document` (or inspect the active document when connected to desktop), draft semantically layered vector artwork via `import_svg` (using `<g id=\"部件名\">` / `<path id=\"部件名\">` with closed contours for animation/skinning) or `create_shapes`, inspect the layer tree non-intrusively via `read_document` / `read_layers` / `read_paths`, apply single-undo edits using `apply_document_batch` or per-operation tools with `documentId` + `revision` optimistic locking and optional `requestId` idempotency, inspect rendered output via `export_png` (file path and/or inline MCP image), and persist projects with `save_document`.";

#[derive(Debug, Deserialize)]
struct JsonRpcRequest {
	jsonrpc: String,
	#[serde(default)]
	id: Option<Value>,
	method: String,
	#[serde(default)]
	params: Option<Value>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct InitializeParams {
	#[serde(default)]
	protocol_version: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ToolCallParams {
	name: String,
	#[serde(default)]
	arguments: Value,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct NewDocumentArgs {
	#[serde(default = "default_doc_name")]
	name: String,
}

fn default_doc_name() -> String {
	"Untitled Document".to_string()
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PathArgs {
	path: PathBuf,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SelectLayersArgs {
	layer_ids: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PointerDragArgs {
	tool: DragTool,
	from: DVec2,
	to: DVec2,
}

fn rpc_result(id: Value, result: Value) -> Value {
	json!({
		"jsonrpc": "2.0",
		"id": id,
		"result": result
	})
}

fn rpc_error(id: Value, code: i64, message: impl Into<String>) -> Value {
	json!({
		"jsonrpc": "2.0",
		"id": id,
		"error": {
			"code": code,
			"message": message.into()
		}
	})
}

fn tool_content<T: serde::Serialize>(value: &T, png: Option<Value>) -> Value {
	let text = serde_json::to_string_pretty(value).unwrap_or_else(|_| "{}".into());
	let mut content = vec![json!({ "type": "text", "text": text })];
	if let Some(data) = png {
		content.push(json!({ "type": "image", "data": data, "mimeType": "image/png" }));
	}
	json!({
		"content": content,
		"isError": false
	})
}

fn tool_error(message: impl Into<String>) -> Value {
	json!({
		"content": [{ "type": "text", "text": message.into() }],
		"isError": true
	})
}

fn map_engine_result<T: serde::Serialize>(result: Result<T, EngineError>) -> Result<Value, (i64, String)> {
	match result {
		Ok(val) => Ok(tool_content(&val, None)),
		Err(err) if err.is_invalid_params => Err((-32602, err.message)),
		Err(err) => Ok(tool_error(err.to_tool_message())),
	}
}

fn negotiate_protocol_version(requested: Option<&str>) -> String {
	match requested {
		Some(ver) if SUPPORTED_PROTOCOL_VERSIONS.contains(&ver) => ver.to_string(),
		_ => DEFAULT_PROTOCOL_VERSION.to_string(),
	}
}

pub struct McpServer<B: EngineBackend> {
	backend: B,
	timeout: Duration,
}

impl<B: EngineBackend> McpServer<B> {
	pub fn new(backend: B, timeout: Duration) -> Self {
		Self { backend, timeout }
	}

	/// Handle one JSON-RPC line. Returns `Some(response)` for requests and `None` for notifications.
	pub async fn handle_line(&mut self, line: &str) -> Option<Value> {
		let request: JsonRpcRequest = match serde_json::from_str(line) {
			Ok(req) => req,
			Err(err) => return Some(rpc_error(Value::Null, -32700, format!("Parse error: {err}"))),
		};

		if request.jsonrpc != "2.0" {
			return request.id.map(|id| rpc_error(id, -32600, "Invalid Request: jsonrpc must be \"2.0\""));
		}

		// Notifications have no `id` and must not produce a JSON-RPC response.
		let Some(id) = request.id else {
			return None;
		};

		let response = match request.method.as_str() {
			"initialize" => {
				let params: InitializeParams = match request.params {
					Some(val) => match serde_json::from_value(val) {
						Ok(p) => p,
						Err(err) => return Some(rpc_error(id, -32602, format!("Invalid initialize params: {err}"))),
					},
					None => InitializeParams { protocol_version: None },
				};
				let protocol_version = negotiate_protocol_version(params.protocol_version.as_deref());
				rpc_result(
					id,
					json!({
						"protocolVersion": protocol_version,
						"capabilities": {
							"tools": {
								"listChanged": false
							}
						},
						"serverInfo": {
							"name": "graphite-mcp",
							"version": env!("CARGO_PKG_VERSION")
						},
						"instructions": SERVER_INSTRUCTIONS
					}),
				)
			}
			"ping" => rpc_result(id, json!({})),
			"tools/list" => rpc_result(id, json!({ "tools": all_tools() })),
			"resources/list" => rpc_result(id, json!({ "resources": [] })),
			"prompts/list" => rpc_result(id, json!({ "prompts": [] })),
			"tools/call" => {
				let params: ToolCallParams = match request.params {
					Some(val) => match serde_json::from_value(val) {
						Ok(p) => p,
						Err(err) => return Some(rpc_error(id, -32602, format!("Invalid tools/call params: {err}"))),
					},
					None => return Some(rpc_error(id, -32602, "Missing params for tools/call")),
				};
				let args = if params.arguments.is_null() { json!({}) } else { params.arguments };
				match tokio::time::timeout(self.timeout, self.call_tool(&params.name, args)).await {
					Ok(Ok(tool_result)) => rpc_result(id, tool_result),
					Ok(Err(rpc_err)) => rpc_error(id, rpc_err.0, rpc_err.1),
					Err(_) => rpc_result(id, tool_error(format!("Tool '{}' timed out after {}s", params.name, self.timeout.as_secs()))),
				}
			}
			other => rpc_error(id, -32601, format!("Method not found: {other}")),
		};

		Some(response)
	}

	async fn call_tool(&mut self, name: &str, args: Value) -> Result<Value, (i64, String)> {
		match name {
			method if crate::animation::is_tool(method) || crate::animation::is_sequence_tool(method) => {
				let mut value = match self.backend.animation(method, args).await {
					Ok(value) => value,
					Err(error) => return map_engine_result::<Value>(Err(error)),
				};
				let image = value.as_object_mut().and_then(|object| object.remove("pngBase64"));
				Ok(tool_content(&value, image))
			}
			"new_document" => {
				let parsed: NewDocumentArgs = serde_json::from_value(args).map_err(|e| (-32602, format!("Invalid arguments for new_document: {e}")))?;
				map_engine_result(self.backend.new_document(parsed.name).await)
			}
			"open_document" => {
				let parsed: PathArgs = serde_json::from_value(args).map_err(|e| (-32602, format!("Invalid arguments for open_document: {e}")))?;
				map_engine_result(self.backend.open_document(parsed.path).await)
			}
			"save_document" => {
				let parsed: PathArgs = serde_json::from_value(args).map_err(|e| (-32602, format!("Invalid arguments for save_document: {e}")))?;
				map_engine_result(self.backend.save_document(parsed.path).await)
			}
			"read_document" => map_engine_result(self.backend.read_document().await),
			"read_layers" => map_engine_result(self.backend.read_layers(args).await),
			"read_paths" => map_engine_result(self.backend.read_paths(args).await),
			"read_layer_parameters" => map_engine_result(self.backend.read_layer_parameters(args).await),
			"create_shapes" => map_engine_result(self.backend.create_shapes(args).await),
			"import_svg" => map_engine_result(self.backend.import_svg(args).await),
			"edit_layers" => map_engine_result(self.backend.edit_layers(args).await),
			"edit_layer_parameters" => map_engine_result(self.backend.edit_layer_parameters(args).await),
			"add_procedural_modifier" => map_engine_result(self.backend.add_procedural_modifier(args).await),
			"group_layers" => map_engine_result(self.backend.group_layers(args).await),
			"boolean_layers" => map_engine_result(self.backend.boolean_layers(args).await),
			"delete_layers" => map_engine_result(self.backend.delete_layers(args).await),
			"duplicate_layers" => map_engine_result(self.backend.duplicate_layers(args).await),
			"move_layers" => map_engine_result(self.backend.move_layers(args).await),
			"apply_document_batch" => map_engine_result(self.backend.apply_document_batch(args).await),
			"undo" => map_engine_result(self.backend.undo().await),
			"redo" => map_engine_result(self.backend.redo().await),
			"select_layers" => {
				let parsed: SelectLayersArgs = serde_json::from_value(args).map_err(|e| (-32602, format!("Invalid arguments for select_layers: {e}")))?;
				map_engine_result(self.backend.select_layers(parsed.layer_ids).await)
			}
			"pointer_drag" => {
				let parsed: PointerDragArgs = serde_json::from_value(args).map_err(|e| (-32602, format!("Invalid arguments for pointer_drag: {e}")))?;
				map_engine_result(self.backend.pointer_drag(parsed.tool, parsed.from, parsed.to).await)
			}
			"export_png" => {
				let has_path = args.get("path").is_some_and(|v| !v.is_null());
				let include_image = args.get("includeImage").and_then(Value::as_bool).unwrap_or(!has_path);
				match self.backend.export_png(args).await {
					Ok(exported) => {
						let metadata = json!({
							"path": exported.path,
							"byteLength": exported.bytes.len(),
							"width": exported.width,
							"height": exported.height,
							"documentId": exported.document_id,
							"revision": exported.revision,
							"includedImage": include_image
						});
						let image = include_image.then(|| Value::String(BASE64_STANDARD.encode(&exported.bytes)));
						Ok(tool_content(&metadata, image))
					}
					Err(err) if err.is_invalid_params => Err((-32602, err.message)),
					Err(err) => Ok(tool_error(err.to_tool_message())),
				}
			}
			other => Err((-32601, format!("Unknown tool: {other}"))),
		}
	}
}

#[cfg(test)]
mod tests {
	use super::negotiate_protocol_version;

	#[test]
	fn protocol_version_negotiation() {
		assert_eq!(negotiate_protocol_version(Some("2025-03-26")), "2025-03-26");
		assert_eq!(negotiate_protocol_version(Some("2024-11-05")), "2024-11-05");
		assert_eq!(negotiate_protocol_version(Some("1999-01-01")), "2024-11-05");
		assert_eq!(negotiate_protocol_version(None), "2024-11-05");
	}
}
