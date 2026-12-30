//! Standard MCP JSON-RPC 2.0 protocol handler over stdio.

use crate::engine::{DragTool, HeadlessEngine};
use crate::schema::all_tools;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use glam::DVec2;
use graphite_editor::selection::{
	AddProceduralModifier, BatchDocumentOps, BooleanLayers, CreateShapes, DeleteLayers, DuplicateLayers, EditLayerParameters, EditLayers, ExportPngOptions, GroupLayers, MoveLayers,
	ReadLayerParameters, ReadLayers, ReadPaths,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::time::Duration;

const DEFAULT_PROTOCOL_VERSION: &str = "2024-11-05";
const SUPPORTED_PROTOCOL_VERSIONS: &[&str] = &["2025-03-26", "2024-11-05"];

const SERVER_INSTRUCTIONS: &str = "Graphite headless vector document MCP server. Start a session with `new_document` or `open_document`, inspect the layer tree non-intrusively via `read_document` / `read_layers` / `read_paths`, apply single-undo edits using `apply_document_batch` or per-operation tools with `documentId` + `revision` optimistic locking and optional `requestId` idempotency, inspect rendered output via `export_png` (file path and/or inline MCP image), and persist projects with `save_document`.";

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

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ExportPngArgs {
	path: Option<PathBuf>,
	include_image: Option<bool>,
	#[serde(flatten)]
	options: ExportPngOptions,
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

fn tool_ok_json<T: serde::Serialize>(value: &T) -> Value {
	let text = serde_json::to_string_pretty(value).unwrap_or_else(|_| "{}".into());
	json!({
		"content": [{ "type": "text", "text": text }],
		"isError": false
	})
}

fn tool_error(message: impl Into<String>) -> Value {
	json!({
		"content": [{ "type": "text", "text": message.into() }],
		"isError": true
	})
}

fn negotiate_protocol_version(requested: Option<&str>) -> String {
	match requested {
		Some(ver) if SUPPORTED_PROTOCOL_VERSIONS.contains(&ver) => ver.to_string(),
		_ => DEFAULT_PROTOCOL_VERSION.to_string(),
	}
}

pub struct McpServer {
	engine: HeadlessEngine,
	timeout: Duration,
}

impl McpServer {
	pub fn new(engine: HeadlessEngine, timeout: Duration) -> Self {
		Self { engine, timeout }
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
			"new_document" => {
				let parsed: NewDocumentArgs = serde_json::from_value(args).map_err(|e| (-32602, format!("Invalid arguments for new_document: {e}")))?;
				Ok(match self.engine.new_document(parsed.name).await {
					Ok(snapshot) => tool_ok_json(&snapshot),
					Err(err) => tool_error(err),
				})
			}
			"open_document" => {
				let parsed: PathArgs = serde_json::from_value(args).map_err(|e| (-32602, format!("Invalid arguments for open_document: {e}")))?;
				Ok(match self.engine.open_document(parsed.path).await {
					Ok(snapshot) => tool_ok_json(&snapshot),
					Err(err) => tool_error(err),
				})
			}
			"save_document" => {
				let parsed: PathArgs = serde_json::from_value(args).map_err(|e| (-32602, format!("Invalid arguments for save_document: {e}")))?;
				Ok(match self.engine.save_document(parsed.path).await {
					Ok(outcome) => tool_ok_json(&outcome),
					Err(err) => tool_error(err),
				})
			}
			"read_document" => Ok(match self.engine.read_document() {
				Ok(snapshot) => tool_ok_json(&snapshot),
				Err(err) => tool_error(err),
			}),
			"read_layers" => {
				let parsed: ReadLayers = serde_json::from_value(args).map_err(|e| (-32602, format!("Invalid arguments for read_layers: {e}")))?;
				Ok(match self.engine.read_layers(&parsed) {
					Ok(snapshot) => tool_ok_json(&snapshot),
					Err(err) => tool_error(err),
				})
			}
			"read_paths" => {
				let parsed: ReadPaths = serde_json::from_value(args).map_err(|e| (-32602, format!("Invalid arguments for read_paths: {e}")))?;
				Ok(match self.engine.read_paths(&parsed) {
					Ok(paths) => tool_ok_json(&paths),
					Err(err) => tool_error(err),
				})
			}
			"read_layer_parameters" => {
				let parsed: ReadLayerParameters = serde_json::from_value(args).map_err(|e| (-32602, format!("Invalid arguments for read_layer_parameters: {e}")))?;
				Ok(match self.engine.read_layer_parameters(&parsed) {
					Ok(params) => tool_ok_json(&params),
					Err(err) => tool_error(err),
				})
			}
			"create_shapes" => {
				let parsed: CreateShapes = serde_json::from_value(args).map_err(|e| (-32602, format!("Invalid arguments for create_shapes: {e}")))?;
				Ok(match self.engine.create_shapes(&parsed).await {
					Ok(snapshot) => tool_ok_json(&snapshot),
					Err(err) => tool_error(err),
				})
			}
			"edit_layers" => {
				let parsed: EditLayers = serde_json::from_value(args).map_err(|e| (-32602, format!("Invalid arguments for edit_layers: {e}")))?;
				Ok(match self.engine.edit_layers(&parsed).await {
					Ok(outcome) => tool_ok_json(&outcome),
					Err(err) => tool_error(err),
				})
			}
			"edit_layer_parameters" => {
				let parsed: EditLayerParameters = serde_json::from_value(args).map_err(|e| (-32602, format!("Invalid arguments for edit_layer_parameters: {e}")))?;
				Ok(match self.engine.edit_layer_parameters(&parsed).await {
					Ok(outcome) => tool_ok_json(&outcome),
					Err(err) => tool_error(err),
				})
			}
			"add_procedural_modifier" => {
				let parsed: AddProceduralModifier = serde_json::from_value(args).map_err(|e| (-32602, format!("Invalid arguments for add_procedural_modifier: {e}")))?;
				Ok(match self.engine.add_procedural_modifier(&parsed).await {
					Ok(outcome) => tool_ok_json(&outcome),
					Err(err) => tool_error(err),
				})
			}
			"group_layers" => {
				let parsed: GroupLayers = serde_json::from_value(args).map_err(|e| (-32602, format!("Invalid arguments for group_layers: {e}")))?;
				Ok(match self.engine.group_layers(&parsed).await {
					Ok(outcome) => tool_ok_json(&outcome),
					Err(err) => tool_error(err),
				})
			}
			"boolean_layers" => {
				let parsed: BooleanLayers = serde_json::from_value(args).map_err(|e| (-32602, format!("Invalid arguments for boolean_layers: {e}")))?;
				Ok(match self.engine.boolean_layers(&parsed).await {
					Ok(outcome) => tool_ok_json(&outcome),
					Err(err) => tool_error(err),
				})
			}
			"delete_layers" => {
				let parsed: DeleteLayers = serde_json::from_value(args).map_err(|e| (-32602, format!("Invalid arguments for delete_layers: {e}")))?;
				Ok(match self.engine.delete_layers(&parsed).await {
					Ok(outcome) => tool_ok_json(&outcome),
					Err(err) => tool_error(err),
				})
			}
			"duplicate_layers" => {
				let parsed: DuplicateLayers = serde_json::from_value(args).map_err(|e| (-32602, format!("Invalid arguments for duplicate_layers: {e}")))?;
				Ok(match self.engine.duplicate_layers(&parsed).await {
					Ok(outcome) => tool_ok_json(&outcome),
					Err(err) => tool_error(err),
				})
			}
			"move_layers" => {
				let parsed: MoveLayers = serde_json::from_value(args).map_err(|e| (-32602, format!("Invalid arguments for move_layers: {e}")))?;
				Ok(match self.engine.move_layers(&parsed).await {
					Ok(outcome) => tool_ok_json(&outcome),
					Err(err) => tool_error(err),
				})
			}
			"apply_document_batch" => {
				let parsed: BatchDocumentOps = serde_json::from_value(args).map_err(|e| (-32602, format!("Invalid arguments for apply_document_batch: {e}")))?;
				Ok(match self.engine.apply_document_batch(&parsed).await {
					Ok(outcome) => tool_ok_json(&outcome),
					Err(err) => tool_error(err),
				})
			}
			"undo" => Ok(match self.engine.undo().await {
				Ok(snapshot) => tool_ok_json(&snapshot),
				Err(err) => tool_error(err),
			}),
			"redo" => Ok(match self.engine.redo().await {
				Ok(snapshot) => tool_ok_json(&snapshot),
				Err(err) => tool_error(err),
			}),
			"select_layers" => {
				let parsed: SelectLayersArgs = serde_json::from_value(args).map_err(|e| (-32602, format!("Invalid arguments for select_layers: {e}")))?;
				Ok(match self.engine.select_layers(parsed.layer_ids).await {
					Ok(snapshot) => tool_ok_json(&snapshot),
					Err(err) => tool_error(err),
				})
			}
			"pointer_drag" => {
				let parsed: PointerDragArgs = serde_json::from_value(args).map_err(|e| (-32602, format!("Invalid arguments for pointer_drag: {e}")))?;
				Ok(match self.engine.pointer_drag(parsed.tool, parsed.from, parsed.to).await {
					Ok(snapshot) => tool_ok_json(&snapshot),
					Err(err) => tool_error(err),
				})
			}
			"export_png" => {
				let parsed: ExportPngArgs = serde_json::from_value(args).map_err(|e| (-32602, format!("Invalid arguments for export_png: {e}")))?;
				let include_image = parsed.include_image.unwrap_or(parsed.path.is_none());
				Ok(match self.engine.export_png(parsed.path, parsed.options).await {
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
						let mut content = vec![json!({
							"type": "text",
							"text": serde_json::to_string_pretty(&metadata).unwrap_or_else(|_| "{}".into())
						})];
						if include_image {
							content.push(json!({
								"type": "image",
								"data": BASE64_STANDARD.encode(&exported.bytes),
								"mimeType": "image/png"
							}));
						}
						json!({
							"content": content,
							"isError": false
						})
					}
					Err(err) => tool_error(err),
				})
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
