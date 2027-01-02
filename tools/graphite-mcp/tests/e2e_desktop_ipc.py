#!/usr/bin/env python3
"""Desktop egui IPC acceptance tests.

Implements the acceptance tests specified in `tools/graphite-mcp/README.md#desktop-ipc-acceptance-tests`
against a live `graphite` (egui) desktop editor process and `graphite-mcp --connect`:

1. Launch `graphite` (egui) with `--mcp-ipc` and open `animation_sword_sample.graphite` (18 layers).
   Verify IPv4 loopback or Unix socket permissions (`0600`), discovery file `{ pid, socketPath, token }`, and bearer-token auth.
   Select `blade`, record `documentId`, `revision`, and `hilt_core` fill via MCP `read_document`.
   Start dragging `blade`'s tip with the Path tool in the desktop window and hold the pointer down
   (keeping the edit transaction active).
2. Send `edit_layers` over MCP IPC during the active drag to recolor `hilt_core` -> expect `Busy`.
   Release the pointer to commit the drag, then send `edit_layers` with the original `revision` and
   a fresh `requestId` -> expect `StaleDocument`.
   Verify both rejected requests left `hilt_core`'s fill intact and added 0 undo steps.
3. Read the new `revision` and selection via MCP, wait for `geometryPending` to clear, and record
   the moved blade tip via `read_paths`. Apply the `hilt_core` color change using the new `revision`
   and a fresh `requestId`. Wait for the desktop window to present that revision and verify an
   unobstructed interior pixel of `hilt_core` in the presented desktop viewport texture matches the
   requested color, while the blade tip position and `selectedLayerIds` remain unchanged.
4. Replay the successful `edit_layers` request with its original `requestId` -> assert `replayed: true`.
   Execute one undo in the desktop editor -> verify restoration to the post-drag revision and presented
   pixel color. Then call MCP `redo` -> verify the recolor reappears in the same desktop window.
5. Inspect swing.graphite, preview and accept an inbetween, redraw, undo and export G2DA.
6. Interpolate two vector drawings and compare the accepted control points with the preview.
7. Split a drawing and compare the independently filled regions in the viewport and PNG export.
8. Exercise the Chinese workbench, IK, curve edits, sequence export and locale persistence.
"""

import argparse
import base64
import json
import math
import os
import re
import socket
import stat
import struct
import subprocess
import sys
import time
import zlib
from contextlib import ExitStack, closing, contextmanager
from pathlib import Path
from tempfile import TemporaryDirectory


TARGET_COLOR = "#ff3366"
TARGET_RGB = (0xFF, 0x33, 0x66)
SWING = Path(__file__).resolve().parents[3] / "editor/src/messages/portfolio/document/storage_tests/fixtures/swing.graphite"
BETWEEN = {"clipId": 101, "slot": "armArt", "startTick": 11000, "tick": 12000, "endTick": 13000}
REDRAW = {"op": "redrawFrame", "clipId": 101, "slot": "armArt", "tick": 12000, "attachment": "redrawn"}


def parse_hex_rgb(hex_color: str) -> tuple[int, int, int]:
    h = hex_color.lstrip("#")
    return (int(h[0:2], 16), int(h[2:4], 16), int(h[4:6], 16))


def rgb_close(actual: list[int], expected: tuple[int, int, int], tol: int = 6) -> bool:
    return (
        len(actual) >= 4
        and actual[3] >= 250
        and abs(actual[0] - expected[0]) <= tol
        and abs(actual[1] - expected[1]) <= tol
        and abs(actual[2] - expected[2]) <= tol
    )


def decode_png_rgba(png_bytes: bytes) -> tuple[int, int, bytearray]:
    """Minimal stdlib PNG decoder (8-bit RGB/RGBA) for pixel-level export_png vs desktop viewport comparison."""
    assert png_bytes.startswith(b"\x89PNG\r\n\x1a\n"), "Not a PNG image"
    pos = 8
    width = height = bit_depth = color_type = None
    idat_chunks = []
    while pos < len(png_bytes):
        length = struct.unpack(">I", png_bytes[pos : pos + 4])[0]
        chunk_type = png_bytes[pos + 4 : pos + 8]
        chunk_data = png_bytes[pos + 8 : pos + 8 + length]
        pos += 12 + length
        if chunk_type == b"IHDR":
            width, height, bit_depth, color_type, comp, filt, interlace = struct.unpack(">IIBBBBB", chunk_data)
            assert bit_depth == 8 and comp == 0 and filt == 0 and interlace == 0, (bit_depth, comp, filt, interlace)
            assert color_type in (2, 6), f"Unsupported PNG color type {color_type}"
        elif chunk_type == b"IDAT":
            idat_chunks.append(chunk_data)
        elif chunk_type == b"IEND":
            break
    assert width is not None and height is not None
    bpp = 4 if color_type == 6 else 3
    stride = width * bpp
    raw = zlib.decompress(b"".join(idat_chunks))
    out = bytearray(width * height * 4)
    prev = bytearray(stride)

    def paeth(a: int, b: int, c: int) -> int:
        p = a + b - c
        pa, pb, pc = abs(p - a), abs(p - b), abs(p - c)
        if pa <= pb and pa <= pc:
            return a
        return b if pb <= pc else c

    idx = 0
    for y in range(height):
        ftype = raw[idx]
        idx += 1
        row = bytearray(raw[idx : idx + stride])
        idx += stride
        if ftype == 1:
            for i in range(bpp, stride):
                row[i] = (row[i] + row[i - bpp]) & 0xFF
        elif ftype == 2:
            for i in range(stride):
                row[i] = (row[i] + prev[i]) & 0xFF
        elif ftype == 3:
            for i in range(stride):
                left = row[i - bpp] if i >= bpp else 0
                row[i] = (row[i] + ((left + prev[i]) >> 1)) & 0xFF
        elif ftype == 4:
            for i in range(stride):
                left = row[i - bpp] if i >= bpp else 0
                up = prev[i]
                up_left = prev[i - bpp] if i >= bpp else 0
                row[i] = (row[i] + paeth(left, up, up_left)) & 0xFF
        elif ftype != 0:
            raise ValueError(f"Unknown PNG filter {ftype}")
        prev = row
        row_out = y * width * 4
        if bpp == 4:
            out[row_out : row_out + width * 4] = row
        else:
            for x in range(width):
                out[row_out + x * 4 : row_out + x * 4 + 4] = bytes((row[x * 3], row[x * 3 + 1], row[x * 3 + 2], 255))
    return width, height, out


def export_png_pixel_at(mcp: "McpStdioClient", doc_point: list[float], half_extent: float = 4.0) -> list[int]:
    """Export a tight PNG centered on `doc_point` via MCP `export_png` and return its center RGBA pixel."""
    x, y = doc_point
    bounds = [[x - half_extent, y - half_extent], [x + half_extent, y + half_extent]]
    reply = mcp.request("tools/call", {"name": "export_png", "arguments": {"bounds": bounds, "scaleFactor": 1.0, "includeImage": True}})
    assert not reply["result"].get("isError"), reply
    _, image = reply["result"]["content"]
    assert image["type"] == "image" and image["mimeType"] == "image/png"
    png_bytes = base64.b64decode(image["data"], validate=True)
    w, h, rgba = decode_png_rgba(png_bytes)
    cx, cy = w // 2, h // 2
    off = (cy * w + cx) * 4
    return list(rgba[off : off + 4])


def draw_desktop_stroke(desktop: "RawDesktopIpcClient", points: list[tuple[list[float], float | None]], *, shift: bool = False):
    """Drive a multi-point desktop pointer stroke (with optional stylus pressure and Shift modifier)."""
    first_pos, first_pressure = points[0]
    last_pos, last_pressure = points[-1]
    desktop.call_ok("desktop_pointer_step", {"action": "move", "position": first_pos, "leftPressed": False, "pressure": first_pressure, "shift": shift})
    desktop.call_ok("desktop_pointer_step", {"action": "down", "position": first_pos, "leftPressed": True, "pressure": first_pressure, "shift": shift})
    for pos, pressure in points[1:]:
        desktop.call_ok("desktop_pointer_step", {"action": "move", "position": pos, "leftPressed": True, "pressure": pressure, "shift": shift})
    desktop.call_ok("desktop_pointer_step", {"action": "up", "position": last_pos, "leftPressed": False, "pressure": last_pressure, "shift": shift})


def executable(name: str) -> str:
    return name + ".exe" if os.name == "nt" else name


def desktop_environment(directory: Path) -> dict:
    """Give each desktop its own autosave, preferences and locale, including after restart."""
    data = directory / "data"
    env = dict(os.environ, XDG_DATA_HOME=str(data), XDG_CONFIG_HOME=str(directory / "config"))
    if os.name == "nt":
        # Windows resolves FOLDERID_RoamingAppData relative to the child user profile.
        roaming = data / "AppData" / "Roaming"
        roaming.mkdir(parents=True, exist_ok=True)
        env.update(USERPROFILE=str(data), APPDATA=str(roaming))
    return env


def tcp_port(endpoint: str) -> int | None:
    if "://" not in endpoint:
        return None
    match = re.fullmatch(r"tcp://127\.0\.0\.1:([0-9]{1,5})", endpoint)
    if not match or not 1 <= int(match[1]) <= 65535:
        raise ValueError(f"Invalid desktop loopback endpoint: {endpoint}")
    return int(match[1])


class RawDesktopIpcClient:
    """Direct client for the desktop Unix socket or loopback TCP endpoint."""

    def __init__(self, socket_path: str | Path, token: str | None):
        self.token = token
        port = tcp_port(str(socket_path))
        if port is not None:
            self.sock = socket.create_connection(("127.0.0.1", port), timeout=30)
            self.sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        else:
            self.sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            self.sock.settimeout(30.0)
            self.sock.connect(str(socket_path))
        self.rfile = self.sock.makefile("r", encoding="utf-8")
        self.wfile = self.sock.makefile("w", encoding="utf-8", newline="\n")
        self._next_id = 1

    def close(self):
        try:
            self.rfile.close()
        finally:
            try:
                self.wfile.close()
            finally:
                self.sock.close()

    def call(self, method: str, params=None, *, token_override="USE_DEFAULT"):
        req_id = self._next_id
        self._next_id += 1
        token = self.token if token_override == "USE_DEFAULT" else token_override
        payload = {"id": req_id, "method": method, "params": params if params is not None else {}}
        if token is not None:
            payload["token"] = token
        self.wfile.write(json.dumps(payload) + "\n")
        self.wfile.flush()
        line = self.rfile.readline()
        if not line:
            raise RuntimeError(f"Desktop IPC closed during {method}")
        reply = json.loads(line)
        assert reply.get("id") == req_id, reply
        return reply

    def call_ok(self, method: str, params=None):
        reply = self.call(method, params)
        if not reply.get("ok"):
            raise RuntimeError(f"Desktop IPC {method} failed: {reply.get('error')}")
        return reply["result"]


class McpStdioClient:
    """Standard stdio JSON-RPC 2.0 MCP client driving `graphite-mcp --connect ...`."""

    def __init__(self, binary: Path, connect_target: Path, timeout_secs: int = 30):
        self.process = subprocess.Popen(
            [str(binary), "--connect", str(connect_target), "--timeout-secs", str(timeout_secs)],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            encoding="utf-8",
        )
        self._next_id = 1

    def close(self):
        if self.process.stdin:
            self.process.stdin.close()
        stderr = self.process.stderr.read() if self.process.stderr else ""
        code = self.process.wait(timeout=15)
        if code != 0:
            raise RuntimeError(f"graphite-mcp exited with code {code}: {stderr}")

    def notify(self, method: str, params=None):
        msg = {"jsonrpc": "2.0", "method": method}
        if params is not None:
            msg["params"] = params
        print(json.dumps(msg), file=self.process.stdin, flush=True)

    def request(self, method: str, params=None):
        req_id = self._next_id
        self._next_id += 1
        msg = {"jsonrpc": "2.0", "id": req_id, "method": method}
        if params is not None:
            msg["params"] = params
        print(json.dumps(msg), file=self.process.stdin, flush=True)
        line = self.process.stdout.readline()
        if not line:
            stderr = self.process.stderr.read() if self.process.stderr else ""
            raise RuntimeError(f"graphite-mcp closed stdout during {method}. stderr: {stderr}")
        reply = json.loads(line)
        assert reply.get("jsonrpc") == "2.0", reply
        assert reply.get("id") == req_id, reply
        return reply

    def call_tool(self, name: str, arguments=None, *, expect_error: str | None = None):
        reply = self.request("tools/call", {"name": name, "arguments": arguments or {}})
        assert "result" in reply, f"Expected tool result for {name}, got: {reply}"
        result = reply["result"]
        content = result.get("content", [])
        if expect_error is not None:
            assert result.get("isError") is True, f"Expected tool error '{expect_error}' for {name}, got: {result}"
            text = content[0]["text"] if content else ""
            assert expect_error in text, f"Expected '{expect_error}' in tool error for {name}, got: {text}"
            return text
        if result.get("isError"):
            text = content[0]["text"] if content else str(result)
            raise RuntimeError(f"MCP tool {name} failed: {text}")
        assert content and content[0]["type"] == "text", result
        return json.loads(content[0]["text"])


def wait_for_discovery(
    discovery_path: Path,
    desktop_proc: subprocess.Popen,
    timeout_s: float = 45.0,
    stdout_log: Path | None = None,
    stderr_log: Path | None = None,
) -> dict:
    deadline = time.monotonic() + timeout_s
    while time.monotonic() < deadline:
        if desktop_proc.poll() is not None:
            stderr = stderr_log.read_text(encoding="utf-8", errors="replace") if stderr_log and stderr_log.exists() else (desktop_proc.stderr.read() if desktop_proc.stderr else "")
            stdout = stdout_log.read_text(encoding="utf-8", errors="replace") if stdout_log and stdout_log.exists() else (desktop_proc.stdout.read() if desktop_proc.stdout else "")
            raise RuntimeError(
                f"graphite desktop exited prematurely with code {desktop_proc.returncode}.\n"
                f"stdout:\n{stdout}\nstderr:\n{stderr}"
            )
        if discovery_path.is_file():
            data = json.loads(discovery_path.read_text(encoding="utf-8"))
            endpoint = data["socketPath"]
            if data["pid"] == desktop_proc.pid and (tcp_port(endpoint) or Path(endpoint).is_socket()):
                return data
        time.sleep(0.1)
    raise TimeoutError(f"Timed out waiting for desktop IPC discovery file at {discovery_path}")


