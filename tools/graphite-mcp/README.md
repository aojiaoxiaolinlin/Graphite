# `graphite-mcp` — Graphite Standard MCP Server

`graphite-mcp` is a standalone stdio [Model Context Protocol (MCP)](https://modelcontextprotocol.io/) server that exposes Graphite's headless native vector engine over JSON-RPC 2.0. It enables multimodal AI models and coding agents to create, inspect, refine, preview, undo/redo, and save native `.graphite` vector projects without altering the artist's selection or modifying `editor/` core internals.

## Building

From the repository root (using the recommended WSL2 build cache settings):

```sh
CARGO_TARGET_DIR=/home/linlin/.cache/graphite-target \
CARGO_PROFILE_DEV_DEBUG=0 \
CARGO_PROFILE_DEV_OPT_LEVEL=0 \
cargo build --locked -j 4 -p graphite-mcp
```

The compiled binary is at:

```text
/home/linlin/.cache/graphite-target/debug/graphite-mcp
```

> **Runtime requirement**: `graphite-mcp` uses Graphite's native `wgpu` renderer (works with hardware GPUs or Mesa `lavapipe` software Vulkan on headless Linux/WSL2). All logs/errors go to `stderr`; `stdout` is strictly reserved for JSON-RPC 2.0 MCP frames.

## MCP Client Configuration

### Codex (`~/.codex/config.toml`)

```toml
[mcp_servers.graphite]
command = "/home/linlin/.cache/graphite-target/debug/graphite-mcp"
args = ["--timeout-secs", "30"]
```

### Claude Code (CLI or `.mcp.json`)

```sh
claude mcp add graphite -- /home/linlin/.cache/graphite-target/debug/graphite-mcp --timeout-secs 30
```

Or in project-level `.mcp.json`:

```json
{
  "mcpServers": {
    "graphite": {
      "command": "/home/linlin/.cache/graphite-target/debug/graphite-mcp",
      "args": ["--timeout-secs", "30"]
    }
  }
}
```

### Antigravity (`mcp_config.json`)

```json
{
  "mcpServers": {
    "graphite": {
      "command": "/home/linlin/.cache/graphite-target/debug/graphite-mcp",
      "args": ["--timeout-secs", "30"]
    }
  }
}
```

## Available MCP Tools

### Session Lifecycle
| Tool | Key Arguments | Description |
| --- | --- | --- |
| `new_document` | `name?` | Create a new blank `.graphite` document in the active session and return `DocumentSnapshot`. |
| `open_document` | `path` | Open an existing local `.graphite` file into the active session. |
| `save_document` | `path` | Save the active document atomically to a local `.graphite` file. |

### Non-Intrusive Inspection (Zero Selection Mutation)
| Tool | Key Arguments | Description |
| --- | --- | --- |
| `read_document` | _(none)_ | Return `documentId`, `revision`, `geometryPending`, `selectedLayerIds`, and full layer tree (`kind`, `depth`, `panelIndex`, `parentId`, `childIds`, `documentBounds`, `viewportBounds`, `fill`, `stroke`, `canSetFill`/`canSetStroke`/`canTransform`/`canEditPath`). |
| `read_layers` | `documentId?`, `revision?`, `layerIds?` | Read all layers or a subset by ID with optional version assertion. |
| `read_paths` | `documentId`, `revision`, `layerIds` | Read native path anchors (`id`, `position`) and segments (`id`, `startId`, `endId`, `beginsPath`, `controls`) in document coordinates. |
| `read_layer_parameters` | `documentId`, `revision`, `layerIds` | Read structured procedural and parametric node parameters (`index`, `name`, `valueType`, `value`, `editable`, `reason`) along each target layer's horizontal chain. |

### Document Mutations, Batching & Idempotency
All write tools enforce optimistic concurrency via `documentId` + `revision` (rejecting stale revisions safely without modifying state) and support optional `requestId` for idempotent retries within the session.

| Tool | Key Arguments | Description |
| --- | --- | --- |
| `create_shapes` | `documentId`, `revision`, `shapes`, `parentId?`, `artboardId?`, `selectCreated?`, `requestId?` | Batch-create named rectangles, circles, ellipses, and cubic/quadratic/line paths in one undo step. |
| `edit_layers` | `documentId`, `revision`, `edits`, `requestId?` | Cross-selection per-layer fill (solid/linear/radial gradient), stroke, `opacity`, `blendMode`, document-space transform, path anchors/segments, `insertAnchors` (`splitSegment` / `appendAnchor`), and `removeAnchors` (`bridge`) in one undo step. |
| `edit_layer_parameters` | `documentId`, `revision`, `edits`, `requestId?` | Edit structured procedural or parametric node parameters (`layerId`, `node`, `parameters`) in one undo step. |
| `add_procedural_modifier` | `documentId`, `revision`, `layerId`, `modifier`, `requestId?` | Attach a native procedural modifier (`repeatArray` or `repeatRadial`) to a layer in one undo step. |
| `group_layers` | `documentId`, `revision`, `layerIds`, `name`, `clientId?`, `requestId?` | Group sibling layers into a named group in one undo step without changing selection. |
| `boolean_layers` | `documentId`, `revision`, `layerIds`, `operation`, `name`, `clientId?`, `requestId?` | Combine two or more sibling vector layers via a native `Boolean Operation` (`union`, `subtract`, `subtractFront`, `subtractBack`, `intersect`, `difference`) into a named layer. |
| `delete_layers` | `documentId`, `revision`, `layerIds`, `requestId?` | Delete layers or groups by ID in one undo step. |
| `duplicate_layers` | `documentId`, `revision`, `items` (`layerId`, `name?`, `offset?`, `clientId?`), `requestId?` | Duplicate layers with optional rename and document-space offset. |
| `move_layers` | `documentId`, `revision`, `layerIds`, `parentId`, `insertIndex?`, `preserveVisualTransform?`, `requestId?` | Reorder Z-order or reparent across groups/artboards/root with visual transform compensation. |
| `apply_document_batch` | `documentId`, `revision`, `operations`, `requestId?` | Execute multiple ops (`createShapes`, `editLayers`, `editLayerParameters`, `addProceduralModifier`, `groupLayers`, `booleanLayers`, `deleteLayers`, `duplicateLayers`, `moveLayers`) in a single atomic transaction & single undo step, with `clientId` / `$ref` in-batch references and automatic rollback on failure. |

### History, Visual Preview & Interaction Helpers
| Tool | Key Arguments | Description |
| --- | --- | --- |
| `undo` / `redo` | _(none)_ | Step backward/forward one document transaction and return `DocumentSnapshot`. |
| `export_png` | `path?`, `includeImage?`, `artboardId?`, `layerIds?`, `bounds?`, `padding?`, `scaleFactor?` | Export full document, artboard, cropped layer bounds, or explicit document rectangle to PNG. Returns JSON metadata (`width`, `height`, `byteLength`, `path`, `documentId`, `revision`) and optionally an inline MCP `image` (`image/png`, base64) content block for multimodal visual inspection. |
| `select_layers` | `layerIds` | Update editor layer selection (e.g., to test artist selection preservation). |
| `pointer_drag` | `tool`, `from`, `to` | Simulate an interactive pointer drag gesture (`select`, `path`, `rectangle`, `ellipse`, `freehand`) in document coordinates. |

## End-to-End Verification

Run Rust unit tests and the real stdio MCP end-to-end test:

```sh
CARGO_TARGET_DIR=/home/linlin/.cache/graphite-target \
CARGO_PROFILE_DEV_DEBUG=0 \
CARGO_PROFILE_DEV_OPT_LEVEL=0 \
cargo test --locked -j 4 -p graphite-mcp

CARGO_TARGET_DIR=/home/linlin/.cache/graphite-target \
python3 tools/graphite-mcp/tests/e2e_mcp.py --output /tmp/graphite-mcp-preview
```

### Animation-Friendly Layered Sample Generator (Track A4 / Track B4 Contract)

To generate and verify the standard layered character-arm + procedural-sword + glow `.graphite` sample (see [examples/ANIMATION_LAYER_CONVENTIONS.md](examples/ANIMATION_LAYER_CONVENTIONS.md)):

```sh
CARGO_TARGET_DIR=/home/linlin/.cache/graphite-target \
python3 tools/graphite-mcp/examples/generate_animation_sample.py \
  --output /tmp/graphite-animation-sample
```

## Next-Step Architecture Proposal: Live `desktop` (egui) Same-Canvas IPC

Currently `graphite-mcp` embeds `HeadlessEngine` in-process, which is ideal for automated AI pipelines, CI, and file-based handoff (`.graphite`). To enable real-time co-editing with a running `desktop` (`egui`) window on the same live canvas without coupling UI code into `editor/`, we recommend the following incremental design in a follow-up task:

1. **Backend Trait Abstraction in `graphite-mcp`**:
   - Extract an async `EngineBackend` trait mirroring `HeadlessEngine`'s methods (`read_document`, `edit_layers`, `apply_document_batch`, `export_png`, `undo`, `redo`, etc.).
   - Provide two implementations selectable via CLI flag (`--connect <socket-path>` vs default headless):
     - `HeadlessBackend` (current in-process `Editor` + `NodeRuntime`).
     - `DesktopIpcBackend` (client over local Unix Domain Socket on Linux/macOS, e.g. `$XDG_RUNTIME_DIR/graphite-desktop-<pid>.sock`, or Named Pipe on Windows).

2. **Thin IPC Listener in `desktop/` Host**:
   - When `desktop` starts with `--mcp-ipc` (or user-enabled in Settings), spawn a lightweight tokio listener on the local socket using newline-delimited JSON frames (reusing the exact same `serde` request/response types from `graphite_editor::selection`).
   - Incoming requests are pushed onto an `mpsc` channel and drained on the `desktop` main/event loop (waking the winit event loop via `EventLoopProxy::send_event`), so all `Editor` mutations execute strictly on the desktop's owning thread and immediately trigger normal `egui` / `wgpu` canvas redraws.
   - Because AOJIAO-1's document-level operations (`readDocument`, `editLayers`, `applyDocumentBatch`, etc.) never mutate the artist's selection and enforce `documentId` + `revision` optimistic locking, an artist dragging a handle in `desktop` automatically invalidates stale AI writes cleanly (`SelectionError::Busy` during active pointer drag, `SelectionError::StaleDocument` after commit).

3. **Security & Discovery**:
   - Bind socket with `0600` permissions (current user only) and optionally require a per-session bearer token written to `$XDG_RUNTIME_DIR/graphite-desktop.json` alongside `{ pid, socketPath, token }`.
   - Zero changes required to `editor/` core graph/UI logic or upstream rebase surface.
