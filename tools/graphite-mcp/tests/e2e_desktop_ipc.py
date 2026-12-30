#!/usr/bin/env python3
"""Desktop egui IPC acceptance test for AOJIAO-10.

Implements the 4-step acceptance test specified in `tools/graphite-mcp/README.md#desktop-ipc-acceptance-tests`
against a live `graphite` (egui) desktop editor process and `graphite-mcp --connect`:

1. Launch `graphite` (egui) with `--mcp-ipc` and open `animation_sword_sample.graphite` (18 layers).
   Verify socket permissions (`0600`), discovery file `{ pid, socketPath, token }`, and bearer-token auth.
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
"""

import argparse
import json
import os
import socket
import stat
import subprocess
import sys
import time
from pathlib import Path
from tempfile import TemporaryDirectory


TARGET_COLOR = "#ff3366"
TARGET_RGB = (0xFF, 0x33, 0x66)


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


class RawDesktopIpcClient:
    """Direct Unix-socket client to the desktop `--mcp-ipc` listener for desktop-side interactions."""

    def __init__(self, socket_path: Path, token: str | None):
        self.socket_path = socket_path
        self.token = token
        self.sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.sock.settimeout(30.0)
        self.sock.connect(str(socket_path))
        self.rfile = self.sock.makefile("r", encoding="utf-8")
        self.wfile = self.sock.makefile("w", encoding="utf-8")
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


def wait_for_discovery(discovery_path: Path, desktop_proc: subprocess.Popen, timeout_s: float = 45.0) -> dict:
    deadline = time.monotonic() + timeout_s
    while time.monotonic() < deadline:
        if desktop_proc.poll() is not None:
            stderr = desktop_proc.stderr.read() if desktop_proc.stderr else ""
            stdout = desktop_proc.stdout.read() if desktop_proc.stdout else ""
            raise RuntimeError(
                f"graphite desktop exited prematurely with code {desktop_proc.returncode}.\n"
                f"stdout:\n{stdout}\nstderr:\n{stderr}"
            )
        if discovery_path.exists():
            try:
                data = json.loads(discovery_path.read_text(encoding="utf-8"))
                sock_path = Path(data["socketPath"])
                if sock_path.exists():
                    return data
            except Exception:
                pass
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


def find_layer(snapshot: dict, name: str) -> dict:
    for layer in snapshot["layers"]:
        if layer["name"] == name:
            return layer
    raise KeyError(f"Layer '{name}' not found in document")


def run_acceptance(desktop_bin: Path, mcp_bin: Path, fixture: Path):
    t0 = time.perf_counter()
    with TemporaryDirectory(prefix="graphite-desktop-ipc-") as tmp:
        tmp_dir = Path(tmp)
        sock_path = tmp_dir / "graphite-desktop.sock"
        discovery_path = tmp_dir / "graphite-desktop.json"

        desktop_proc = subprocess.Popen(
            [
                str(desktop_bin),
                "--no-single-instance",
                "--mcp-ipc",
                str(sock_path),
                "--mcp-ipc-discovery",
                str(discovery_path),
                str(fixture),
            ],
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            encoding="utf-8",
        )

        mcp: McpStdioClient | None = None
        desktop_ipc: RawDesktopIpcClient | None = None
        try:
            # --- Discovery, socket permissions & bearer-token auth check ---
            discovery = wait_for_discovery(discovery_path, desktop_proc)
            assert discovery["pid"] == desktop_proc.pid, discovery
            assert Path(discovery["socketPath"]) == sock_path, discovery
            token = discovery.get("token")
            assert isinstance(token, str) and len(token) >= 16, discovery

            sock_mode = stat.S_IMODE(os.stat(sock_path).st_mode)
            assert sock_mode == 0o600, f"Expected 0600 permissions on {sock_path}, got {oct(sock_mode)}"

            # Unauthorized request must be rejected.
            desktop_ipc = RawDesktopIpcClient(sock_path, token)
            unauth = desktop_ipc.call("read_document", {}, token_override="wrong-token")
            assert unauth["ok"] is False and unauth["error"]["code"] == "Unauthorized", unauth

            # Connect standard stdio MCP server to the running desktop instance via discovery JSON.
            mcp = McpStdioClient(mcp_bin, discovery_path)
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

            elapsed = time.perf_counter() - t0
            print(
                f"[Step 4] Replay (replayed=True), desktop undo ({presented_undo['pixel']['hex']}), "
                f"and MCP redo ({presented_redo['pixel']['hex']}) all verified!"
            )
            print(f"PASS: Desktop egui IPC 4-step acceptance test succeeded in {elapsed:.2f}s")
        finally:
            if mcp is not None:
                try:
                    mcp.close()
                except Exception as exc:
                    print(f"Warning closing graphite-mcp: {exc}", file=sys.stderr)
            if desktop_ipc is not None:
                desktop_ipc.close()
            desktop_proc.terminate()
            try:
                desktop_proc.wait(timeout=10)
            except subprocess.TimeoutExpired:
                desktop_proc.kill()
                desktop_proc.wait(timeout=5)


def default_target_dir() -> Path:
    return Path(os.environ.get("CARGO_TARGET_DIR", "target"))


def main():
    repo_root = Path(__file__).resolve().parents[3]
    parser = argparse.ArgumentParser(description="Run 4-step desktop egui IPC acceptance test for graphite-mcp.")
    parser.add_argument("--desktop-bin", type=Path, default=default_target_dir() / "debug" / "graphite")
    parser.add_argument("--mcp-bin", type=Path, default=default_target_dir() / "debug" / "graphite-mcp")
    parser.add_argument(
        "--fixture",
        type=Path,
        default=repo_root / "tools" / "graphite-mcp" / "examples" / "animation_sword_sample.graphite",
    )
    args = parser.parse_args()

    for label, path in [("desktop binary", args.desktop_bin), ("mcp binary", args.mcp_bin), ("fixture", args.fixture)]:
        if not path.exists():
            raise SystemExit(f"Missing {label}: {path}")

    run_acceptance(args.desktop_bin, args.mcp_bin, args.fixture)


if __name__ == "__main__":
    main()