def wait_for_document_ready(mcp: McpStdioClient, expected_min_layers: int = 18, timeout_s: float = 45.0) -> dict:
    deadline = time.monotonic() + timeout_s
    last_err = None
    while time.monotonic() < deadline:
        reply = mcp.request("tools/call", {"name": "read_document", "arguments": {}})
        result = reply.get("result", {})
        content = result.get("content", [])
        if not result.get("isError") and content:
            snap = json.loads(content[0]["text"])
            if not snap.get("geometryPending") and len(snap.get("layers", [])) >= expected_min_layers:
                return snap
        else:
            last_err = content[0]["text"] if content else str(reply)
        time.sleep(0.15)
    raise TimeoutError(f"Timed out waiting for document with >= {expected_min_layers} layers (last: {last_err})")


def wait_geometry_settled(mcp: McpStdioClient, timeout_s: float = 20.0) -> dict:
    deadline = time.monotonic() + timeout_s
    while time.monotonic() < deadline:
        snap = mcp.call_tool("read_document")
        if not snap.get("geometryPending"):
            return snap
        time.sleep(0.1)
    raise TimeoutError("Timed out waiting for geometryPending to clear")


def save_and_reopen(mcp: McpStdioClient, desktop: RawDesktopIpcClient, path: Path) -> dict:
    saved = mcp.call_tool("save_document", {"path": str(path)})
    desktop.call_ok("desktop_reopen_file", {"path": str(path)})
    # Closing the old tab can briefly activate a different, already settled document.
    # Wait for the saved revision in a fresh tab before using any layer or timeline IDs.
    deadline = time.monotonic() + 20
    while time.monotonic() < deadline:
        doc = mcp.call_tool("read_document")
        if doc["documentId"] != saved["documentId"] and doc["revision"] == saved["revision"] and not doc["geometryPending"]:
            return doc
        time.sleep(0.05)
    raise TimeoutError(f"Timed out reopening {path.name} at revision {saved['revision']}")


def find_layer(snapshot: dict, name: str) -> dict:
    for layer in snapshot["layers"]:
        if layer["name"] == name:
            return layer
    raise KeyError(f"Layer '{name}' not found in document")


def version(snapshot):
    return {key: snapshot[key] for key in ("documentId", "revision")}


def preview(mcp, arguments, path):
    reply = mcp.request("tools/call", {"name": "propose_inbetween", "arguments": arguments})
    assert not reply["result"]["isError"], reply
    metadata, image = reply["result"]["content"]
    proposal = json.loads(metadata["text"])
    assert image["type"] == "image" and image["mimeType"] == "image/png"
    png = base64.b64decode(image["data"], validate=True)
    assert png.startswith(b"\x89PNG\r\n\x1a\n")
    assert int.from_bytes(png[16:20], "big") == proposal["preview"]["width"]
    assert int.from_bytes(png[20:24], "big") == proposal["preview"]["height"]
    path.write_bytes(png)
    assert version(proposal) == version(proposal["accept"]) == version(arguments)
    assert proposal["weight"] == 0.5 and not proposal["replayed"]
    return proposal


def export_asset(mcp, snapshot, path):
    result = mcp.call_tool("export_g2da", {"path": str(path)})
    assert version(result) == version(snapshot)
    data = path.read_bytes()
    assert len(data) == result["byteLength"] and data[:8] == b"G2DA\x01\x00\x00\x00"
    print(f"[Export] {path.name} v1, {len(data)} bytes, revision={result['revision']}")


