//! MCP tool definitions and JSON Schemas for Graphite document operations.

use serde::Serialize;
use serde_json::{Value, json};

mod animation;
pub use animation::animation_tools;
pub use graphite_editor::messages::animation::request::AnimationRequest;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolDefinition {
	pub name: &'static str,
	pub description: &'static str,
	pub input_schema: Value,
}

fn vec2_schema() -> Value {
	json!({
		"type": "array",
		"items": { "type": "number" },
		"minItems": 2,
		"maxItems": 2
	})
}

fn fill_spec_schema() -> Value {
	json!({
		"description": "CSS sRGB hex color (#rrggbb or #rrggbbaa) or a structured linear/radial gradient",
		"oneOf": [
			{ "type": "string", "description": "Solid CSS sRGB hex color (#rrggbb or #rrggbbaa)" },
			{
				"type": "object",
				"additionalProperties": false,
				"required": ["stops"],
				"properties": {
					"gradientType": { "type": "string", "enum": ["linear", "radial"], "default": "linear" },
					"start": vec2_schema(),
					"end": vec2_schema(),
					"stops": {
						"type": "array",
						"minItems": 2,
						"items": {
							"type": "object",
							"additionalProperties": false,
							"required": ["position", "color"],
							"properties": {
								"position": { "type": "number", "minimum": 0, "maximum": 1 },
								"color": { "type": "string", "description": "CSS sRGB hex color (#rrggbb or #rrggbbaa)" }
							}
						}
					}
				}
			}
		]
	})
}

fn stroke_edit_schema() -> Value {
	json!({
		"type": "object",
		"additionalProperties": false,
		"properties": {
			"color": { "type": "string", "description": "CSS sRGB hex color (#rrggbb or #rrggbbaa)" },
			"width": { "type": "number", "minimum": 0, "description": "Stroke width in document units (0 hides stroke)" }
		}
	})
}

fn transform_schema() -> Value {
	json!({
		"type": "object",
		"additionalProperties": false,
		"properties": {
			"translate": vec2_schema(),
			"position": vec2_schema(),
			"scale": vec2_schema(),
			"rotationDegrees": { "type": "number" },
			"pivot": vec2_schema()
		}
	})
}

fn shape_schema() -> Value {
	json!({
		"type": "object",
		"additionalProperties": false,
		"required": ["name", "geometry"],
		"properties": {
			"clientId": { "type": "string", "description": "Optional temporary reference ID for $ref in apply_document_batch" },
			"name": { "type": "string", "description": "Nonempty display name for the new layer" },
			"fill": fill_spec_schema(),
			"stroke": stroke_edit_schema(),
			"opacity": { "type": "number", "minimum": 0, "maximum": 1, "description": "Optional layer opacity in 0.0..=1.0" },
			"blendMode": { "type": "string", "description": "Optional blend mode (e.g. Normal, Multiply, Screen, Overlay, Add, Darken, Lighten, Difference, etc.)" },
			"geometry": {
				"type": "object",
				"required": ["type"],
				"properties": {
					"type": { "type": "string", "enum": ["rectangle", "circle", "ellipse", "path"] },
					"center": vec2_schema(),
					"size": vec2_schema(),
					"radius": { "type": "number", "exclusiveMinimum": 0 },
					"radii": vec2_schema(),
					"start": vec2_schema(),
					"closed": { "type": "boolean" },
					"segments": {
						"type": "array",
						"items": {
							"type": "object",
							"required": ["type", "to"],
							"properties": {
								"type": { "type": "string", "enum": ["line", "quadratic", "cubic"] },
								"to": vec2_schema(),
								"control": vec2_schema(),
								"control1": vec2_schema(),
								"control2": vec2_schema()
							}
						}
					}
				}
			}
		}
	})
}

