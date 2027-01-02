# `graphite-mcp` — Graphite Standard MCP Server

`graphite-mcp` is a standalone stdio [Model Context Protocol (MCP)](https://modelcontextprotocol.io/) server that exposes Graphite's headless native vector engine over JSON-RPC 2.0. AI models and coding agents can create, inspect, refine, preview and save native `.graphite` projects, undo or redo edits, and target layers by ID while preserving the artist's selection.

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

The server advertises 30 tools and their input schemas through `tools/list`. Each row lists the top-level arguments for one tool. A trailing `?` marks an optional argument. [Tool definitions](src/schema.rs) · [Discovery and editing tests](tests/e2e_mcp.py)

### Session Lifecycle

| Tool | Key Arguments | Description |
| --- | --- | --- |
| `new_document` | `name?` | Create a new blank `.graphite` document in the active session and return `DocumentSnapshot`. |
| `open_document` | `path` | Open an existing local `.graphite` file into the active session. |
| `save_document` | `path` | Save the active document atomically to a local `.graphite` file. |

### Non-Intrusive Inspection (Zero Selection Mutation)

| Tool | Key Arguments | Description |
| --- | --- | --- |
| `read_document` | _(none)_ | Return `documentId`, `revision`, `geometryPending`, `selectedLayerIds` and the full `layers` array in layer-panel order. |
| `read_layers` | `documentId?`, `revision?`, `layerIds?` | Read all layers or a subset by ID with optional version assertion. |
| `read_paths` | `documentId`, `revision`, `layerIds` | Read native path anchors (`id`, `position`) and segments (`id`, `startId`, `endId`, `beginsPath`, `controls`) in document coordinates. |
| `read_layer_parameters` | `documentId`, `revision`, `layerIds` | Return each layer's nodes with `nodeId`, `name`, `reference`, `editable` and parameters. Each parameter includes `index`, `name`, `valueType`, `value`, `editable` and an optional `reason`. |

Each layer includes hierarchy fields (`kind`, `depth`, `panelIndex`, `parentId`, `childIds`), bounds (`documentBounds`, `viewportBounds`), styles (`fill`, `stroke`, `opacity`, `blendMode`) and `proceduralNodes`. Check `canSetFill`, `canSetStroke`, `canSetOpacity`, `canSetBlendMode`, `canTransform`, `canEditPath`, `canEditParameters` and `canAddModifier` before editing. Wait for `geometryPending` to clear before using bounds to position artwork. [Document snapshots](../../editor/src/selection/document.rs)

### Document Mutations, Batching & Idempotency

The following tools check `documentId` and `revision` before editing. Supply a `requestId` to retry the same operation idempotently within the session.

| Tool | Key Arguments | Description |
| --- | --- | --- |
| `create_shapes` | `documentId`, `revision`, `shapes`, `parentId?`, `artboardId?`, `selectCreated?`, `requestId?` | Batch-create named rectangles, circles, ellipses and cubic/quadratic/line paths in one undo step. Choose at most one of `parentId` and `artboardId`. Set `selectCreated` to `false` to preserve selection (default `true`). |
| `import_svg` | `documentId`, `revision`, `svg`, `name?`, `artboardId?`, `parentLayerId?`, `targetBounds?`, `clientId?`, `requestId?` | Import semantically layered SVG (`<g id>` / `<path id>` / `data-name`) into editable native vector layers in one undo step without altering selection; returns `rootLayerId`, recursive `layerTree`, and animation/skinning `diagnostics`. |
| `edit_layers` | `documentId`, `revision`, `edits`, `requestId?` | Cross-selection per-layer fill (solid/linear/radial gradient), stroke, `opacity`, `blendMode`, document-space transform, path anchors/segments, `insertAnchors` (`splitSegment` / `appendAnchor`), and `removeAnchors` (`bridge`) in one undo step. |
| `edit_layer_parameters` | `documentId`, `revision`, `edits`, `requestId?` | Each edit takes `layerId` and a `parameters` array of `{name, value}` pairs. Use `nodeId` or `node` to disambiguate parameters with the same name. |
| `add_procedural_modifier` | `documentId`, `revision`, `layerId`, `modifier`, `requestId?` | Set `modifier.type` to `repeatArray` or `repeatRadial`. Arrays accept an optional total `direction` or per-step `spacing` and an optional `angle`. Radial repeats accept optional `startAngle` and `radius`. Both default to `count = 5`. |
| `group_layers` | `documentId`, `revision`, `layerIds`, `name`, `clientId?`, `requestId?` | Group sibling layers into a named group in one undo step without changing selection. |
| `boolean_layers` | `documentId`, `revision`, `layerIds`, `operation`, `name`, `clientId?`, `requestId?` | Combine two or more sibling vector layers via a native `Boolean Operation` (`union`, `subtract`, `subtractFront`, `subtractBack`, `intersect`, `difference`) into a named layer. |
| `delete_layers` | `documentId`, `revision`, `layerIds`, `requestId?` | Delete layers or groups by ID in one undo step. |
| `duplicate_layers` | `documentId`, `revision`, `items`, `requestId?` | Each item takes `layerId` and optional `name`, document-space `offset` and `clientId`. |
| `move_layers` | `documentId`, `revision`, `layerIds`, `parentId?`, `insertIndex?`, `preserveVisualTransform?`, `requestId?` | Reorder or reparent layers. Use `null` for the document root. Visual transform compensation defaults to `true`. |
| `apply_document_batch` | `documentId`, `revision`, `operations`, `requestId?` | Execute multiple ops (`createShapes`, `editLayers`, `editLayerParameters`, `addProceduralModifier`, `groupLayers`, `booleanLayers`, `deleteLayers`, `duplicateLayers`, `moveLayers`) in a single atomic transaction & single undo step, with `clientId` / `$ref` in-batch references and automatic rollback on failure. |

### Animation and single-frame editing

Both backends use the active project. Symbol operations use decimal string IDs. Timeline operations use native unsigned integer IDs, so preserve all 64 bits when forwarding an edit. The last three tools require `documentId` and `revision` and accept a per-operation `requestId`.

| Tool | Additional arguments | Result |
| --- | --- | --- |
| `read_symbols` | None | Versioned definitions and placements |
| `read_timeline` | None | Versioned animation including rigs, key samplers, exposures and nested clips |
| `sample_timeline` | `instanceId`, `tick?`, `looping?`, `parameters?`, `clocks?`, `rigs?` | Visible poses in breadth-first order. Omit the tick to sample the live playhead. Set skin, IK weights and motion layers in `rigs` by placement ID. |
| `export_g2da` | `path` | Validated G2DA v1 file from the live snapshot, byte length and source revision |
| `export_sequence` | `outputDir`, `format`, `clip` or `clips`, frame ranges | PNG/SVG sequence, batch manifest or background ticket |
| `sequence_status` | `jobId` | Latest frame, elapsed milliseconds, state and completed report |
| `cancel_sequence` | `jobId` | Request cancellation and return the current state |
| `edit_symbols` | `operation` | Create or edit a definition, place or edit an instance |
| `edit_timeline` | `operations` | Commit a batch of `setRig`, `putClip`, `bindInstance`, `setOverrides` and `redrawFrame` operations in one undo step |
| `propose_inbetween` | `clipId`, `slot`, `startTick`, `tick`, `endTick` | Comparison PNG, sampled slot poses and an `accept` object ready for `edit_timeline` |

For [swing.graphite](../../editor/src/messages/portfolio/document/storage_tests/fixtures/swing.graphite), read the timeline and pass its version with `{"clipId":101,"slot":"armArt","startTick":11000,"tick":12000,"endTick":13000}` to `propose_inbetween`. Save the second content block's base64 `data` as PNG (direct IPC returns `pngBase64`). The four panels show the start, original frame, candidate and end. Preview leaves history and the playhead untouched.

The proposal samples clip-local ticks with definition defaults. Matching vector contours interpolate evaluated points and Bézier handles, binding the result to a new attachment with a morph. Incompatible topology returns `InvalidReference`. Logical drawings such as the swing fixture show the joint axis and use the nearer endpoint's attachment, choosing the earlier key on a tie.

To accept, send the returned `accept` object to `edit_timeline` with a fresh `requestId`. Keep the returned revision. A concurrent commit yields `StaleDocument` and calls for a fresh proposal. To redraw manually, send `{"op":"redrawFrame","clipId":101,"slot":"armArt","tick":12000,"attachment":"redrawn"}` in the operations array with the latest document version. Both edits replace only the selected exposure's intersection with the target frame.

### History, Visual Preview & Interaction Helpers

| Tool | Key Arguments | Description |
| --- | --- | --- |
| `undo` | _(none)_ | Undo one document transaction and return `DocumentSnapshot`. |
| `redo` | _(none)_ | Reapply one undone transaction and return `DocumentSnapshot`. |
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

## Live `desktop` (egui) Same-Canvas IPC

In addition to the default in-process `HeadlessBackend`, `graphite-mcp` supports connecting to a running `desktop` (`egui`) window over a Unix domain socket or IPv4 loopback TCP (`DesktopIpcBackend`), so the artist and AI share the exact same live canvas, selection, and undo/redo history.

### 1. Build the desktop and MCP binaries

Follow the [desktop setup](../../desktop/README.md#first-build) once per checkout. The default desktop build uses egui. Keep the same `CARGO_TARGET_DIR` for the build and the test scripts.

```sh
cargo build --locked -p graphite-desktop -p graphite-mcp
```

### 2. Start `desktop` with `--mcp-ipc`

```sh
"${CARGO_TARGET_DIR:-target}/debug/graphite" \
  tools/graphite-mcp/examples/animation_sword_sample.graphite --mcp-ipc
```

On Windows, run these commands in separate PowerShell terminals with the same build and temporary directories.

```powershell
& "$env:CARGO_TARGET_DIR/debug/graphite.exe" --mcp-socket tcp://127.0.0.1:0 --mcp-ipc-discovery "$env:TEMP/graphite-desktop.json"
& "$env:CARGO_TARGET_DIR/debug/graphite-mcp.exe" --connect "$env:TEMP/graphite-desktop.json"
```

- `--mcp-ipc` and `--mcp-socket` accept the same optional endpoint. On Unix the default is `$XDG_RUNTIME_DIR/graphite-desktop-<pid>.sock` (falling back to the temporary directory). A path selects a Unix socket. On Windows the default is `tcp://127.0.0.1:0` and a path selects the discovery file, regardless of extension.
- On either platform, `tcp://127.0.0.1:PORT` selects TCP. Only the literal address `127.0.0.1` is accepted. Port `0` asks the OS for an available port. The desktop publishes the actual URI as `socketPath`.
- `--mcp-ipc-discovery <JSON_PATH>` writes a discovery file with `pid`, `socketPath` and the session `token`. The default is `graphite-desktop.json` in `XDG_RUNTIME_DIR` or the temporary directory. On Windows a path passed as the endpoint takes its place. Supplying both paths publishes both files. Unix socket and discovery file permissions are `0600`. Use a private directory on Windows.
- `--mcp-ipc-token <TOKEN>` sets an explicit bearer token. By default the desktop generates a random 128-bit token per session.
- `--no-single-instance` bypasses the desktop single-instance lock for isolated sessions.

### 3. Connect `graphite-mcp` to the running desktop

Pass a discovery file, socket path or published TCP URI to `--connect`. A direct URI uses the matching default discovery token when available. For a custom discovery path, use that file or supply `--token` explicitly.

```sh
"${CARGO_TARGET_DIR:-target}/debug/graphite-mcp" \
  --connect "${XDG_RUNTIME_DIR:-/tmp}/graphite-desktop.json"
```

Or in an MCP client config:

```json
{
  "mcpServers": {
    "graphite-live": {
      "command": "/home/linlin/.cache/graphite-target/debug/graphite-mcp",
      "args": ["--connect", "/run/user/1000/graphite-desktop.json"]
    }
  }
}
```

### IPC Wire Protocol & Concurrency Semantics

- **Transport** uses newline-delimited JSON frames on both socket types (`1` request line → `1` response line per call).
- After a timeout or transport failure the bridge opens a new connection to the same endpoint for the next call. The caller decides whether to retry a write. If the desktop restarts with a new port or token, restart the bridge with the discovery file.
- **Request frame**: `{"id": 1, "token": "<bearer>", "method": "<tool_name>", "params": { ... }}`.
- **Response frame**: `{"id": 1, "ok": true, "result": ...}` or `{"id": 1, "ok": false, "error": {"code": "<ErrorCode>", "message": "..."}}`.
- **Thread & render safety**: the desktop tokio listener pushes incoming requests onto an `mpsc` channel and wakes the `winit` event loop via `EventLoopProxy::send_event`. Every `Editor` mutation runs strictly on the desktop owning thread and triggers normal `egui` / `wgpu` canvas redraws with zero changes to `editor/`.
- **Error preservation**: `SelectionError::Busy` (returned with `code: "Busy"` while an interactive drag/transaction is active) and `SelectionError::StaleDocument` (returned with `code: "StaleDocument"` after a conflicting commit) are preserved end-to-end so MCP clients can wait for the artist's drag to finish, re-read the new revision, and retry cleanly.

### PNG and SVG frame sequences

The `export_sequence` tool works headlessly and with `--connect`. The existing direct IPC method `desktop_export_sequence` accepts the same requests. Each export takes one snapshot of the active revision, including unsaved edits. A single `clip` writes flat files such as `frame-000003.svg` and returns the original `files` list. It takes inclusive, zero-based source frame numbers. Set `fps` to the source rate numerator and `fpsDenominator` to its denominator. Both `fpsDenominator` and `step` default to 1. The output rate is `fps / (fpsDenominator × step)`. PNG and SVG files retain the source frame number.

```json
{"outputDir":"frames","clip":"scene","format":"svg","width":512,"height":512,"startFrame":3,"endFrame":22,"step":5,"fps":24000,"fpsDenominator":1001}
```

For a document with 24,000 ticks per second, this writes frames 3, 8, 13 and 18 at ticks 3003, 8008, 13013 and 18018. The next sample would exceed the requested end. The Rigging and Export inspectors use the compiled project at the current playhead. Temporary controls in the inspector affect only its preview. Exports use the project's saved and unsaved edits.

#### Batch export

Choose PNG or SVG in the Export workspace, enable **Batch export** and check the clips to include. Clips without a root placement, including nested and motion-layer clips, use the definition’s local coordinates. Use the numeric clip ID to select these directly in a batch. The numbers beside clip names distinguish instances of the same animation. The shared range is limited by the shortest selected clip. **Set ranges per clip** gives each selected entry its own start and end. A modeless window shows progress across all clips, the current source frame, elapsed time and a summary of the output.

For MCP, supply `clips` instead of `clip`. Each entry inherits the top-level `startFrame`, `endFrame` and `step` unless it overrides them. Both bounds must resolve for every clip. The defaults are 512×512, 24 fps, scale 1 and a transparent background. This example renders frames 3, 8, 13 and 18 of the scene and frames 11 and 13 of one placement in the swing fixture.

```json
{
  "outputDir": "frames",
  "format": "svg",
  "background": true,
  "fps": 24000, "fpsDenominator": 1001,
  "startFrame": 3, "endFrame": 22, "step": 5,
  "clips": [{"clip": "scene"}, {"clip": "11/101", "startFrame": 11, "endFrame": 14, "step": 2}]
}
```

A batch writes `manifest.json` and one child directory per requested clip. Simple names such as `swing` and `run` stay intact. Other UTF-8 bytes outside ASCII letters, digits, hyphens and underscores use percent encoding, so `11/101` becomes `11%2F101`. Device names are prefixed with an underscore. Case-insensitive collisions are rejected. Use explicit `instanceId/clipId` when a name matches several placements. The legacy fallback renders the scene and records a warning in the summary. The manifest lists requested and resolved clips, directories, source ranges, rates, sizes, counts, warnings, per-clip render times and project bake diagnostics. The total covers preparation and rendering through staging.

By default MCP returns the result directly. With `background: true`, it returns `jobId`, `documentId` and `revision`. Pass just `{"jobId":"1"}` with the returned ID to `sequence_status` or `cancel_sequence`. Each editor retains its latest background job. Check `state`, `completed`, `total`, `clip`, `sourceFrame` and `elapsedMs`. A successful job ends in `complete` with a `report`. A failure ends in `failed` with an `error`.

A stop request during `pending` or `rendering` enters `cancelling`. The worker checks between frames and before writing the encoded frame. Wait for `cancelled` before retrying. It appears after staged files have been removed. Once `publishing` starts, cancellation is disabled while the worker replaces matching files and publishes the manifest last. Unrelated files, including frames outside the new range, are retained. Use an empty destination if a consumer imports every file in a directory.

#### Command line

Save the same JSON without `outputDir` and `background` in `sequence.json`. From the repository root, run

```sh
cargo run --locked -p graphite-animation-export -- \
  editor/src/messages/portfolio/document/storage_tests/fixtures/swing.graphite \
  frames --sequence sequence.json
```

The exporter writes frame progress to stderr and the JSON report to stdout. Press Ctrl+C to cancel during rendering. Omitting `--sequence` keeps G2DA export unchanged.

### Desktop IPC acceptance tests

After building both binaries, run the suite in a Windows or Linux/WSL graphical session. The interaction benchmark additionally uses `psutil` on Windows. It starts its own egui window with the [layered sword](examples/animation_sword_sample.graphite), swing clip and editable vector drawings. Use `--desktop-bin` and `--mcp-bin` to select custom binaries or `--output <directory>` to keep the comparison PNGs and G2DA assets.

```sh
cargo build --locked --manifest-path animation-runtime/Cargo.toml -p animation-render
python -B tools/graphite-mcp/tests/e2e_desktop_ipc.py
```

[Desktop IPC acceptance test](tests/e2e_desktop_ipc.py) · [Headless regression suite](tests/e2e_mcp.py) · [Layered sword fixture](examples/animation_sword_sample.graphite)

1. Open the sword in the desktop editor, select `blade` and record the document ID, revision and `hilt_core` fill via `read_document`. Drag the blade tip with the Path tool in the desktop window. Hold the pointer down with the edit transaction active.
2. Send an `edit_layers` request to recolor `hilt_core` over IPC during the drag. Expect `Busy`. Release the pointer to commit the drag, then send the edit with the original revision and a fresh request ID. Expect `StaleDocument`. Verify the two rejected requests left the fill intact and added zero undo steps.
3. Read the new revision and selection, wait for `geometryPending` to clear and record the moved tip with `read_paths`. Apply the color change using the new revision and a fresh `requestId`. Wait for the desktop window to present that revision. An unobstructed interior pixel of `hilt_core` should show the requested color. Verify the tip position and selected layer IDs still match the post-drag snapshot.
4. Replay the successful request with its original `requestId`. Verify `replayed: true` and that one desktop undo restores the post-drag picture and revision. Redo through MCP and verify the color change appears again in the same window.
5. Read swing keyframes, preview, accept and redraw a frame. Check the animation view update, window presentation, replay, export and single-step undo.
6. Compare the proposed and accepted cubic contours and undo both the rig and exposure changes together.
7. Split a vector shape, edit the two fills independently and compare the displayed colors with the PNG export.
8. Switch to Chinese and cycle through Animation, Rigging, Export and Drawing. Check that the document revision, view, playhead, selection, symbol path and undo history stay intact. Drag an IK target in Rigging, edit a curve in Animation, export frames 11–14 in Export and verify the locale after restart. Set `ANIMATION_RENDER_BIN` to the standalone renderer's path to compare PNG pixels and SVG bytes for every frame.