def check_swing(mcp, desktop, output):
    tools = {tool["name"] for tool in mcp.request("tools/list")["result"]["tools"]}
    assert {"read_symbols", "read_timeline", "sample_timeline", "export_g2da", "edit_symbols", "edit_timeline", "propose_inbetween", "export_sequence", "sequence_status", "cancel_sequence"} <= tools
    opened = mcp.call_tool("open_document", {"path": str(SWING)})
    before = mcp.call_tool("read_timeline")
    symbols = mcp.call_tool("read_symbols")
    assert version(opened) == version(before) == version(symbols)
    assert any(i["id"] == "10" and i["clipId"] == "101" for i in symbols["instances"])
    assert any(i["id"] == "11" and i["clipId"] == "101" for i in symbols["instances"])
    clip = before["animation"]["clips"]["101"]
    assert clip["samplers"][1]["keys"] == [0, 12000, 24000]

    def sample(tick=None, instance_id=10):
        args = {"instanceId": instance_id}
        if tick is not None:
            args["tick"] = tick
        return mcp.call_tool("sample_timeline", args)

    def presented(state, previous=None, require_view=True):
        # A metadata-only exposure/override change refreshes egui while reusing the viewport texture.
        deadline = time.monotonic() + 10
        while time.monotonic() < deadline:
            frame = desktop.call_ok("desktop_wait_presented", {"revision": state["revision"]})
            assert version(frame) == version(state)
            ui_updated = (
                frame["animationViewsSent"] > previous["animationViewsSent"]
                if require_view
                else frame["animationPanelsSent"] > previous["animationPanelsSent"]
            ) if previous is not None else True
            if previous is None or (frame["windowFramesPresented"] > previous["windowFramesPresented"] and ui_updated):
                return frame
            time.sleep(0.03)
        raise AssertionError((previous, frame))

    # --- Scenario 1a: Desktop timeline scrubbing across frames 11, 12, 13, 14, 20 ---
    expected_frames = [
        (11, -1.0 / 12.0, "sleeve", 4000.0),
        (12, 0.0, "smear", 5000.0),
        (13, 1.0 / 12.0, "smear", 0.0),
        (14, 1.0 / 6.0, "sleeve", 1000.0),
        (20, 2.0 / 3.0, "sleeve", 1000.0),
    ]
    for frame_idx, expected_rot, expected_art, expected_glow_tick in expected_frames:
        tl = desktop.call_ok("desktop_set_timeline", {"frame": frame_idx})
        assert tl["frame"] == frame_idx and tl["tick"] == frame_idx * 1000, tl
        # Verify both live-playhead sample (no explicit tick) and explicit tick sample match desktop overlays.
        live_poses = sample(None, 10)
        explicit_poses = sample(frame_idx * 1000, 10)
        assert live_poses == explicit_poses, (frame_idx, live_poses, explicit_poses)
        assert live_poses[0]["frame"] == frame_idx
        assert live_poses[0]["slots"][0]["attachment"] == expected_art
        assert abs(live_poses[0]["joints"]["arm"]["local"]["rotation"] - expected_rot) < 1e-12
        assert live_poses[3]["tick"] == expected_glow_tick
        # Verify desktop rig/socket overlays align exactly with sampled sword tip world coordinates for both characters.
        for inst_id in (10, 11):
            inst_poses = sample(frame_idx * 1000, inst_id)
            tip_world = inst_poses[2]["joints"]["tip"]["world"]
            expected_tip = [tip_world[4], tip_world[5]]
            overlay_tip = next(
                s["position"] for s in tl["sockets"] if s["id"] == "tip" and s["instancePath"][0] == inst_id
            )
            assert abs(overlay_tip[0] - expected_tip[0]) < 1e-9 and abs(overlay_tip[1] - expected_tip[1]) < 1e-9, (
                frame_idx, inst_id, overlay_tip, expected_tip
            )
    print("[Step 5a] Scrubbed desktop timeline across frames 11/12/13/14/20: desktop playhead, overlays (dual characters), and kernel sampling match")

    # --- Scenario 2a: Timeline drag Busy -> StaleDocument -> MCP glow rhythm & inbetween co-editing ---
    # Add a visible selectable marker layer so we can also prove MCP animation writes never steal selection.
    marker_created = mcp.call_tool(
        "create_shapes",
        {
            **version(before),
            "shapes": [
                {
                    "name": "artist_focus_badge",
                    "fill": "#22aa88",
                    "geometry": {"type": "rectangle", "center": [-180, -140], "size": [48, 48]},
                }
            ],
        },
    )
    badge_id = find_layer(marker_created, "artist_focus_badge")["id"]
    mcp.call_tool("select_layers", {"layerIds": [badge_id]})
    doc_sel = wait_geometry_settled(mcp)
    assert doc_sel["selectedLayerIds"] == [badge_id]
    before = mcp.call_tool("read_timeline")
    history = desktop.call_ok("desktop_history_status")

    # Start scrubbing the desktop timeline ruler -> all MCP writes must return Busy and add 0 undo steps!
    scrub_start = desktop.call_ok("desktop_set_timeline", {"scrubbing": True, "frame": 13})
    assert scrub_start["isScrubbing"] is True
    for tool, payload in [
        ("edit_timeline", {**version(before), "operations": [REDRAW], "requestId": "scrub-busy-tl"}),
        ("propose_inbetween", {**version(before), **BETWEEN, "requestId": "scrub-busy-inb"}),
        ("edit_layers", {**version(before), "edits": [{"layerId": badge_id, "fill": "#ffaa00"}], "requestId": "scrub-busy-layer"}),
    ]:
        mcp.call_tool(tool, payload, expect_error="Busy")
    assert desktop.call_ok("desktop_history_status")["historyLen"] == history["historyLen"]
    scrub_end = desktop.call_ok("desktop_set_timeline", {"scrubbing": False, "frame": 12})
    assert scrub_end["isScrubbing"] is False
    print("[Step 5b] Active timeline scrubbing rejected concurrent MCP writes with Busy (0 undo steps added)")

    # MCP adjusts sword glow rhythm on character 10 only (offset=0 instead of 1000) -> selection preserved, single undo restores.
    rhythm_old_frame = presented(before)
    rhythm_changed = mcp.call_tool(
        "edit_timeline",
        {
            **version(before),
            "requestId": "glow-rhythm-shift",
            "operations": [{"op": "setOverrides", "instanceId": 10, "offsets": [{"path": [20, 30, 40], "offset": 0}]}],
        },
    )
    rhythm_frame = presented(rhythm_changed, rhythm_old_frame, require_view=False)
    assert sample(12000, 10)[3]["tick"] == 4000.0
    assert sample(12000, 11)[3]["tick"] == 5000.0
    assert wait_geometry_settled(mcp)["selectedLayerIds"] == [badge_id], "MCP timeline edit must not steal selection"
    desktop.call_ok("desktop_zoom_to_fit")
    wait_geometry_settled(mcp)
    badge_pres = desktop.call_ok(
        "desktop_wait_presented",
        {"revision": rhythm_changed["revision"], "requireFreshFrame": True, "sampleDocumentPoint": [-180.0, -140.0]},
    )
    badge_png = export_png_pixel_at(mcp, [-180.0, -140.0])
    assert rgb_close(badge_pres["pixel"]["rgba"], (0x22, 0xAA, 0x88), tol=8), badge_pres["pixel"]
    assert rgb_close(badge_pres["pixel"]["rgba"], badge_png, tol=8), (badge_pres["pixel"], badge_png)
    mcp.call_tool(
        "edit_timeline",
        {
            **version(before),
            "requestId": "glow-rhythm-stale",
            "operations": [{"op": "setOverrides", "instanceId": 10, "offsets": [{"path": [20, 30, 40], "offset": 2000}]}],
        },
        expect_error="StaleDocument",
    )
    rhythm_undone = desktop.call_ok("undo")
    assert version(rhythm_undone) == version(before)
    assert sample(12000, 10)[3]["tick"] == 5000.0
    presented(rhythm_undone, rhythm_frame, require_view=False)
    print("[Step 5c] MCP glow rhythm override updated character 10 independently, preserved selection, rejected stale write, and reverted via 1 desktop undo")

    # Propose inbetween + accept + redraw + replay + StaleDocument + G2DA export + single desktop undo
    history = desktop.call_ok("desktop_history_status")
    args = {**version(before), **BETWEEN, "requestId": "preview-swing"}
    proposal = preview(mcp, args, output / "swing.png")
    assert [proposal[k]["attachment"] for k in ("start", "original", "candidate", "end")] == ["sleeve", "smear", "sleeve", "smear"]
    assert mcp.call_tool("read_timeline") == before
    assert desktop.call_ok("desktop_history_status")["historyLen"] == history["historyLen"]
    assert wait_geometry_settled(mcp)["selectedLayerIds"] == [badge_id]
    print(f"[Step 5d] swing.graphite keys={clip['samplers'][1]['keys']}, swing.png generated, preview added 0 undo steps")
    for key, payload, replacement in [
        ("accept", proposal["accept"], "sleeve"),
        ("redraw", {**version(before), "operations": [REDRAW]}, "redrawn"),
    ]:
        old_frame = presented(before)
        edit = {**payload, "requestId": key}
        changed = mcp.call_tool("edit_timeline", edit)
        assert changed["revision"] != before["revision"] and not changed["replayed"]
        frame = presented(changed, old_frame)
        assert [sample(t, 10)[0]["slots"][0]["attachment"] for t in (11999, 12000, 12999, 13000, 14000)] == ["sleeve", replacement, replacement, "smear", "sleeve"]
        assert wait_geometry_settled(mcp)["selectedLayerIds"] == [badge_id], f"MCP {key} must not steal artist selection"
        replay = mcp.call_tool("edit_timeline", edit)
        assert replay["replayed"] and version(replay) == version(changed)
        mcp.call_tool("edit_timeline", {**edit, "requestId": key + "-stale"}, expect_error="StaleDocument")
        if key == "accept":
            replay = mcp.call_tool("propose_inbetween", args)
            assert replay == {**proposal, "replayed": True}
            mcp.call_tool("propose_inbetween", {**args, "requestId": "stale-preview"}, expect_error="StaleDocument")
            export_asset(mcp, changed, output / "swing.g2da")
        restored = desktop.call_ok("undo")
        assert version(restored) == version(before)
        assert mcp.call_tool("read_timeline") == before
        presented(restored, frame)
        print(f"[Step 5d] {key} [12000,13000)={replacement}, UI updates={frame['animationViewsSent']}, "
              f"window frame={frame['windowFramesPresented']}, selection preserved, replayed once, desktop undo restored original exposure")

    # --- Step 5e: Desktop AI workbench candidate preview, one-click accept/reject, idempotent replay, desktop undo + MCP redo ---
    wb_hist_before = desktop.call_ok("desktop_history_status")["historyLen"]
    wb_args = {**version(before), **BETWEEN, "requestId": "workbench-preview-1"}
    mcp.call_tool("propose_inbetween", wb_args)
    wb_state = desktop.call_ok("desktop_ai_workbench_state")
    assert wb_state["connection"] == "connected", wb_state
    wb_cand = next(c for c in wb_state["candidates"] if c["id"] == "workbench-preview-1")
    assert wb_cand["status"] == "pending" and wb_cand["hasPreviewPng"] is True, wb_cand
    assert wb_cand["clipId"] == 101 and wb_cand["slot"] == "armArt" and wb_cand["tick"] == 12000, wb_cand
    assert desktop.call_ok("desktop_history_status")["historyLen"] == wb_hist_before

    wb_accepted = desktop.call_ok("desktop_ai_workbench_accept", {"candidateId": "workbench-preview-1"})
    assert wb_accepted["replayed"] is False and wb_accepted["revision"] != before["revision"], wb_accepted
    assert sample(12000, 10)[0]["slots"][0]["attachment"] == "sleeve"
    wb_state_after = desktop.call_ok("desktop_ai_workbench_state")
    wb_cand_after = next(c for c in wb_state_after["candidates"] if c["id"] == "workbench-preview-1")
    assert wb_cand_after["status"] == "accepted" and wb_state_after["lastGuard"] == "applied", wb_state_after
    assert wb_state_after["activities"][-1]["historyDelta"] == 1, wb_state_after["activities"][-1]

    wb_replayed = desktop.call_ok("desktop_ai_workbench_accept", {"candidateId": "workbench-preview-1"})
    assert wb_replayed["replayed"] is True and wb_replayed["revision"] == wb_accepted["revision"], wb_replayed
    assert desktop.call_ok("desktop_ai_workbench_state")["activities"][-1]["historyDelta"] == 0

    wb_undone = desktop.call_ok("undo")
    assert version(wb_undone) == version(before)
    assert sample(12000, 10)[0]["slots"][0]["attachment"] == "smear"
    wb_redone = mcp.call_tool("redo")
    assert wb_redone["revision"] == wb_accepted["revision"], wb_redone
    assert sample(12000, 10)[0]["slots"][0]["attachment"] == "sleeve"
    wb_restored = desktop.call_ok("undo")
    assert version(wb_restored) == version(before)
    wait_geometry_settled(mcp)

    mcp.call_tool("propose_inbetween", {**version(before), **BETWEEN, "requestId": "workbench-reject-1"})
    wb_rejected_state = desktop.call_ok("desktop_ai_workbench_reject", {"candidateId": "workbench-reject-1"})
    wb_rej_cand = next(c for c in wb_rejected_state["candidates"] if c["id"] == "workbench-reject-1")
    assert wb_rej_cand["status"] == "rejected" and wb_rejected_state["lastGuard"] == "rejected", wb_rejected_state
    assert wb_rejected_state["activities"][-1]["historyDelta"] == 0
    assert mcp.call_tool("read_timeline") == before
    print("[Step 5e] AI workbench preview/accept/replay/undo/MCP-redo/reject verified with exact single-step history")

    # --- Scenario 1b: Onion-skin (before=2, after=2) pressure freehand redraw of Frame 12, undo, redo, byte-identical save/reopen ---
    # Bind vector attachments (`sleeve` and `smear`) to definition 1's `armArt` slot so onion skin renders real contours.
    doc_pre_art = wait_geometry_settled(mcp)
    art_batch = mcp.call_tool(
        "apply_document_batch",
        {
            **version(doc_pre_art),
            "operations": [
                {
                    "op": "createShapes",
                    "shapes": [
                        {
                            "name": "sleeve_art",
                            "clientId": "sleeve_art",
                            "fill": "#4488cc",
                            "geometry": {"type": "rectangle", "center": [0, -10], "size": [32, 20]},
                        },
                        {
                            "name": "smear_art",
                            "clientId": "smear_art",
                            "fill": "#ee6644",
                            "geometry": {"type": "rectangle", "center": [-5, -24], "size": [68, 46]},
                        },
                    ],
                },
                {
                    "op": "groupLayers",
                    "clientId": "char_src",
                    "name": "char_src",
                    "layerIds": ["$sleeve_art", "$smear_art"],
                },
            ],
        },
    )
    char_src_id = art_batch["refs"]["char_src"]
    sleeve_layer_id = int(art_batch["refs"]["sleeve_art"])
    smear_layer_id = int(art_batch["refs"]["smear_art"])
    desktop.call_ok("desktop_bind_definition_source", {"definitionId": 1, "layerId": int(char_src_id)})
    tl_now = mcp.call_tool("read_timeline")
    rig1 = json.loads(json.dumps(tl_now["animation"]["definitions"]["1"]["rig"]))
    rig1["slots"][0]["attachments"]["sleeve"] = sleeve_layer_id
    rig1["slots"][0]["attachments"]["smear"] = smear_layer_id
    mcp.call_tool(
        "edit_timeline",
        {
            **version(tl_now),
            "operations": [{"op": "setRig", "definitionId": 1, "rig": rig1}],
        },
    )
    desktop.call_ok("desktop_zoom_to_fit")

    # Enable onion skin (before=2, after=2, opacity=0.45) and capture frame 11's +1 onion contour (which shows frame 12 "smear").
    onion_cfg = {"enabled": True, "before": 2, "after": 2, "opacity": 0.45}
    tl_f11_before = desktop.call_ok("desktop_set_timeline", {"frame": 11, "onionSkin": onion_cfg})
    smear_onion_before = next(
        c["pathSvg"] for c in tl_f11_before["onionContours"] if c["instancePath"] == [10] and c["frameOffset"] == 1
    )
    tl_f12 = desktop.call_ok("desktop_set_timeline", {"frame": 12, "onionSkin": onion_cfg})
    f12_offsets = sorted({c["frameOffset"] for c in tl_f12["onionContours"] if c["instancePath"] == [10]})
    assert f12_offsets == [-2, -1, 1, 2], f"Expected all 4 onion-skin offsets at frame 12, got {f12_offsets}"

    # Draw a variable-pressure freehand stroke on the desktop canvas while onion skin is enabled.
    desktop.call_ok("desktop_activate_tool", {"tool": "freehand"})
    desktop.call_ok("desktop_freehand_options", {"smooth": True, "pressureWidth": True, "lineWeight": 22.0})
    pressure_pts = [
        ([30.0 + (i / 20.0) * 140.0, 70.0 + math.sin(i / 20.0 * math.pi) * 24.0], 0.2 + 0.8 * math.sin(i / 20.0 * math.pi))
        for i in range(21)
    ]
    draw_desktop_stroke(desktop, pressure_pts)
    doc_after_stroke = wait_geometry_settled(mcp)
    assert len(doc_after_stroke["selectedLayerIds"]) == 1, doc_after_stroke["selectedLayerIds"]
    redrawn_layer_id = doc_after_stroke["selectedLayerIds"][0]
    stroke_topo = desktop.call_ok("desktop_inspect_topology", {"layerId": redrawn_layer_id})
    assert stroke_topo["closed"] is True and stroke_topo["anchorCount"] >= 4, stroke_topo

    # Move the drawn pressure contour into definition 1's source group, bind as "redrawn", then redraw frame 12.
    mcp.call_tool(
        "move_layers",
        {
            **version(doc_after_stroke),
            "layerIds": [redrawn_layer_id],
            "parentId": char_src_id,
            "preserveVisualTransform": False,
        },
    )
    tl_bind = mcp.call_tool("read_timeline")
    rig_redrawn = json.loads(json.dumps(tl_bind["animation"]["definitions"]["1"]["rig"]))
    rig_redrawn["slots"][0]["attachments"]["redrawn"] = int(redrawn_layer_id)
    bound_redrawn = mcp.call_tool(
        "edit_timeline",
        {
            **version(tl_bind),
            "operations": [{"op": "setRig", "definitionId": 1, "rig": rig_redrawn}],
        },
    )
    redrawn_out = mcp.call_tool(
        "edit_timeline",
        {
            **version(bound_redrawn),
            "operations": [REDRAW],
        },
    )
    assert sample(12000, 10)[0]["slots"][0]["attachment"] == "redrawn"
    assert sample(13000, 10)[0]["slots"][0]["attachment"] == "smear"
    tl_f11_after = desktop.call_ok("desktop_set_timeline", {"frame": 11, "onionSkin": onion_cfg})
    smear_onion_after = next(
        c["pathSvg"] for c in tl_f11_after["onionContours"] if c["instancePath"] == [10] and c["frameOffset"] == 1
    )
    assert smear_onion_after != smear_onion_before, "Onion-skin +1 contour at frame 11 must update to the redrawn pressure contour"

    # Single desktop undo restores original "smear" frame and exact original onion-skin contour.
    desktop.call_ok("undo")
    assert sample(12000, 10)[0]["slots"][0]["attachment"] == "smear"
    tl_f11_undone = desktop.call_ok("desktop_set_timeline", {"frame": 11, "onionSkin": onion_cfg})
    smear_onion_undone = next(
        c["pathSvg"] for c in tl_f11_undone["onionContours"] if c["instancePath"] == [10] and c["frameOffset"] == 1
    )
    assert smear_onion_undone == smear_onion_before, "Single undo must restore original frame 12 onion-skin contour"

    # Redo restores "redrawn", then save -> reopen -> save must be byte-for-byte identical!
    desktop.call_ok("redo")
    assert sample(12000, 10)[0]["slots"][0]["attachment"] == "redrawn"
    saved_a = output / "swing_redrawn_a.graphite"
    saved_b = output / "swing_redrawn_b.graphite"
    saved_c = output / "swing_redrawn_c.graphite"
    # First save migrates legacy JSON swing.graphite into a GDD archive (setting commit_hash on reopen);
    # subsequent GDD save -> reopen -> save must be strictly byte-for-byte identical.
    save_and_reopen(mcp, desktop, saved_a)
    assert sample(12000, 10)[0]["slots"][0]["attachment"] == "redrawn"
    assert sample(13000, 10)[0]["slots"][0]["attachment"] == "smear"
    tl_f11_reopened = desktop.call_ok("desktop_set_timeline", {"frame": 11, "onionSkin": onion_cfg})
    smear_onion_reopened = next(
        c["pathSvg"] for c in tl_f11_reopened["onionContours"] if c["instancePath"] == [10] and c["frameOffset"] == 1
    )
    assert smear_onion_reopened == smear_onion_after, "Reopened project must preserve exact onion-skin contour"
    save_and_reopen(mcp, desktop, saved_b)
    mcp.call_tool("save_document", {"path": str(saved_c)})
    bytes_b = saved_b.read_bytes()
    bytes_c = saved_c.read_bytes()
    assert bytes_b == bytes_c, f"GDD save -> reopen -> save mismatch: {len(bytes_b)} vs {len(bytes_c)} bytes"
    print(f"[Step 5e] Onion-skin pressure redraw of F12 verified: closed anchors={stroke_topo['anchorCount']}, "
          f"1-step undo/redo restored exact contour, save->reopen->save byte-identical ({len(bytes_b)} bytes)")


def check_vector(mcp, output):
    state = mcp.call_tool("new_document", {"name": "Vector inbetween"})
    shapes = []
    for name, y in [("a", -54), ("b", 86)]:
        shapes.append({"name": name, "clientId": name, "fill": "#81e6ee", "geometry": {
            "type": "path", "start": [0, -16], "closed": True, "segments": [
                {"type": "cubic", "control1": [28, y - 16], "control2": [70, y - 16], "to": [104, -16]},
                {"type": "line", "to": [110, 16]},
                {"type": "cubic", "control1": [70, y + 16], "control2": [28, y + 16], "to": [0, 16]},
            ],
        }})
    group = mcp.call_tool("apply_document_batch", {**version(state), "operations": [
        {"op": "createShapes", "shapes": shapes},
        {"op": "groupLayers", "clientId": "source", "name": "Art", "layerIds": ["$a", "$b"]},
    ]})
    create = {**version(group), "requestId": "symbol-source", "operation": {"op": "createDefinition", "layerId": group["refs"]["source"]}}
    definition = mcp.call_tool("edit_symbols", create)
    assert mcp.call_tool("edit_symbols", create)["replayed"]
    definition_id = definition["refs"]["definitionId"]
    placed = mcp.call_tool("edit_symbols", {**version(definition), "operation": {"op": "placeInstance", "definitionId": definition_id}})
    instance_id = int(placed["refs"]["instanceId"])
    attachments = {key: int(group["refs"][key]) for key in ("a", "b")}
    rig = {"slots": [{"id": "armArt", "defaultAttachment": "a", "attachments": attachments}]}
    clip = {"definitionId": int(definition_id), "duration": 24000, "name": "bend", "exposures": [
        {"slot": "armArt", "start": 13000, "end": 24000, "attachment": "b"},
    ]}
    bound = mcp.call_tool("edit_timeline", {**version(placed), "operations": [
        {"op": "setRig", "definitionId": int(definition_id), "rig": rig},
        {"op": "putClip", "clipId": 101, "clip": clip},
        {"op": "bindInstance", "instanceId": instance_id, "clipId": 101},
    ]})
    original = mcp.call_tool("read_timeline")
    proposal = preview(mcp, {**version(bound), **BETWEEN}, output / "contour.png")
    start, end = proposal["start"]["points"], proposal["end"]["points"]
    assert start != end and len(start) == len(end) == 8
    expected = [[(x + y) / 2 for x, y in zip(a, b)] for a, b in zip(start, end)]
    assert proposal["candidate"]["points"] == expected
    accepted = mcp.call_tool("edit_timeline", proposal["accept"])
    slot = mcp.call_tool("sample_timeline", {"instanceId": instance_id, "tick": 12000})[0]["slots"][0]
    assert slot == proposal["candidate"], (slot, proposal["candidate"])
    export_asset(mcp, accepted, output / "contour.g2da")
    mcp.call_tool("undo")
    assert mcp.call_tool("read_timeline") == original
    print(f"[Step 6] contour.png, {len(expected)} points including cubic handles match the accepted pose, rig + clip restored by one undo")