fn layer_edit_schema() -> Value {
	json!({
		"type": "object",
		"additionalProperties": false,
		"required": ["layerId"],
		"properties": {
			"layerId": { "type": "string", "description": "Layer ID (or $clientId inside apply_document_batch)" },
			"fill": fill_spec_schema(),
			"stroke": stroke_edit_schema(),
			"opacity": { "type": "number", "minimum": 0, "maximum": 1, "description": "Layer opacity in 0.0..=1.0" },
			"blendMode": { "type": "string", "description": "Blend mode (e.g. Normal, Multiply, Screen, Overlay, Add, Darken, Lighten, Difference, etc.)" },
			"transform": transform_schema(),
			"anchors": {
				"type": "array",
				"items": {
					"type": "object",
					"additionalProperties": false,
					"required": ["id", "position"],
					"properties": {
						"id": { "type": "string" },
						"position": vec2_schema()
					}
				}
			},
			"segments": {
				"type": "array",
				"items": {
					"type": "object",
					"additionalProperties": false,
					"required": ["id", "controls"],
					"properties": {
						"id": { "type": "string" },
						"controls": {
							"type": "array",
							"maxItems": 2,
							"items": vec2_schema()
						}
					}
				}
			},
			"insertAnchors": {
				"type": "array",
				"items": {
					"type": "object",
					"required": ["mode"],
					"properties": {
						"mode": { "type": "string", "enum": ["splitSegment", "appendAnchor"] },
						"segmentId": { "type": "string" },
						"t": { "type": "number", "exclusiveMinimum": 0, "exclusiveMaximum": 1 },
						"fromAnchorId": { "type": "string" },
						"position": vec2_schema(),
						"controls": { "type": "array", "maxItems": 2, "items": vec2_schema() }
					}
				}
			},
			"removeAnchors": {
				"type": "array",
				"items": {
					"type": "object",
					"additionalProperties": false,
					"required": ["id"],
					"properties": {
						"id": { "type": "string" },
						"bridge": { "type": "boolean", "default": true }
					}
				}
			}
		}
	})
}