def check_vector_topology_desktop(mcp: McpStdioClient, desktop: RawDesktopIpcClient, output: Path):
    """Scenario 3: Vector intersection splitting, shared boundary, independent per-region fills, undo & save/reopen."""
    mcp.call_tool("new_document", {"name": "Vector topology E2E"})
    wait_geometry_settled(mcp)
    desktop.call_ok("desktop_activate_tool", {"tool": "freehand"})
    desktop.call_ok("desktop_freehand_options", {"smooth": False, "pressureWidth": False, "splitIntersections": True, "lineWeight": 4.0})

    # 1. Draw a closed square loop (100,100) -> (300,100) -> (300,300) -> (100,300) -> (100,100)
    loop_pts = [([100.0, 100.0], None), ([300.0, 100.0], None), ([300.0, 300.0], None), ([100.0, 300.0], None), ([100.0, 100.0], None)]
    draw_desktop_stroke(desktop, loop_pts, shift=False)
    doc1 = wait_geometry_settled(mcp)
    assert len(doc1["layers"]) == 1, doc1["layers"]
    layer_id = doc1["layers"][0]["id"]
    mcp.call_tool("select_layers", {"layerIds": [layer_id]})
    wait_geometry_settled(mcp)
    topo_before_split = desktop.call_ok("desktop_inspect_topology", {"layerId": layer_id})
    assert topo_before_split["regionCount"] == 1, topo_before_split

    # 2. Shift-append a crossing vertical stroke: x=200, y=80..320 -> auto-splits into 2 adjacent regions with shared boundary.
    draw_desktop_stroke(desktop, [([200.0, 80.0], None), ([200.0, 320.0], None)], shift=True)
    doc_split = wait_geometry_settled(mcp)
    assert len(doc_split["layers"]) == 1
    topo_split = desktop.call_ok("desktop_inspect_topology", {"layerId": layer_id})
    assert topo_split["regionCount"] == 2, topo_split
    assert len(topo_split["sharedSegments"]) == 1, topo_split
    assert topo_split["maxSharedBoundaryGap"] < 1e-12, topo_split

    # Sort regions deterministically by interior X (left vs right)
    regions = sorted(topo_split["regions"], key=lambda r: r["interiorPoint"][0])
    face_a_id, pt_a = regions[0]["id"], regions[0]["interiorPoint"]
    face_b_id, pt_b = regions[1]["id"], regions[1]["interiorPoint"]

    # 3. Independently fill both adjacent regions via FillTool on the desktop canvas.
    color_a, rgb_a = "#e63946", (0xE6, 0x39, 0x46)
    color_b, rgb_b = "#1d4ed8", (0x1D, 0x4E, 0xD8)
    desktop.call_ok("desktop_zoom_to_fit")
    wait_geometry_settled(mcp)
    desktop.call_ok("desktop_activate_tool", {"tool": "fill"})
    for color_hex, pt in [(color_a, pt_a), (color_b, pt_b)]:
        desktop.call_ok("desktop_set_working_color", {"color": color_hex})
        desktop.call_ok("desktop_pointer_step", {"action": "move", "position": pt, "leftPressed": False})
        desktop.call_ok("desktop_pointer_step", {"action": "down", "position": pt, "leftPressed": True})
        desktop.call_ok("desktop_pointer_step", {"action": "up", "position": pt, "leftPressed": False})
    doc_filled = wait_geometry_settled(mcp)
    topo_filled = desktop.call_ok("desktop_inspect_topology", {"layerId": layer_id})
    fill_by_id = {r["id"]: r["fill"] for r in topo_filled["regions"]}
    assert fill_by_id[face_a_id] == color_a and fill_by_id[face_b_id] == color_b, fill_by_id

    # Verify presented desktop viewport pixels match both region colors AND export_png pixels!
    pres_a = desktop.call_ok("desktop_wait_presented", {"revision": doc_filled["revision"], "requireFreshFrame": True, "sampleDocumentPoint": pt_a})
    pres_b = desktop.call_ok("desktop_wait_presented", {"revision": doc_filled["revision"], "requireFreshFrame": False, "sampleDocumentPoint": pt_b})
    assert rgb_close(pres_a["pixel"]["rgba"], rgb_a, tol=8), pres_a["pixel"]
    assert rgb_close(pres_b["pixel"]["rgba"], rgb_b, tol=8), pres_b["pixel"]
    png_a = export_png_pixel_at(mcp, pt_a)
    png_b = export_png_pixel_at(mcp, pt_b)
    assert rgb_close(png_a, rgb_a, tol=8) and rgb_close(png_b, rgb_b, tol=8), (png_a, png_b)

    # 4. Drag a shared-boundary anchor with the desktop Path tool -> verify 0 seam gap, stable region IDs & fills!
    shared_seg = topo_filled["sharedSegments"][0]
    anchor_id = shared_seg["startAnchor"]
    anchor_pos = shared_seg["startPos"]
    dragged_pos = [anchor_pos[0] + 24.0, anchor_pos[1]]
    mcp.call_tool("select_layers", {"layerIds": [layer_id]})
    wait_geometry_settled(mcp)
    desktop.call_ok("desktop_activate_tool", {"tool": "path"})
    desktop.call_ok("desktop_pointer_step", {"action": "move", "position": anchor_pos, "leftPressed": False})
    desktop.call_ok("desktop_pointer_step", {"action": "down", "position": anchor_pos, "leftPressed": True})
    desktop.call_ok("desktop_pointer_step", {"action": "move", "position": dragged_pos, "leftPressed": True})
    desktop.call_ok("desktop_pointer_step", {"action": "up", "position": dragged_pos, "leftPressed": False})
    doc_dragged = wait_geometry_settled(mcp)
    topo_dragged = desktop.call_ok("desktop_inspect_topology", {"layerId": layer_id})
    assert topo_dragged["regionCount"] == 2, topo_dragged
    assert topo_dragged["maxSharedBoundaryGap"] < 1e-12, topo_dragged
    dragged_fills = {r["id"]: r["fill"] for r in topo_dragged["regions"]}
    assert dragged_fills[face_a_id] == color_a and dragged_fills[face_b_id] == color_b, dragged_fills
    dragged_seg = topo_dragged["sharedSegments"][0]
    moved_pos = dragged_seg["startPos"] if dragged_seg["startAnchor"] == anchor_id else dragged_seg["endPos"]
    assert abs(moved_pos[0] - anchor_pos[0]) > 10.0, (anchor_pos, moved_pos)

    # 5. Single-step undo chain: undo drag -> undo Fill B -> undo Fill A -> undo crossing split -> 1 unsplit region.
    desktop.call_ok("undo")
    wait_geometry_settled(mcp)
    topo_u1 = desktop.call_ok("desktop_inspect_topology", {"layerId": layer_id})
    assert {r["id"]: r["fill"] for r in topo_u1["regions"]} == {face_a_id: color_a, face_b_id: color_b}
    u1_seg = topo_u1["sharedSegments"][0]
    u1_pos = u1_seg["startPos"] if u1_seg["startAnchor"] == anchor_id else u1_seg["endPos"]
    assert abs(u1_pos[0] - anchor_pos[0]) < 1.0, (anchor_pos, u1_pos)

    desktop.call_ok("undo")
    wait_geometry_settled(mcp)
    topo_u2 = desktop.call_ok("desktop_inspect_topology", {"layerId": layer_id})
    assert {r["id"]: r["fill"] for r in topo_u2["regions"]} == {face_a_id: color_a, face_b_id: None}

    desktop.call_ok("undo")
    wait_geometry_settled(mcp)
    topo_u3 = desktop.call_ok("desktop_inspect_topology", {"layerId": layer_id})
    assert {r["id"]: r["fill"] for r in topo_u3["regions"]} == {face_a_id: None, face_b_id: None}

    desktop.call_ok("undo")
    wait_geometry_settled(mcp)
    topo_u4 = desktop.call_ok("desktop_inspect_topology", {"layerId": layer_id})
    assert topo_u4["regionCount"] == 1, f"Expected 1 unsplit region after undoing crossing stroke, got {topo_u4}"

    # Redo all 4 steps back to the dragged, independently-filled topology before save & reopen.
    for _ in range(4):
        desktop.call_ok("redo")
    doc_redone = wait_geometry_settled(mcp)
    topo_redone = desktop.call_ok("desktop_inspect_topology", {"layerId": layer_id})
    assert topo_redone["regionCount"] == 2 and topo_redone["maxSharedBoundaryGap"] < 1e-12
    assert {r["id"]: r["fill"] for r in topo_redone["regions"]} == {face_a_id: color_a, face_b_id: color_b}

    # 6. Save -> reopen -> verify preserved topology, region fills, and live point-by-point editability after reopen!
    topo_path = output / "vector_topology.graphite"
    doc_reopened = save_and_reopen(mcp, desktop, topo_path)
    reopened_layer_id = doc_reopened["layers"][0]["id"]
    topo_reopened = desktop.call_ok("desktop_inspect_topology", {"layerId": reopened_layer_id})
    assert topo_reopened["regionCount"] == 2 and topo_reopened["maxSharedBoundaryGap"] < 1e-12, topo_reopened
    assert {r["id"]: r["fill"] for r in topo_reopened["regions"]} == {face_a_id: color_a, face_b_id: color_b}

    # Verify point-by-point editing of the shared boundary still works after reopen with zero gap!
    reopen_seg = topo_reopened["sharedSegments"][0]
    reopen_anchor = reopen_seg["startAnchor"]
    reopen_pos = reopen_seg["startPos"]
    mcp.call_tool(
        "edit_layers",
        {
            **version(doc_reopened),
            "edits": [
                {
                    "layerId": reopened_layer_id,
                    "anchors": [{"id": reopen_anchor, "position": [reopen_pos[0] - 12.0, reopen_pos[1]]}],
                }
            ],
        },
    )
    wait_geometry_settled(mcp)
    topo_post_reopen_edit = desktop.call_ok("desktop_inspect_topology", {"layerId": reopened_layer_id})
    assert topo_post_reopen_edit["regionCount"] == 2 and topo_post_reopen_edit["maxSharedBoundaryGap"] < 1e-12
    moved_seg = next(s for s in topo_post_reopen_edit["sharedSegments"] if s["startAnchor"] == reopen_anchor)
    assert abs(moved_seg["startPos"][0] - (reopen_pos[0] - 12.0)) < 1e-6, (reopen_pos, moved_seg)
    assert {r["id"]: r["fill"] for r in topo_post_reopen_edit["regions"]} == {face_a_id: color_a, face_b_id: color_b}
    print(f"[Step 7] Vector topology E2E verified: split -> independent fills ({color_a}/{color_b}) matched desktop & export_png, "
          f"shared-boundary drag gap={topo_dragged['maxSharedBoundaryGap']:.2e}, 4-step undo/redo, save->reopen editable with gap={topo_post_reopen_edit['maxSharedBoundaryGap']:.2e}")


def resolve_animation_render_bin() -> Path | None:
    env_bin = os.environ.get("ANIMATION_RENDER_BIN")
    if env_bin:
        return Path(env_bin).resolve(strict=True)
    for candidate in [
        default_target_dir() / "debug" / executable("animation-render"),
        default_target_dir() / "release" / executable("animation-render"),
        Path("/home/linlin/.cache/graphite-anim-target/debug/animation-render"),
        Path("/home/linlin/.cache/graphite-anim-target/release/animation-render"),
        Path(__file__).resolve().parents[3] / "animation-runtime" / "target" / "debug" / executable("animation-render"),
    ]:
        if candidate.exists():
            return candidate
    return None


def check_workbench_wave3(mcp: McpStdioClient, desktop: RawDesktopIpcClient, output: Path):
    """Wave 3 Chinese Workbench E2E: zh-CN locale, presets, scope breadcrumb, Chinese naming, 2-bone IK gizmo, curve editor, PNG/SVG sequence parity."""
    # --- 8a. Switch desktop UI to Simplified Chinese (zh-CN) ---
    loc_before = desktop.call_ok("desktop_locale", {})
    assert loc_before["locale"] == "en-US", loc_before
    loc_zh = desktop.call_ok("desktop_locale", {"locale": "zh-CN"})
    assert loc_zh["locale"] == "zh-CN", loc_zh

    # --- 8b. Open dual-character swing.graphite, verify breadcrumb scope, shared instances, overrides, and workspace presets ---
    mcp.call_tool("open_document", {"path": str(SWING)})
    wait_geometry_settled(mcp)
    desktop.call_ok("desktop_zoom_to_fit")
    doc_open = wait_geometry_settled(mcp)

    # Create a selectable focus marker layer so selection preservation is verified across workspace preset switches.
    focus_created = mcp.call_tool(
        "create_shapes",
        {
            **version(doc_open),
            "shapes": [
                {
                    "name": "主角焦点标记 / Focus",
                    "fill": "#3399ff",
                    "geometry": {"type": "rectangle", "center": [-210, -120], "size": [36, 36]},
                }
            ],
        },
    )
    focus_id = find_layer(focus_created, "主角焦点标记 / Focus")["id"]
    mcp.call_tool("select_layers", {"layerIds": [focus_id]})
    wait_geometry_settled(mcp)
    desktop.call_ok("desktop_set_timeline", {"frame": 12})

    # Enter nested symbol edit scope: instance 10 -> 20 -> 30 -> 40 (glow definition 4).
    entered = desktop.call_ok("desktop_symbol_scope", {"enter": {"definitionId": 4, "instancePath": [10, 20, 30, 40]}})
    assert entered["editing"] == {"definitionId": 4, "instancePath": [10, 20, 30, 40]}, entered["editing"]
    panel_state = entered["panelState"]
    defs_by_id = {d["definitionId"]: d for d in panel_state["definitions"]}
    assert defs_by_id[1]["instanceCount"] == 2 and defs_by_id[3]["instanceCount"] == 1 and defs_by_id[4]["instanceCount"] == 1, defs_by_id
    insts_by_id = {inst["instanceId"]: inst for inst in panel_state["instances"]}
    root_actors = [inst for inst in panel_state["instances"] if inst["parentDefinitionId"] is None]
    assert {a["instanceId"] for a in root_actors} == {10, 11}, root_actors
    # Actor 11 carries an explicit parameter override (`wind=2.0`) while Actor 10 inherits defaults.
    assert insts_by_id[11]["parameterOverrides"] == {"wind": 2.0} and insts_by_id[10]["parameterOverrides"] == {}, insts_by_id

    # Both specialized inspectors share the Inspector dock. Check the actual preset as well as the active panels.
    def switch_workspace(preset: str) -> dict:
        panels = {
            "Animation": ("Timeline", "Symbols"),
            "Rigging": ("Timeline", "Inspector"),
            "Export": ("Timeline", "Inspector"),
            "Drawing": ("Inspector", "Layers"),
        }
        switched = desktop.call_ok("desktop_switch_workspace", {"preset": preset})
        state = desktop.call_ok("desktop_workspace_state")
        assert switched["preset"] == state["preset"] == preset, (preset, switched, state["preset"])
        for panel in panels[preset]:
            assert switched[f"{panel.lower()}Visible"] and panel in state["visiblePanels"], (switched, state["visiblePanels"])
        return state

    ws_before = desktop.call_ok("desktop_workspace_state")
    assert ws_before["frame"] == 12 and ws_before["tick"] == 12000, ws_before
    assert ws_before["selectedLayerIds"] == [focus_id] and ws_before["editing"] == entered["editing"], ws_before
    history_len = desktop.call_ok("desktop_history_status")["historyLen"]
    for preset in ("Animation", "Rigging", "Export", "Drawing"):
        state = switch_workspace(preset)
        for key in ("documentId", "revision", "ptz", "frame", "tick", "selectedLayerIds", "editing"):
            assert state[key] == ws_before[key], (preset, key, ws_before[key], state[key])
        assert state["allowsNativeRigOverlay"] is False, (preset, state)
        if preset == "Drawing":
            assert state["allowsContentEditing"] is True, (preset, state)
        else:
            assert state["allowsContentEditing"] is False, (preset, state)
            assert state["activeTool"] == "Navigate", (preset, state)
        assert desktop.call_ok("desktop_history_status")["historyLen"] == history_len, preset
    # Remember Drawing tool across non-Drawing workspace round-trip (Freehand -> Animation(Navigate) -> Drawing(Freehand)).
    desktop.call_ok("desktop_activate_tool", {"tool": "freehand"})
    assert desktop.call_ok("desktop_workspace_state")["activeTool"] == "Freehand"
    anim_tool_state = switch_workspace("Animation")
    assert anim_tool_state["activeTool"] == "Navigate", anim_tool_state
    draw_restored_state = switch_workspace("Drawing")
    assert draw_restored_state["activeTool"] == "Freehand", draw_restored_state
    desktop.call_ok("desktop_activate_tool", {"tool": "select"})
    exited = desktop.call_ok("desktop_symbol_scope", {"exit": True})
    assert exited["editing"] is None, exited["editing"]
    print("[Step 8a-b] zh-CN, shared instances, overrides, tool memory and preserved state across Animation, Rigging, Export and Drawing verified")

    # --- 8c. Chinese naming for layer, symbol definition, and timeline marker + save/reopen + MCP parity ---
    doc_now = wait_geometry_settled(mcp)
    zh_layer_name = "主角剑刃 / Blade"
    zh_sym_name = "火焰长剑 / FlameSword"
    zh_marker_name = "挥剑经过·第12帧"
    mcp.call_tool(
        "edit_layers",
        {
            **version(doc_now),
            "edits": [{"layerId": focus_id, "name": zh_layer_name}],
        },
    )
    doc_named = wait_geometry_settled(mcp)
    sym_layer_batch = mcp.call_tool(
        "apply_document_batch",
        {
            **version(doc_named),
            "operations": [
                {
                    "op": "createShapes",
                    "shapes": [
                        {
                            "name": "剑身 / FlameBlade",
                            "clientId": "flame_blade",
                            "fill": "#ff6633",
                            "geometry": {"type": "rectangle", "center": [200, -140], "size": [32, 32]},
                        }
                    ],
                },
                {
                    "op": "groupLayers",
                    "clientId": "flame_group",
                    "name": zh_sym_name,
                    "layerIds": ["$flame_blade"],
                },
            ],
        },
    )
    zh_sym_layer_id = sym_layer_batch["refs"]["flame_group"]
    sym_def_out = mcp.call_tool(
        "edit_symbols",
        {
            **version(sym_layer_batch),
            "operation": {"op": "createDefinition", "layerId": zh_sym_layer_id},
        },
    )
    zh_def_id = int(sym_def_out["refs"]["definitionId"])
    tl_zh = mcp.call_tool("read_timeline")
    clip101_zh = json.loads(json.dumps(tl_zh["animation"]["clips"]["101"]))
    clip101_zh.setdefault("markers", []).append({"time": 12000, "name": zh_marker_name})
    mcp.call_tool(
        "edit_timeline",
        {
            **version(tl_zh),
            "operations": [{"op": "putClip", "clipId": 101, "clip": clip101_zh}],
        },
    )
    zh_path = output / "workbench_zh_roundtrip.graphite"
    doc_reopened_zh = save_and_reopen(mcp, desktop, zh_path)
    assert find_layer(doc_reopened_zh, zh_layer_name)["id"] == focus_id
    syms_reopened = mcp.call_tool("read_symbols")
    zh_def_entry = next(d for d in syms_reopened["definitions"] if int(d["id"]) == zh_def_id)
    assert zh_def_entry["name"] == zh_sym_name, zh_def_entry
    tl_reopened_zh = mcp.call_tool("read_timeline")
    markers_reopened = tl_reopened_zh["animation"]["clips"]["101"]["markers"]
    assert any(m["name"] == zh_marker_name and m["time"] == 12000 for m in markers_reopened), markers_reopened
    print(f"[Step 8c] Chinese UTF-8 layer ('{zh_layer_name}'), symbol ('{zh_sym_name}'), and marker ('{zh_marker_name}') preserved across GDD save/reopen and MCP reads")

    # --- 8d. Rigging trial-pose zero-write + Animation real-handle 2-bone IK posing (Auto-Key OFF/ON, Busy, 1-undo, zero IK cross-talk) + Curve Editor ---
    switch_workspace("Rigging")
    # Add a 2-bone IK chain (`arm` -> `elbow` -> `wrist`, target params `aimX`/`aimY`) to definition 1.
    tl_ik = mcp.call_tool("read_timeline")
    rig_ik = json.loads(json.dumps(tl_ik["animation"]["definitions"]["1"]["rig"]))
    rig_ik["joints"].extend([
        {"id": "elbow", "parent": "arm", "rest": {"translation": [30.0, 0.0]}},
        {"id": "wrist", "parent": "elbow", "rest": {"translation": [30.0, 0.0]}},
    ])
    rig_ik["parameters"].update({
        "aimX": {"type": "scalar", "default": 42.0},
        "aimY": {"type": "scalar", "default": 18.0},
    })
    rig_ik["twoBoneIk"] = [{
        "root": "arm",
        "mid": "elbow",
        "tip": "wrist",
        "clockwise": True,
        "target": {"x": "aimX", "y": "aimY"},
        "weight": 1.0,
    }]
    mcp.call_tool(
        "edit_timeline",
        {
            **version(tl_ik),
            "operations": [{"op": "setRig", "definitionId": 1, "rig": rig_ik}],
        },
    )
    desktop.call_ok("desktop_zoom_to_fit")
    wait_geometry_settled(mcp)
    tl_view_ik = desktop.call_ok("desktop_set_timeline", {"frame": 12})
    ik_target_before = next(t for t in tl_view_ik["ikTargets"] if t["instancePath"] == [10] and t["tipJointId"] == "wrist")
    ik_pos_before = ik_target_before["position"]
    ik_drag_to = [ik_pos_before[0] - 18.0, ik_pos_before[1] + 22.0]

    hist_before_ik = desktop.call_ok("desktop_history_status")
    doc_before_ik = wait_geometry_settled(mcp)
    layers_before_ik = len(doc_before_ik["layers"])

    def wait_pose_ui(pred, desc: str, timeout: float = 12.0) -> dict:
        deadline = time.monotonic() + timeout
        last = None
        while time.monotonic() < deadline:
            last = desktop.call_ok("desktop_pose_ui_state")
            if pred(last):
                return last
            time.sleep(0.04)
        raise AssertionError(f"Timed out waiting for pose UI ({desc}): last={last}")

    def wait_workspace_state(pred, desc: str, timeout: float = 8.0) -> dict:
        deadline = time.monotonic() + timeout
        last = None
        while time.monotonic() < deadline:
            desktop.call_ok("desktop_pose_ui_state")
            last = desktop.call_ok("desktop_workspace_state")
            if pred(last):
                return last
            time.sleep(0.04)
        raise AssertionError(f"Timed out waiting for workspace state ({desc}): last={last}")

    def ui_click(pos: list[float]) -> None:
        desktop.call_ok("desktop_ui_pointer", {"action": "move", "screenPosition": pos})
        time.sleep(0.03)
        desktop.call_ok("desktop_ui_pointer", {"action": "down", "screenPosition": pos})
        time.sleep(0.03)
        desktop.call_ok("desktop_ui_pointer", {"action": "up", "screenPosition": pos})
        time.sleep(0.04)

    # 8d-1: Rigging workspace forbids native rig hit/drawing and trial pose writes ZERO keyframes/layers.
    desktop.call_ok("desktop_activate_tool", {"tool": "select"})
    rig_ws = desktop.call_ok("desktop_workspace_state")
    assert rig_ws["activeTool"] == "Navigate" and rig_ws["allowsNativeRigOverlay"] is False, rig_ws
    desktop.call_ok("desktop_pointer_step", {"action": "move", "position": ik_pos_before, "leftPressed": False})
    desktop.call_ok("desktop_pointer_step", {"action": "down", "position": ik_pos_before, "leftPressed": True})
    desktop.call_ok("desktop_pointer_step", {"action": "move", "position": ik_drag_to, "leftPressed": True})
    desktop.call_ok("desktop_pointer_step", {"action": "up", "position": ik_drag_to, "leftPressed": False})
    doc_after_rig_attempt = wait_geometry_settled(mcp)
    assert doc_after_rig_attempt["revision"] == doc_before_ik["revision"], "Rigging workspace pointer drag must write 0 changes"
    assert desktop.call_ok("desktop_history_status")["historyLen"] == hist_before_ik["historyLen"], "Rigging must add 0 undo entries"
    assert len(doc_after_rig_attempt["layers"]) == layers_before_ik, "Rigging must add 0 layers"
    tl_view_after_rig = desktop.call_ok("desktop_set_timeline", {"frame": 12})
    ik_pos_after_rig = next(t for t in tl_view_after_rig["ikTargets"] if t["instancePath"] == [10] and t["tipJointId"] == "wrist")["position"]
    assert math.hypot(ik_pos_after_rig[0] - ik_pos_before[0], ik_pos_after_rig[1] - ik_pos_before[1]) < 1e-6, (ik_pos_before, ik_pos_after_rig)

    # 8d-2: Animation workspace real egui IK handle drag, Busy lock, Auto-Key OFF trial bar, 1-undo, and zero definition cross-talk.
    switch_workspace("Animation")
    pose_ready = wait_pose_ui(
        lambda s: s.get("workspace") == "Animation"
        and s.get("sceneReady") is True
        and s.get("revision") == doc_before_ik["revision"]
        and any(h.get("kind") == "ikTarget" and h.get("id") == "wrist" for h in s.get("handles", [])),
        "Animation workspace sceneReady + wrist IK handle",
    )
    assert pose_ready["autoKey"] is False, f"Auto-Key must default OFF in Animation workspace: {pose_ready}"

    # Clicking empty canvas inside Animation viewport must add 0 root layers and mutate nothing.
    vp_rect = pose_ready["viewportRect"]
    assert vp_rect is not None, pose_ready
    empty_pt = [vp_rect[0] + 28.0, vp_rect[1] + 28.0]
    ui_click(empty_pt)
    doc_after_empty_click = wait_geometry_settled(mcp)
    assert len(doc_after_empty_click["layers"]) == layers_before_ik, "Empty-canvas click in Animation must create 0 layers"
    assert doc_after_empty_click["revision"] == doc_before_ik["revision"], "Empty-canvas click in Animation must not change revision"
    assert desktop.call_ok("desktop_history_status")["historyLen"] == hist_before_ik["historyLen"]

    # Drag real egui wrist IK handle with Auto-Key OFF: verify Busy during drag and 0 writes on release (trial pose bar active).
    wrist_handle = next(h for h in pose_ready["handles"] if h["kind"] == "ikTarget" and h["id"] == "wrist")
    hx, hy = wrist_handle["screenPos"]
    drag_screen_to = [hx - 24.0, hy + 28.0]
    desktop.call_ok("desktop_ui_pointer", {"action": "move", "screenPosition": [hx, hy]})
    time.sleep(0.03)
    desktop.call_ok("desktop_ui_pointer", {"action": "down", "screenPosition": [hx, hy]})
    time.sleep(0.03)
    desktop.call_ok("desktop_ui_pointer", {"action": "move", "screenPosition": drag_screen_to})
    wait_workspace_state(lambda s: s.get("rigDragActive") is True, "rigDragActive during real egui IK drag")

    # While dragging the real egui IK handle, concurrent MCP animation writes must be rejected with Busy.
    mcp.call_tool(
        "edit_timeline",
        {**version(doc_before_ik), "operations": [REDRAW], "requestId": "ik-drag-busy"},
        expect_error="Busy",
    )

    # Release with Auto-Key OFF -> lossless trial pose (0 document writes, trial pose bar visible).
    desktop.call_ok("desktop_ui_pointer", {"action": "up", "screenPosition": drag_screen_to})
    wait_workspace_state(lambda s: s.get("rigDragActive") is False, "rigDragActive cleared on release")
    trial_ui = wait_pose_ui(
        lambda s: s.get("trialPoseActive") is True and s.get("trialRecordButtonRect") is not None,
        "lossless trial pose bar visible after Auto-Key OFF release",
    )
    doc_after_trial = wait_geometry_settled(mcp)
    assert doc_after_trial["revision"] == doc_before_ik["revision"], "Auto-Key OFF release must write 0 changes"
    assert desktop.call_ok("desktop_history_status")["historyLen"] == hist_before_ik["historyLen"]

    # Click floating "Record Pose" button to commit the trial pose in 1 undo step.
    rec_rect = trial_ui["trialRecordButtonRect"]
    ui_click([(rec_rect[0] + rec_rect[2]) * 0.5, (rec_rect[1] + rec_rect[3]) * 0.5])
    deadline = time.monotonic() + 8.0
    doc_after_ik = doc_before_ik
    while time.monotonic() < deadline:
        desktop.call_ok("desktop_pose_ui_state")
        doc_after_ik = wait_geometry_settled(mcp)
        if doc_after_ik["revision"] != doc_before_ik["revision"]:
            break
        time.sleep(0.04)
    assert doc_after_ik["revision"] != doc_before_ik["revision"], "Recording trial pose did not advance revision"
    tl_view_ik_after = desktop.call_ok("desktop_set_timeline", {"frame": 12})
    ik_pos_after = next(t for t in tl_view_ik_after["ikTargets"] if t["instancePath"] == [10] and t["tipJointId"] == "wrist")["position"]
    assert math.hypot(ik_pos_after[0] - ik_pos_before[0], ik_pos_after[1] - ik_pos_before[1]) > 5.0, (ik_pos_before, ik_pos_after)

    # Verify zero definition-level IK weight mutation & zero cross-talk to Actor 11.
    tl_after_ik = mcp.call_tool("read_timeline")["animation"]
    assert tl_after_ik["definitions"]["1"]["rig"]["twoBoneIk"][0]["weight"] == 1.0, tl_after_ik["definitions"]["1"]["rig"]["twoBoneIk"]
    assert tl_after_ik["instances"]["11"].get("overrides", {}).get("parameters", {}) == {"wind": 2.0}, tl_after_ik["instances"]["11"]

    # Single undo restores original IK target AND exact pre-drag revision (proving 1 undo step); redo restores dragged IK pose.
    desktop.call_ok("undo")
    doc_undone_ik = wait_geometry_settled(mcp)
    assert doc_undone_ik["revision"] == doc_before_ik["revision"], (doc_before_ik["revision"], doc_undone_ik["revision"])
    tl_view_ik_undone = desktop.call_ok("desktop_set_timeline", {"frame": 12})
    ik_pos_undone = next(t for t in tl_view_ik_undone["ikTargets"] if t["instancePath"] == [10] and t["tipJointId"] == "wrist")["position"]
    assert math.hypot(ik_pos_undone[0] - ik_pos_before[0], ik_pos_undone[1] - ik_pos_before[1]) < 1e-6, (ik_pos_before, ik_pos_undone)
    desktop.call_ok("redo")
    doc_redone_ik = wait_geometry_settled(mcp)
    assert doc_redone_ik["revision"] == doc_after_ik["revision"]

    # Also verify Auto-Key ON commits directly on drag release in 1 undo step, then undo & restore Auto-Key OFF.
    pose_redone = wait_pose_ui(
        lambda s: s.get("workspace") == "Animation"
        and s.get("sceneReady") is True
        and s.get("revision") == doc_after_ik["revision"]
        and s.get("autoKeyButtonRect") is not None
        and any(h.get("kind") == "ikTarget" and h.get("id") == "wrist" for h in s.get("handles", [])),
        "Animation workspace ready for Auto-Key ON check",
    )
    ak_rect = pose_redone["autoKeyButtonRect"]
    ui_click([(ak_rect[0] + ak_rect[2]) * 0.5, (ak_rect[1] + ak_rect[3]) * 0.5])
    pose_autokey_on = wait_pose_ui(lambda s: s.get("autoKey") is True, "Auto-Key toggled ON")
    wrist_ak = next(h for h in pose_autokey_on["handles"] if h["kind"] == "ikTarget" and h["id"] == "wrist")
    ax, ay = wrist_ak["screenPos"]
    hist_before_ak = desktop.call_ok("desktop_history_status")["historyLen"]
    desktop.call_ok("desktop_ui_pointer", {"action": "move", "screenPosition": [ax, ay]})
    time.sleep(0.03)
    desktop.call_ok("desktop_ui_pointer", {"action": "down", "screenPosition": [ax, ay]})
    time.sleep(0.03)
    desktop.call_ok("desktop_ui_pointer", {"action": "move", "screenPosition": [ax + 14.0, ay - 16.0]})
    time.sleep(0.03)
    desktop.call_ok("desktop_ui_pointer", {"action": "up", "screenPosition": [ax + 14.0, ay - 16.0]})
    deadline = time.monotonic() + 8.0
    doc_after_ak = doc_after_ik
    while time.monotonic() < deadline:
        desktop.call_ok("desktop_pose_ui_state")
        doc_after_ak = wait_geometry_settled(mcp)
        if doc_after_ak["revision"] != doc_after_ik["revision"]:
            break
        time.sleep(0.04)
    assert doc_after_ak["revision"] != doc_after_ik["revision"], "Auto-Key ON drag release must commit directly"
    desktop.call_ok("undo")
    assert wait_geometry_settled(mcp)["revision"] == doc_after_ik["revision"], "Single undo must restore pre-Auto-Key revision"
    desktop.call_ok("redo")
    assert wait_geometry_settled(mcp)["revision"] == doc_after_ak["revision"]
    desktop.call_ok("undo")
    assert wait_geometry_settled(mcp)["revision"] == doc_after_ik["revision"]
    ui_click([(ak_rect[0] + ak_rect[2]) * 0.5, (ak_rect[1] + ak_rect[3]) * 0.5])
    wait_pose_ui(lambda s: s.get("autoKey") is False, "Auto-Key toggled back OFF")

    # Curve editor: preview + single-undo commit of CubicBezier easing on `arm.rotation` segment 0 (0..12000).
    # Sample with IK disabled (`ikWeights: {"wrist": 0}`) so we observe the raw `arm.rotation` curve directly!
    ik_off = {"10": {"ikWeights": {"wrist": 0.0}}}
    rot_linear_mid = mcp.call_tool("sample_timeline", {"instanceId": 10, "tick": 6000, "rigs": ik_off})[0]["joints"]["arm"]["local"]["rotation"]
    doc_before_curve = wait_geometry_settled(mcp)
    hist_before_curve = desktop.call_ok("desktop_history_status")
    curve_target = {"kind": "joint", "joint": "arm", "property": "rotation"}
    curve_handles = {"outTangent": [0.15, 0.85], "inTangent": [0.25, 1.0]}

    # Live preview must add 0 undo steps.
    preview_res = desktop.call_ok(
        "desktop_curve_edit",
        {
            "message": {
                "op": "preview",
                "documentId": int(doc_before_curve["documentId"]),
                "clipId": 101,
                "target": curve_target,
                "operation": {"op": "set_interpolation", "interpolation": "cubic_bezier"},
            }
        },
    )
    assert preview_res["historyLen"] == hist_before_curve["historyLen"], (hist_before_curve, preview_res)

    # Commit SetInterpolation(cubic_bezier) + SetSegmentHandles in a single undo step.
    commit_res = desktop.call_ok(
        "desktop_curve_edit",
        {
            "message": {
                "op": "commit",
                "documentId": doc_before_curve["documentId"],
                "revision": doc_before_curve["revision"],
                "requestId": "wave3-curve-bezier-1",
                "clipId": 101,
                "target": curve_target,
                "operations": [
                    {"op": "set_interpolation", "interpolation": "cubic_bezier"},
                    {"op": "set_segment_handles", "segmentIndex": 0, "handles": curve_handles},
                ],
            }
        },
    )
    assert commit_res["revision"] != doc_before_curve["revision"], (doc_before_curve, commit_res)
    rot_bezier_mid = mcp.call_tool("sample_timeline", {"instanceId": 10, "tick": 6000, "rigs": ik_off})[0]["joints"]["arm"]["local"]["rotation"]
    assert abs(rot_bezier_mid - rot_linear_mid) > 0.05, (rot_linear_mid, rot_bezier_mid)

    # Single undo restores linear midpoint AND exact pre-curve revision; redo restores Bezier midpoint; save/reopen preserves exact eased sample!
    desktop.call_ok("undo")
    doc_undone_curve = wait_geometry_settled(mcp)
    assert doc_undone_curve["revision"] == doc_before_curve["revision"], (doc_before_curve["revision"], doc_undone_curve["revision"])
    rot_undone_mid = mcp.call_tool("sample_timeline", {"instanceId": 10, "tick": 6000, "rigs": ik_off})[0]["joints"]["arm"]["local"]["rotation"]
    assert abs(rot_undone_mid - rot_linear_mid) < 1e-9, (rot_linear_mid, rot_undone_mid)
    desktop.call_ok("redo")
    wait_geometry_settled(mcp)
    rot_redone_mid = mcp.call_tool("sample_timeline", {"instanceId": 10, "tick": 6000, "rigs": ik_off})[0]["joints"]["arm"]["local"]["rotation"]
    assert abs(rot_redone_mid - rot_bezier_mid) < 1e-9, (rot_bezier_mid, rot_redone_mid)

    curve_path = output / "workbench_ik_curve.graphite"
    save_and_reopen(mcp, desktop, curve_path)
    rot_reopened_mid = mcp.call_tool("sample_timeline", {"instanceId": 10, "tick": 6000, "rigs": ik_off})[0]["joints"]["arm"]["local"]["rotation"]
    assert abs(rot_reopened_mid - rot_bezier_mid) < 1e-9, (rot_bezier_mid, rot_reopened_mid)
    print(f"[Step 8d] Viewport 2-bone IK drag (Busy + 1-undo) & Curve Editor CubicBezier (mid={rot_linear_mid:.4f} -> {rot_bezier_mid:.4f} rad, 1-undo & GDD round-trip) verified")

    # --- 8e. Offline PNG/SVG sequence export from desktop & frame-by-frame parity with animation-render ---
    mcp.call_tool("open_document", {"path": str(SWING)})
    switch_workspace("Export")
    doc_seq = wait_geometry_settled(mcp)
    # Bind concrete vector artwork to definition 1 slots so sequence PNG/SVG renders real visible paths.
    seq_art = mcp.call_tool(
        "apply_document_batch",
        {
            **version(doc_seq),
            "operations": [
                {
                    "op": "createShapes",
                    "shapes": [
                        {
                            "name": "seq_sleeve",
                            "clientId": "seq_sleeve",
                            "fill": "#4488cc",
                            "geometry": {"type": "rectangle", "center": [120, 120], "size": [32, 20]},
                        },
                        {
                            "name": "seq_smear",
                            "clientId": "seq_smear",
                            "fill": "#ee6644",
                            "geometry": {"type": "rectangle", "center": [115, 106], "size": [68, 46]},
                        },
                    ],
                },
                {
                    "op": "groupLayers",
                    "clientId": "seq_src",
                    "name": "seq_src",
                    "layerIds": ["$seq_sleeve", "$seq_smear"],
                },
            ],
        },
    )
    desktop.call_ok("desktop_bind_definition_source", {"definitionId": 1, "layerId": int(seq_art["refs"]["seq_src"])})
    tl_seq = mcp.call_tool("read_timeline")
    rig_seq = json.loads(json.dumps(tl_seq["animation"]["definitions"]["1"]["rig"]))
    rig_seq["slots"][0]["attachments"]["sleeve"] = int(seq_art["refs"]["seq_sleeve"])
    rig_seq["slots"][0]["attachments"]["smear"] = int(seq_art["refs"]["seq_smear"])
    seq_ready = mcp.call_tool(
        "edit_timeline",
        {
            **version(tl_seq),
            "operations": [{"op": "setRig", "definitionId": 1, "rig": rig_seq}],
        },
    )

    seq_g2da = output / "workbench_seq.g2da"
    export_asset(mcp, seq_ready, seq_g2da)
    png_dir = output / "seq_png"
    svg_dir = output / "seq_svg"
    png_report = desktop.call_ok(
        "desktop_export_sequence",
        {
            "outputDir": str(png_dir),
            "clip": "swing",
            "format": "png",
            "startFrame": 11,
            "endFrame": 14,
            "scale": 1.0,
            "transparentBackground": True,
            "width": 512,
            "height": 512,
            "fps": 24,
        },
    )
    svg_report = desktop.call_ok(
        "desktop_export_sequence",
        {
            "outputDir": str(svg_dir),
            "clip": "swing",
            "format": "svg",
            "startFrame": 11,
            "endFrame": 14,
            "scale": 1.0,
            "transparentBackground": True,
            "width": 512,
            "height": 512,
            "fps": 24,
        },
    )
    assert png_report["frameCount"] == 4 and svg_report["frameCount"] == 4, (png_report, svg_report)
    prev_png = None
    for fidx in range(11, 15):
        p_bytes = (png_dir / f"frame-{fidx:06d}.png").read_bytes()
        w, h, rgba = decode_png_rgba(p_bytes)
        assert (w, h) == (512, 512), (w, h)
        assert rgba[3] == 0 and rgba[-1] == 0, f"Transparent background corner alpha must be 0, got top-left={rgba[3]}, bottom-right={rgba[-1]}"
        assert any(rgba[i] > 0 for i in range(3, len(rgba), 4)), f"Frame {fidx} PNG must contain visible artwork"
        if prev_png is not None:
            assert p_bytes != prev_png, f"Frame {fidx} PNG should differ from previous frame"
        prev_png = p_bytes

    stepped = output / "seq_stepped"
    stepped_report = desktop.call_ok(
        "desktop_export_sequence",
        {
            "outputDir": str(stepped),
            "clip": "scene",
            "format": "svg",
            "startFrame": 3,
            "endFrame": 22,
            "step": 5,
            "width": 512,
            "height": 512,
            "fps": 24000,
            "fpsDenominator": 1001,
        },
    )
    frames = [3, 8, 13, 18]
    assert stepped_report["frameCount"] == len(frames)
    assert [Path(path).name for path in stepped_report["files"]] == [f"frame-{i:06d}.svg" for i in frames]

    # Stop a real background PNG job after the first staged frame. The same MCP
    # connection must remain responsive and must be able to reuse the directory.
    batch_dir = output / "seq_batch"
    ticket = mcp.call_tool("export_sequence", {
        "outputDir": str(batch_dir), "clips": [{"clip": "10/101"}, {"clip": "11/101"}],
        "format": "png", "startFrame": 0, "endFrame": 23, "width": 768, "height": 768, "background": True,
    })
    assert version(ticket) == version(seq_ready)
    job = {"jobId": ticket["jobId"]}
    deadline = time.monotonic() + 30
    completed = elapsed = 0
    cancelled = False
    while True:
        progress = mcp.call_tool("sequence_status", job)
        assert time.monotonic() < deadline, progress
        assert completed <= progress["completed"] and elapsed <= progress["elapsedMs"], progress
        completed, elapsed = progress["completed"], progress["elapsedMs"]
        if progress["state"] == "cancelled":
            break
        assert progress["state"] in ("pending", "rendering", "cancelling"), progress
        if completed and not cancelled:
            assert progress["total"] == 48 and progress["sourceFrame"] in range(24), progress
            assert mcp.call_tool("cancel_sequence", job)["state"] in ("cancelling", "cancelled")
            cancelled = True
        time.sleep(0.01)
    assert cancelled and 0 < completed < 48 and not list(batch_dir.iterdir()), progress
    batch = mcp.call_tool("export_sequence", {
        "outputDir": str(batch_dir), "format": "svg", "fps": 24000, "fpsDenominator": 1001,
        "startFrame": 3, "endFrame": 22, "step": 5,
        "clips": [{"clip": "scene"}, {"clip": "11/101", "startFrame": 11, "endFrame": 14, "step": 2}],
    })
    manifest = json.loads((batch_dir / "manifest.json").read_text(encoding="utf-8"))
    assert version(batch) == version(seq_ready) and batch["clips"] == manifest["clips"]
    assert manifest["frameCount"] == 6 and [c["frameCount"] for c in batch["clips"]] == [4, 2]
    assert all(c["width"] == c["height"] == 512 and "warnings" in c and c["elapsedMs"] >= 0 for c in batch["clips"])
    assert sorted(p.name for p in (batch_dir / "11%2F101").iterdir()) == ["frame-000011.svg", "frame-000013.svg"]
    for index in frames:
        name = f"frame-{index:06d}.svg"
        assert (batch_dir / "scene" / name).read_bytes() == (stepped / name).read_bytes()
    print(f"[Step 8] Cancelled after {completed}/48 frames, retried as a 6-frame rational-rate batch, manifest and SVG bytes verified")

    ar_bin = resolve_animation_render_bin()
    if ar_bin is not None:
        ar_dir = output / "seq_animation_render"
        ar_run = subprocess.run(
            [
                str(ar_bin),
                str(seq_g2da),
                "scene",
                str(ar_dir),
                "--start",
                "11000",
                "--end",
                "15000",
                "--fps",
                "24",
                "--width",
                "512",
                "--height",
                "512",
                "--format",
                "both",
            ],
            capture_output=True,
            text=True,
            encoding="utf-8",
            check=False,
        )
        assert ar_run.returncode == 0, f"animation-render failed: {ar_run.stderr}"
        for offset, fidx in enumerate(range(11, 15)):
            seq_svg = (svg_dir / f"frame-{fidx:06d}.svg").read_bytes()
            ar_svg = (ar_dir / f"frame-{offset:06d}.svg").read_bytes()
            assert seq_svg == ar_svg, f"SVG mismatch at frame {fidx}"
            seq_w, seq_h, seq_rgba = decode_png_rgba((png_dir / f"frame-{fidx:06d}.png").read_bytes())
            ar_w, ar_h, ar_rgba = decode_png_rgba((ar_dir / f"frame-{offset:06d}.png").read_bytes())
            assert (seq_w, seq_h) == (ar_w, ar_h) and seq_rgba == ar_rgba, f"PNG RGBA mismatch at frame {fidx}"
        for frame in frames:
            tick = frame * 1001
            reference = output / f"ref_{tick}"
            subprocess.run(
                [str(ar_bin), str(seq_g2da), "scene", str(reference), "--start", str(tick), "--end", str(tick + 1), "--format", "svg"],
                check=True,
                capture_output=True,
            )
            assert (stepped / f"frame-{frame:06d}.svg").read_bytes() == (reference / "frame-000000.svg").read_bytes(), tick
        print("[Step 8e] 24000/1001 fps, step 5 matched animation-render at ticks 3003, 8008, 13013, 18018")
        print(f"[Step 8e] Offline PNG/SVG sequence (frames 11..=14) matched animation-render ({ar_bin.name}) byte-for-byte SVG & bit-exact PNG RGBA")
    else:
        print("[Step 8e] Offline PNG/SVG sequence (frames 11..=14) exported & validated (animation-render binary not found for parity)")