pub fn all_tools() -> Vec<ToolDefinition> {
	let mut tools = vec![
		ToolDefinition {
			name: "new_document",
			description: "Create a new blank Graphite document in the active session and return its DocumentSnapshot.",
			input_schema: json!({
				"type": "object",
				"additionalProperties": false,
				"properties": {
					"name": { "type": "string", "description": "Document display name (defaults to 'Untitled Document')" }
				}
			}),
		},
		ToolDefinition {
			name: "open_document",
			description: "Open a local .graphite project (GDD archive or legacy JSON) and return its DocumentSnapshot.",
			input_schema: json!({
				"type": "object",
				"additionalProperties": false,
				"required": ["path"],
				"properties": {
					"path": { "type": "string", "description": "Local path to a .graphite document file" }
				}
			}),
		},
		ToolDefinition {
			name: "save_document",
			description: "Save the active Graphite document to a local .graphite file path atomically.",
			input_schema: json!({
				"type": "object",
				"additionalProperties": false,
				"required": ["path"],
				"properties": {
					"path": { "type": "string", "description": "Destination .graphite file path" }
				}
			}),
		},
		ToolDefinition {
			name: "read_document",
			description: "Read the full document layer tree (IDs, hierarchy, bounds, styles, editability flags, selectedLayerIds, documentId, revision) without altering the artist's selection.",
			input_schema: json!({
				"type": "object",
				"additionalProperties": false,
				"properties": {}
			}),
		},
		ToolDefinition {
			name: "read_layers",
			description: "Read all layers or a specific subset of layers by ID without altering the artist's selection. Optionally validates documentId and revision.",
			input_schema: json!({
				"type": "object",
				"additionalProperties": false,
				"properties": {
					"documentId": { "type": "string" },
					"revision": { "type": "string" },
					"layerIds": { "type": "array", "items": { "type": "string" } }
				}
			}),
		},
		ToolDefinition {
			name: "read_paths",
			description: "Read native vector path anchors and cubic/quadratic/line segment controls in document coordinates for arbitrary layers by ID without altering selection.",
			input_schema: json!({
				"type": "object",
				"additionalProperties": false,
				"required": ["documentId", "revision", "layerIds"],
				"properties": {
					"documentId": { "type": "string" },
					"revision": { "type": "string" },
					"layerIds": { "type": "array", "items": { "type": "string" }, "minItems": 1 }
				}
			}),
		},
		ToolDefinition {
			name: "read_layer_parameters",
			description: "Read structured procedural and parametric node parameters (name, type, current value, nodeId, editability) along each target layer's horizontal chain without altering selection.",
			input_schema: json!({
				"type": "object",
				"additionalProperties": false,
				"required": ["documentId", "revision", "layerIds"],
				"properties": {
					"documentId": { "type": "string" },
					"revision": { "type": "string" },
					"layerIds": { "type": "array", "items": { "type": "string" }, "minItems": 1 }
				}
			}),
		},
		ToolDefinition {
			name: "create_shapes",
			description: "Create a batch of named vector shapes (rectangle, circle, ellipse, bezier path) in one undo step. Supports requestId idempotency and optional parentId/artboardId.",
			input_schema: json!({
				"type": "object",
				"additionalProperties": false,
				"required": ["documentId", "revision", "shapes"],
				"properties": {
					"documentId": { "type": "string" },
					"revision": { "type": "string" },
					"requestId": { "type": "string" },
					"artboardId": { "type": "string" },
					"parentId": { "type": "string" },
					"selectCreated": { "type": "boolean", "default": true },
					"shapes": { "type": "array", "minItems": 1, "items": shape_schema() }
				}
			}),
		},
		ToolDefinition {
			name: "import_svg",
			description: "Import clean, semantically layered SVG artwork into editable native Graphite vector layers in a single undo step without altering selection. Author SVG with meaningful `<g id=\"部件名\">` / `<path id=\"部件名\">` (or `data-name`) groups and closed paths (`Z`) for animation and automatic skinning; avoid `<filter>`, `<mask>`, `<script>`, `<foreignObject>`, and external `<image>` hrefs. Returns the new rootLayerId, recursive layerTree (`id`, `name`, `parentId`, `kind`, `closed`), and structured animation/skinning `diagnostics` so follow-up `read_paths` / `edit_layers` refinements can target exact layer IDs.",
			input_schema: json!({
				"type": "object",
				"additionalProperties": false,
				"required": ["documentId", "revision", "svg"],
				"properties": {
					"documentId": { "type": "string" },
					"revision": { "type": "string" },
					"requestId": { "type": "string", "description": "Optional idempotency key for safe retries" },
					"clientId": { "type": "string", "description": "Optional reference key returned in refs" },
					"svg": { "type": "string", "description": "Clean SVG XML string using semantic `<g id=\"部件名\">` / `<path id=\"部件名\">` names and closed contours for skinning" },
					"name": { "type": "string", "description": "Optional display name override for the imported root group" },
					"artboardId": { "type": "string", "description": "Optional target artboard ID (mutually exclusive with parentLayerId)" },
					"parentLayerId": { "type": "string", "description": "Optional target container group/artboard ID (mutually exclusive with artboardId)" },
					"targetBounds": {
						"type": "array",
						"minItems": 2,
						"maxItems": 2,
						"items": vec2_schema(),
						"description": "Optional document-space [[minX, minY], [maxX, maxY]] box to aspect-fit and align the imported artwork's visual bounds"
					}
				}
			}),
		},
		ToolDefinition {
			name: "edit_layers",
			description: "Edit fill (solid hex or linear/radial gradient), stroke, opacity, blendMode, document-space transform, and path anchors/segments/insertAnchors/removeAnchors across arbitrary layers by ID in one undo step without altering selection. Supports optimistic locking (documentId+revision) and requestId idempotency.",
			input_schema: json!({
				"type": "object",
				"additionalProperties": false,
				"required": ["documentId", "revision", "edits"],
				"properties": {
					"documentId": { "type": "string" },
					"revision": { "type": "string" },
					"requestId": { "type": "string" },
					"edits": { "type": "array", "minItems": 1, "items": layer_edit_schema() }
				}
			}),
		},
		ToolDefinition {
			name: "edit_layer_parameters",
			description: "Modify exposed parameters on parametric shape nodes (Rectangle/Circle/Ellipse) or procedural modifier nodes (e.g. Repeat Array Count/Direction/Angle) in one undo step with optimistic locking and requestId idempotency.",
			input_schema: json!({
				"type": "object",
				"additionalProperties": false,
				"required": ["documentId", "revision", "edits"],
				"properties": {
					"documentId": { "type": "string" },
					"revision": { "type": "string" },
					"requestId": { "type": "string" },
					"edits": {
						"type": "array",
						"minItems": 1,
						"items": {
							"type": "object",
							"additionalProperties": false,
							"required": ["layerId", "parameters"],
							"properties": {
								"layerId": { "type": "string" },
								"nodeId": { "type": "string", "description": "Optional target node ID from read_layer_parameters" },
								"node": { "type": "string", "description": "Optional target node display name or reference (e.g. 'Repeat Array', 'Rectangle')" },
								"parameters": {
									"type": "array",
									"minItems": 1,
									"items": {
										"type": "object",
										"additionalProperties": false,
										"required": ["name", "value"],
										"properties": {
											"name": { "type": "string" },
											"value": {}
										}
									}
								}
							}
						}
					}
				}
			}),
		},
		ToolDefinition {
			name: "add_procedural_modifier",
			description: "Attach a native procedural repeat modifier (repeatArray or repeatRadial) onto a layer's node chain in one undo step. The generated node persists in .graphite and its parameters can be adjusted later via edit_layer_parameters.",
			input_schema: json!({
				"type": "object",
				"additionalProperties": false,
				"required": ["documentId", "revision", "layerId", "modifier"],
				"properties": {
					"documentId": { "type": "string" },
					"revision": { "type": "string" },
					"requestId": { "type": "string" },
					"layerId": { "type": "string" },
					"modifier": {
						"type": "object",
						"required": ["type"],
						"properties": {
							"type": { "type": "string", "enum": ["repeatArray", "repeatRadial"] },
							"direction": vec2_schema(),
							"spacing": vec2_schema(),
							"angle": { "type": "number" },
							"startAngle": { "type": "number" },
							"radius": { "type": "number" },
							"count": { "type": "integer", "minimum": 1, "default": 5 }
						}
					}
				}
			}),
		},
		ToolDefinition {
			name: "group_layers",
			description: "Group sibling layers by ID into a named group in one undo step without altering selection. Supports requestId idempotency.",
			input_schema: json!({
				"type": "object",
				"additionalProperties": false,
				"required": ["documentId", "revision", "layerIds", "name"],
				"properties": {
					"documentId": { "type": "string" },
					"revision": { "type": "string" },
					"requestId": { "type": "string" },
					"clientId": { "type": "string" },
					"layerIds": { "type": "array", "minItems": 1, "items": { "type": "string" } },
					"name": { "type": "string" }
				}
			}),
		},
		ToolDefinition {
			name: "boolean_layers",
			description: "Combine two or more sibling vector layers using a native Boolean Operation (union, subtract, subtractBack, intersect, difference) and name the resulting layer in one undo step.",
			input_schema: json!({
				"type": "object",
				"additionalProperties": false,
				"required": ["documentId", "revision", "layerIds", "operation", "name"],
				"properties": {
					"documentId": { "type": "string" },
					"revision": { "type": "string" },
					"requestId": { "type": "string" },
					"clientId": { "type": "string" },
					"layerIds": { "type": "array", "minItems": 2, "items": { "type": "string" } },
					"operation": { "type": "string", "enum": ["union", "subtract", "subtractFront", "subtractBack", "intersect", "difference"] },
					"name": { "type": "string" }
				}
			}),
		},
		ToolDefinition {
			name: "delete_layers",
			description: "Delete one or more layers or groups by ID in one undo step without altering selection. Supports requestId idempotency.",
			input_schema: json!({
				"type": "object",
				"additionalProperties": false,
				"required": ["documentId", "revision", "layerIds"],
				"properties": {
					"documentId": { "type": "string" },
					"revision": { "type": "string" },
					"requestId": { "type": "string" },
					"layerIds": { "type": "array", "minItems": 1, "items": { "type": "string" } }
				}
			}),
		},
		ToolDefinition {
			name: "duplicate_layers",
			description: "Duplicate layers or groups by ID with optional new names and document-space offsets in one undo step without altering selection. Supports requestId idempotency.",
			input_schema: json!({
				"type": "object",
				"additionalProperties": false,
				"required": ["documentId", "revision", "items"],
				"properties": {
					"documentId": { "type": "string" },
					"revision": { "type": "string" },
					"requestId": { "type": "string" },
					"items": {
						"type": "array",
						"minItems": 1,
						"items": {
							"type": "object",
							"additionalProperties": false,
							"required": ["layerId"],
							"properties": {
								"layerId": { "type": "string" },
								"clientId": { "type": "string" },
								"name": { "type": "string" },
								"offset": vec2_schema()
							}
						}
					}
				}
			}),
		},
		ToolDefinition {
			name: "move_layers",
			description: "Reorder layers within the same parent or reparent layers across containers (groups/artboards/root) with optional visual transform preservation in one undo step. Supports requestId idempotency.",
			input_schema: json!({
				"type": "object",
				"additionalProperties": false,
				"required": ["documentId", "revision", "layerIds"],
				"properties": {
					"documentId": { "type": "string" },
					"revision": { "type": "string" },
					"requestId": { "type": "string" },
					"layerIds": { "type": "array", "minItems": 1, "items": { "type": "string" } },
					"parentId": { "type": ["string", "null"], "description": "Target container ID or null for document root" },
					"insertIndex": { "type": "integer", "minimum": 0 },
					"preserveVisualTransform": { "type": "boolean", "default": true }
				}
			}),
		},
		ToolDefinition {
			name: "apply_document_batch",
			description: "Execute multiple document operations (createShapes, importSvg, editLayers, groupLayers, booleanLayers, editLayerParameters, addProceduralModifier, deleteLayers, duplicateLayers, moveLayers) atomically in a single transaction and single undo step. Supports clientId / $ref in-batch references and requestId idempotency.",
			input_schema: json!({
				"type": "object",
				"additionalProperties": false,
				"required": ["documentId", "revision", "operations"],
				"properties": {
					"documentId": { "type": "string" },
					"revision": { "type": "string" },
					"requestId": { "type": "string" },
					"operations": {
						"type": "array",
						"minItems": 1,
						"items": {
							"type": "object",
							"required": ["op"],
							"properties": {
								"op": {
									"type": "string",
									"enum": ["createShapes", "importSvg", "editLayers", "groupLayers", "booleanLayers", "editLayerParameters", "addProceduralModifier", "deleteLayers", "duplicateLayers", "moveLayers"]
								}
							}
						}
					}
				}
			}),
		},
		ToolDefinition {
			name: "undo",
			description: "Undo the last document transaction and return the updated DocumentSnapshot.",
			input_schema: json!({
				"type": "object",
				"additionalProperties": false,
				"properties": {}
			}),
		},
		ToolDefinition {
			name: "redo",
			description: "Redo the last undone document transaction and return the updated DocumentSnapshot.",
			input_schema: json!({
				"type": "object",
				"additionalProperties": false,
				"properties": {}
			}),
		},
		ToolDefinition {
			name: "export_png",
			description: "Render and export the active artwork (full document, artboardId, cropped layerIds with padding, or explicit bounds with scaleFactor) to PNG. Can save to a local path and/or return inline MCP image content for multimodal inspection.",
			input_schema: json!({
				"type": "object",
				"additionalProperties": false,
				"properties": {
					"path": { "type": "string", "description": "Optional local file path to save the rendered PNG" },
					"includeImage": { "type": "boolean", "description": "When true, return base64 PNG as an MCP image content block (defaults to true when path is omitted, false otherwise)" },
					"artboardId": { "type": "string" },
					"layerIds": { "type": "array", "items": { "type": "string" } },
					"bounds": {
						"type": "array",
						"minItems": 2,
						"maxItems": 2,
						"items": vec2_schema(),
						"description": "Explicit document-space [[minX, minY], [maxX, maxY]] export bounds"
					},
					"padding": { "type": "number", "minimum": 0 },
					"scaleFactor": { "type": "number", "exclusiveMinimum": 0 }
				}
			}),
		},
		ToolDefinition {
			name: "select_layers",
			description: "Set the current editor layer selection to the specified layer IDs (empty array clears selection) and return DocumentSnapshot.",
			input_schema: json!({
				"type": "object",
				"additionalProperties": false,
				"required": ["layerIds"],
				"properties": {
					"layerIds": { "type": "array", "items": { "type": "string" } }
				}
			}),
		},
		ToolDefinition {
			name: "pointer_drag",
			description: "Simulate an interactive pointer drag gesture in document coordinates using a Graphite tool (select, path, rectangle, ellipse, freehand). Useful for artist-interaction testing.",
			input_schema: json!({
				"type": "object",
				"additionalProperties": false,
				"required": ["tool", "from", "to"],
				"properties": {
					"tool": { "type": "string", "enum": ["select", "path", "rectangle", "ellipse", "freehand"] },
					"from": vec2_schema(),
					"to": vec2_schema()
				}
			}),
		},
	];
	tools.extend(animation_tools());
	tools.extend(animation::sequence_tools());
	tools
}

#[cfg(test)]
mod tests {
	use super::all_tools;
	use std::collections::HashSet;

	#[test]
	fn tool_names_are_unique_and_valid_schemas() {
		let tools = all_tools();
		assert!(tools.len() >= 16);
		let mut seen = HashSet::new();
		for tool in tools {
			assert!(seen.insert(tool.name), "Duplicate tool name {}", tool.name);
			assert!(!tool.description.is_empty());
			assert_eq!(tool.input_schema.get("type").and_then(|v| v.as_str()), Some("object"));
		}
	}
}