def check_ai_svg_desktop(mcp: McpStdioClient, desktop: RawDesktopIpcClient):
    """Step 9: Real-window desktop IPC import_svg, activity tracking, and SVG draft candidate adoption."""
    doc0 = mcp.call_tool("new_document", {"name": "AI SVG Desktop E2E"})
    doc0 = wait_geometry_settled(mcp)
    initial_rev = doc0["revision"]
    assert len(doc0["layers"]) == 0, doc0["layers"]

    knight_svg = (
        '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 120 120">'
        '<g id="骑士短剑">'
        '<path id="剑身" d="M 40 10 L 60 10 L 50 90 Z" fill="#9fb6cf"/>'
        '<path id="流光线条" d="M 45 20 L 55 70" stroke="#ffe066" fill="none"/>'
        '</g>'
        '</svg>'
    )
    import_args = {
        **version(doc0),
        "requestId": "e2e-desktop-svg-1",
        "svg": knight_svg,
        "name": "小骑士配剑",
        "targetBounds": [[0.0, 0.0], [160.0, 160.0]],
    }
    imported = mcp.call_tool("import_svg", import_args)
    assert imported["replayed"] is False, imported
    assert imported["layerTree"]["name"] == "小骑士配剑", imported["layerTree"]
    assert imported["diagnostics"]["pathCount"] == 2, imported["diagnostics"]
    assert len(imported["diagnostics"]["openPaths"]) == 1, imported["diagnostics"]
    assert imported["diagnostics"]["skinningFriendly"] is False, imported["diagnostics"]
    assert imported["revision"] != initial_rev

    # Idempotent replay returns same rootLayerId and replayed=True.
    replayed = mcp.call_tool("import_svg", import_args)
    assert replayed["replayed"] is True and replayed["rootLayerId"] == imported["rootLayerId"], replayed

    # StaleDocument rejected cleanly with old revision and new requestId.
    mcp.call_tool(
        "import_svg",
        {**import_args, "requestId": "e2e-desktop-svg-stale"},
        expect_error="StaleDocument",
    )

    # AI workbench snapshot tracks import_svg activity, diagnostics, and client MCP config JSON.
    ai_state = desktop.call_ok("desktop_ai_workbench_state")
    assert ai_state["lastSvgRootLayerId"] == imported["rootLayerId"], ai_state
    assert ai_state["lastSvgRootName"] == "小骑士配剑", ai_state
    assert ai_state["lastSvgOpenPathCount"] == 1, ai_state
    cfg = json.loads(ai_state["mcpConfigJson"])
    assert "graphite" in cfg["mcpServers"] and "--connect" in cfg["mcpServers"]["graphite"]["args"], cfg
    assert any(a["method"] == "import_svg" and "小骑士配剑" in a["detail"] for a in ai_state["activities"]), ai_state["activities"]

    # Single-step undo removes the entire imported SVG tree.
    desktop.call_ok("undo")
    doc_undone = wait_geometry_settled(mcp)
    assert doc_undone["revision"] == initial_rev and len(doc_undone["layers"]) == 0, doc_undone

    # Propose 2 SVG draft candidates and adopt the closed candidate onto the live canvas in 1 undo step.
    proposed = desktop.call_ok(
        "desktop_ai_propose_svg_candidates",
        {
            "replace": True,
            "candidates": [
                {
                    "id": "e2e-svg-closed",
                    "title": "骑士盾牌·方案A",
                    "svg": '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100"><path id="盾面" d="M20 15 L80 15 L50 88 Z" fill="#4f86c6"/></svg>',
                },
                {
                    "id": "e2e-svg-open",
                    "title": "骑士盾牌·草图B",
                    "svg": '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100"><path d="M20 15 L80 85" stroke="#ff9900"/></svg>',
                },
            ],
        },
    )
    svg_cands = [c for c in proposed["candidates"] if c.get("svgSource")]
    assert len(svg_cands) == 2 and svg_cands[0]["svgSkinningFriendly"] is True and svg_cands[1]["svgOpenPathCount"] == 1, svg_cands

    adopted = desktop.call_ok("desktop_ai_workbench_accept", {"candidateId": "e2e-svg-closed"})
    assert adopted["diagnostics"]["skinningFriendly"] is True and adopted["layerTree"]["name"] == "骑士盾牌·方案A", adopted
    ai_after_adopt = desktop.call_ok("desktop_ai_workbench_state")
    adopted_entry = next(c for c in ai_after_adopt["candidates"] if c["id"] == "e2e-svg-closed")
    assert adopted_entry["status"] == "accepted" and adopted_entry["landedRootLayerId"] == adopted["rootLayerId"], adopted_entry

    desktop.call_ok("undo")
    doc_after_cand_undo = wait_geometry_settled(mcp)
    assert doc_after_cand_undo["revision"] == initial_rev and len(doc_after_cand_undo["layers"]) == 0, doc_after_cand_undo
    print("[Step 9] Real-window desktop IPC import_svg (idempotency, StaleDocument, diagnostics, 1-undo) and SVG draft candidate adoption verified")


@contextmanager
def desktop_session(binary: Path, fixture: Path, directory: Path, env: dict, *, restart=False):
    """Retry only a stalled Windows startup, before any command or measured input."""
    name = "desktop-restart" if restart else "desktop"
    socket_path = directory / f"{name}.sock"
    discovery = directory / f"{name}.json"
    stdout_log = directory / f"{name}.stdout.log"
    stderr_log = directory / f"{name}.stderr.log"
    target = "tcp://127.0.0.1:0" if restart and os.name == "nt" else socket_path
    command = [binary, "--no-single-instance", "--mcp-socket" if restart else "--mcp-ipc",
               target, "--mcp-ipc-discovery", discovery, fixture]
    # The graphics driver can stall between adapter enumeration and IPC startup.
    timeouts = (10, 15, 45) if os.name == "nt" else (45,)
    for attempt, timeout in enumerate(timeouts):
        with stdout_log.open("wb") as stdout, stderr_log.open("wb") as stderr:
            process = subprocess.Popen(command, env=env, stdout=stdout, stderr=stderr)
        try:
            try:
                server = wait_for_discovery(discovery, process, timeout, stdout_log, stderr_log)
            except TimeoutError:
                if attempt + 1 == len(timeouts):
                    raise
                print(f"{name}: desktop discovery timed out, retrying startup", file=sys.stderr)
                continue
            yield process, server, socket_path, discovery
            return
        finally:
            if process.poll() is None:
                process.terminate()
                try:
                    process.wait(timeout=10)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.wait(timeout=5)


def verify_locale_persists_after_restart(desktop_bin: Path, fixture: Path, tmp_dir: Path):
    with desktop_session(desktop_bin, fixture, tmp_dir, desktop_environment(tmp_dir), restart=True) as (_, server, _, _):
        with closing(RawDesktopIpcClient(server["socketPath"], server["token"])) as ipc:
            persisted = ipc.call_ok("desktop_locale", {})
            assert persisted["locale"] == "zh-CN", f"Expected zh-CN persisted after desktop restart, got {persisted}"
            print("[Step 8f] Fresh desktop restart with shared test profile preserved locale='zh-CN'")


def run_acceptance(desktop_bin: Path, mcp_bin: Path, fixture: Path, output: Path | None):
    t0 = time.perf_counter()
    with TemporaryDirectory(prefix="graphite-desktop-ipc-") as tmp:
        tmp_dir = Path(tmp)
        with ExitStack() as stack:
            session = desktop_session(desktop_bin, fixture, tmp_dir, desktop_environment(tmp_dir))
            _, discovery, sock_path, discovery_path = stack.enter_context(session)
            # --- Discovery, socket permissions & bearer-token auth check ---
            endpoint = discovery["socketPath"]
            token = discovery.get("token")
            assert isinstance(token, str) and len(token) >= 16
            if os.name == "nt":
                assert tcp_port(endpoint) is not None
                assert json.loads(sock_path.read_text(encoding="utf-8")) == discovery
            else:
                assert Path(endpoint) == sock_path
                for path in (sock_path, discovery_path):
                    mode = stat.S_IMODE(path.stat().st_mode)
                    assert mode == 0o600, f"Expected 0600 permissions on {path}, got {oct(mode)}"

            # Unauthorized request must be rejected.
            desktop_ipc = stack.enter_context(closing(RawDesktopIpcClient(endpoint, token)))
            unauth = desktop_ipc.call("read_document", {}, token_override="wrong-token")
            assert unauth["ok"] is False and unauth["error"]["code"] == "Unauthorized", unauth

            # Connect standard stdio MCP server to the running desktop instance via discovery JSON.
            mcp = stack.enter_context(closing(McpStdioClient(mcp_bin, sock_path if os.name == "nt" else discovery_path)))
            init_res = mcp.request(
                "initialize",
                {
                    "protocolVersion": "2025-03-26",
                    "capabilities": {},
                    "clientInfo": {"name": "desktop-ipc-acceptance", "version": "1.0.0"},
                },
            )["result"]
            assert init_res["serverInfo"]["name"] == "graphite-mcp", init_res
            mcp.notify("notifications/initialized")

            # --- STEP 1 ---
            # Wait for the 18-layer sword fixture to open in the desktop window, fit viewport, select `blade`.
            snap_initial = wait_for_document_ready(mcp, expected_min_layers=18)
            desktop_ipc.call_ok("desktop_zoom_to_fit")
            snap_initial = wait_geometry_settled(mcp)

            blade_layer = find_layer(snap_initial, "blade")
            hilt_core_layer = find_layer(snap_initial, "hilt_core")
            blade_id = blade_layer["id"]
            hilt_core_id = hilt_core_layer["id"]

            mcp.call_tool("select_layers", {"layerIds": [blade_id]})
            doc1 = wait_geometry_settled(mcp)
            assert doc1["selectedLayerIds"] == [blade_id], doc1["selectedLayerIds"]
            doc_id = doc1["documentId"]
            rev1 = doc1["revision"]
            orig_hilt_fill = find_layer(doc1, "hilt_core")["fill"]
            assert orig_hilt_fill["kind"] == "solid", orig_hilt_fill
            orig_hilt_color = orig_hilt_fill["color"]
            orig_hilt_rgb = parse_hex_rgb(orig_hilt_color)

            # Locate an unobstructed interior document point of `hilt_core` in the presented desktop viewport.
            hilt_bounds = find_layer(doc1, "hilt_core")["documentBounds"]
            assert hilt_bounds is not None, "hilt_core missing documentBounds"
            hx = 0.5 * (hilt_bounds[0][0] + hilt_bounds[1][0])
            candidate_ys = [119.0, 101.0, 137.0, 155.0, 173.0, 64.0, 189.0]
            sample_point = None
            presented1 = None
            for cy in candidate_ys:
                pres = desktop_ipc.call_ok(
                    "desktop_wait_presented",
                    {"revision": rev1, "requireFreshFrame": False, "sampleDocumentPoint": [hx, cy]},
                )
                rgba = pres["pixel"]["rgba"]
                if rgb_close(rgba, orig_hilt_rgb, tol=8):
                    sample_point = [hx, cy]
                    presented1 = pres
                    break
            assert sample_point is not None, f"Could not find unobstructed hilt_core pixel matching {orig_hilt_color}"
            print(f"[Step 1] Opened sword ({len(doc1['layers'])} layers), selected blade={blade_id}, rev={rev1}, "
                  f"hilt_core fill={orig_hilt_color} verified on desktop viewport at {sample_point} -> {presented1['pixel']['hex']}")

            # Locate blade tip anchor and start dragging with Path tool while holding pointer DOWN.
            blade_paths_before = mcp.call_tool("read_paths", {"documentId": doc_id, "revision": rev1, "layerIds": [blade_id]})
            tip_before = min(blade_paths_before[0]["anchors"], key=lambda a: a["position"][1])
            tip_id = tip_before["id"]
            tx, ty = tip_before["position"]
            drag_target = [tx + 28.0, ty - 24.0]

            desktop_ipc.call_ok("desktop_activate_tool", {"tool": "path"})
            desktop_ipc.call_ok("desktop_pointer_step", {"action": "move", "position": [tx, ty], "leftPressed": False})
            desktop_ipc.call_ok("desktop_pointer_step", {"action": "down", "position": [tx, ty], "leftPressed": True})
            drag_mid = desktop_ipc.call_ok("desktop_pointer_step", {"action": "move", "position": drag_target, "leftPressed": True})
            assert drag_mid["transactionStatus"] != "Finished", f"Expected active drag transaction, got: {drag_mid}"
            hist_during_drag = desktop_ipc.call_ok("desktop_history_status")
            print(f"[Step 1] Path-tool drag active on blade tip {tip_id}: txStatus={drag_mid['transactionStatus']}, historyLen={hist_during_drag['historyLen']}")

            # --- STEP 2 ---
            # 2a. Send edit_layers over IPC during the active drag -> expect Busy.
            animation_edits = {
                "propose_inbetween": BETWEEN,
                "edit_timeline": {"operations": [REDRAW]},
                "edit_symbols": {"operation": {"op": "createDefinition", "layerId": blade_id}},
            }
            for tool, edit in animation_edits.items():
                mcp.call_tool(tool, {**version(doc1), **edit, "requestId": f"busy-{tool}"}, expect_error="Busy")
            busy_text = mcp.call_tool(
                "edit_layers",
                {
                    "documentId": doc_id,
                    "revision": rev1,
                    "requestId": "ipc-accept-busy-1",
                    "edits": [{"layerId": hilt_core_id, "fill": TARGET_COLOR}],
                },
                expect_error="Busy",
            )
            hist_after_busy = desktop_ipc.call_ok("desktop_history_status")
            assert hist_after_busy["historyLen"] == hist_during_drag["historyLen"], (hist_during_drag, hist_after_busy)
            print(f"[Step 2a] Active-drag edit rejected as expected: {busy_text}")

            # 2b. Release pointer to commit the drag, then send edit_layers with original revision -> expect StaleDocument.
            desktop_ipc.call_ok("desktop_pointer_step", {"action": "up", "position": drag_target, "leftPressed": False})
            doc_after_drag = wait_geometry_settled(mcp)
            rev_after_drag = doc_after_drag["revision"]
            assert rev_after_drag != rev1, "Dragging blade tip did not advance document revision"
            hist_after_drag = desktop_ipc.call_ok("desktop_history_status")
            assert hist_after_drag["transactionStatus"] == "Finished", hist_after_drag
            for tool, edit in animation_edits.items():
                mcp.call_tool(tool, {**version(doc1), **edit, "requestId": f"stale-{tool}"}, expect_error="StaleDocument")
            print("[Step 2] All three animation writers rejected active drag (Busy) and old revision (StaleDocument)")

            stale_text = mcp.call_tool(
                "edit_layers",
                {
                    "documentId": doc_id,
                    "revision": rev1,
                    "requestId": "ipc-accept-stale-1",
                    "edits": [{"layerId": hilt_core_id, "fill": TARGET_COLOR}],
                },
                expect_error="StaleDocument",
            )
            hist_after_stale = desktop_ipc.call_ok("desktop_history_status")
            assert hist_after_stale["historyLen"] == hist_after_drag["historyLen"], (
                "Rejected StaleDocument request should add 0 undo steps",
                hist_after_drag,
                hist_after_stale,
            )
            doc_check_intact = wait_geometry_settled(mcp)
            assert find_layer(doc_check_intact, "hilt_core")["fill"] == orig_hilt_fill, "Rejected requests altered hilt_core fill"
            print(f"[Step 2b] Post-drag stale edit rejected as expected: {stale_text} (historyLen={hist_after_stale['historyLen']}, fill intact)")

            # --- STEP 3 ---
            # Read new revision & selection, wait for geometryPending=false, record moved tip via read_paths.
            assert doc_check_intact["geometryPending"] is False
            assert doc_check_intact["selectedLayerIds"] == [blade_id], doc_check_intact["selectedLayerIds"]
            blade_paths_after_drag = mcp.call_tool(
                "read_paths",
                {"documentId": doc_id, "revision": rev_after_drag, "layerIds": [blade_id]},
            )
            tip_after_drag = next(a for a in blade_paths_after_drag[0]["anchors"] if a["id"] == tip_id)
            dx = abs(tip_after_drag["position"][0] - tx)
            dy = abs(tip_after_drag["position"][1] - ty)
            assert dx > 10.0 or dy > 10.0, f"Blade tip did not move enough: before={tip_before['position']} after={tip_after_drag['position']}"

            # Apply color change with new revision and fresh requestId.
            recolor_payload = {
                "documentId": doc_id,
                "revision": rev_after_drag,
                "requestId": "ipc-accept-recolor-1",
                "edits": [{"layerId": hilt_core_id, "fill": TARGET_COLOR}],
            }
            recolor_out = mcp.call_tool("edit_layers", recolor_payload)
            assert recolor_out["replayed"] is False, recolor_out
            assert recolor_out["geometryPending"] is False, recolor_out
            rev_after_recolor = recolor_out["revision"]
            assert rev_after_recolor != rev_after_drag, recolor_out

            # Wait for desktop window to present that revision and verify unobstructed hilt_core pixel.
            presented_recolor = desktop_ipc.call_ok(
                "desktop_wait_presented",
                {"revision": rev_after_recolor, "requireFreshFrame": True, "sampleDocumentPoint": sample_point},
            )
            assert rgb_close(presented_recolor["pixel"]["rgba"], TARGET_RGB), (
                f"Expected presented desktop pixel near {TARGET_COLOR}, got {presented_recolor['pixel']}"
            )
            # Verify desktop presented pixel agrees with MCP export_png at the same document point.
            exported_recolor_rgba = export_png_pixel_at(mcp, sample_point)
            assert rgb_close(exported_recolor_rgba, TARGET_RGB, tol=8), (
                f"Expected export_png pixel near {TARGET_COLOR}, got {exported_recolor_rgba}"
            )

            # Verify tip position and selectedLayerIds still match post-drag snapshot.
            doc_after_recolor = wait_geometry_settled(mcp)
            assert doc_after_recolor["selectedLayerIds"] == [blade_id], doc_after_recolor["selectedLayerIds"]
            blade_paths_after_recolor = mcp.call_tool(
                "read_paths",
                {"documentId": doc_id, "revision": rev_after_recolor, "layerIds": [blade_id]},
            )
            tip_after_recolor = next(a for a in blade_paths_after_recolor[0]["anchors"] if a["id"] == tip_id)
            assert tip_after_recolor["position"] == tip_after_drag["position"], (tip_after_drag, tip_after_recolor)
            print(
                f"[Step 3] Recolored hilt_core -> {TARGET_COLOR} (rev={rev_after_recolor}); "
                f"desktop viewport presented pixel={presented_recolor['pixel']['hex']}, "
                f"blade tip preserved at {tip_after_recolor['position']}, selection preserved={[blade_id]}"
            )

            # --- STEP 4 ---
            # 4a. Replay successful request with original requestId -> replayed: true.
            replay_out = mcp.call_tool("edit_layers", recolor_payload)
            assert replay_out["replayed"] is True, replay_out
            assert replay_out["revision"] == rev_after_recolor, replay_out

            # 4b. Perform one undo in the desktop editor -> restores post-drag picture and revision.
            desktop_ipc.call_ok("undo")
            doc_after_undo = wait_geometry_settled(mcp)
            assert doc_after_undo["revision"] == rev_after_drag, (doc_after_undo["revision"], rev_after_drag)
            assert find_layer(doc_after_undo, "hilt_core")["fill"] == orig_hilt_fill
            presented_undo = desktop_ipc.call_ok(
                "desktop_wait_presented",
                {"revision": rev_after_drag, "requireFreshFrame": True, "sampleDocumentPoint": sample_point},
            )
            assert rgb_close(presented_undo["pixel"]["rgba"], orig_hilt_rgb, tol=8), (
                f"Expected desktop undo to restore {orig_hilt_color}, got {presented_undo['pixel']}"
            )

            # 4c. Redo through MCP -> color change reappears in the same desktop window.
            doc_after_redo = mcp.call_tool("redo")
            assert doc_after_redo["revision"] == rev_after_recolor, (doc_after_redo["revision"], rev_after_recolor)
            assert find_layer(doc_after_redo, "hilt_core")["fill"]["color"].lower() == TARGET_COLOR
            presented_redo = desktop_ipc.call_ok(
                "desktop_wait_presented",
                {"revision": rev_after_recolor, "requireFreshFrame": True, "sampleDocumentPoint": sample_point},
            )
            assert rgb_close(presented_redo["pixel"]["rgba"], TARGET_RGB), (
                f"Expected MCP redo to restore {TARGET_COLOR} on desktop viewport, got {presented_redo['pixel']}"
            )

            print(
                f"[Step 4] Replay (replayed=True), desktop undo ({presented_undo['pixel']['hex']}), "
                f"and MCP redo ({presented_redo['pixel']['hex']}) all verified!"
            )
            artifacts = output or tmp_dir
            artifacts.mkdir(parents=True, exist_ok=True)
            check_swing(mcp, desktop_ipc, artifacts)
            check_vector(mcp, artifacts)
            check_vector_topology_desktop(mcp, desktop_ipc, artifacts)
            check_workbench_wave3(mcp, desktop_ipc, artifacts)
            check_ai_svg_desktop(mcp, desktop_ipc)
        verify_locale_persists_after_restart(desktop_bin, fixture, tmp_dir)
        print(f"PASS: Desktop egui IPC + Wave 3 Chinese Workbench acceptance succeeded in {time.perf_counter() - t0:.2f}s")


def default_target_dir() -> Path:
    return Path(os.environ.get("CARGO_TARGET_DIR", "target"))


def main():
    repo_root = Path(__file__).resolve().parents[3]
    build = "cargo build --locked -p graphite-desktop -p graphite-mcp"
    parser = argparse.ArgumentParser(
        description="Run desktop egui IPC acceptance tests for graphite-mcp.",
        epilog=f"Build from the repository root with\n  {build}",
        formatter_class=argparse.RawDescriptionHelpFormatter,
    )
    parser.add_argument("--output", type=Path, help="Keep the comparison PNGs and G2DA assets here")
    parser.add_argument("--desktop-bin", type=Path, default=default_target_dir() / "debug" / executable("graphite"))
    parser.add_argument("--mcp-bin", type=Path, default=default_target_dir() / "debug" / executable("graphite-mcp"))
    parser.add_argument(
        "--fixture",
        type=Path,
        default=repo_root / "tools" / "graphite-mcp" / "examples" / "animation_sword_sample.graphite",
    )
    args = parser.parse_args()

    for label, path in [("desktop binary", args.desktop_bin), ("mcp binary", args.mcp_bin)]:
        if not path.exists():
            raise SystemExit(f"Missing {label}: {path}\nBuild both binaries with {build}")
    if not args.fixture.exists():
        raise SystemExit(f"Missing fixture: {args.fixture}")

    run_acceptance(args.desktop_bin, args.mcp_bin, args.fixture, args.output.resolve() if args.output else None)


if __name__ == "__main__":
    main()
