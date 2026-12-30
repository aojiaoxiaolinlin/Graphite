#!/usr/bin/env python3
"""Reproducible MCP automation script & closed-loop verification for AOJIAO-7.

Drives the compiled `graphite-mcp` binary over standard stdio JSON-RPC 2.0 to
generate a standard animation-friendly layered `.graphite` sample containing:
  - `arm` group: `sleeve` (`sleeve_cuff`, `sleeve_cloth`, `forearm`) +
    independent hand-drawn replacement frame `smear`
  - `sword` group: linear-gradient `blade`, `blade_fuller`, boolean-sculpted
    `guard`, procedurally repeated `hilt_wrap` (`Repeat Array`), `hilt_core`,
    and `pommel`
  - `glow` group: semi-transparent `flame` + radial `glow_aura` (`Screen` blend)

During generation, the script verifies:
  1. Atomic multi-group creation via `apply_document_batch` (`clientId` / `$ref`)
  2. Multi-round incremental refinements:
     - Procedural `Repeat Array` parameter tuning (`Count` 5 -> 7, `Direction`)
     - Local `blade` tip anchor & bezier bevel refinement + `flame` gradient/opacity tuning
  3. `requestId` idempotency replay, stale `revision` conflict rejection, and
     artist selection preservation
  4. Single-step `undo` / `redo` byte-for-byte PNG equivalence
  5. Global + per-part cropped PNG exports with automated pixel quality checks
     (valid PNG IHDR, dimensions, non-empty alpha coverage, color diversity)
  6. `.graphite` save & reopen verification of all group/layer names, procedural
     parameters, gradients, opacity/blend modes, path anchors, and pixel identity
"""

import argparse
import base64
import json
import os
import struct
import zlib
from pathlib import Path
from subprocess import PIPE, Popen
from tempfile import TemporaryDirectory
from time import perf_counter


class McpClient:
    """Minimal stdlib-only stdio JSON-RPC 2.0 client for `graphite-mcp`."""

    def __init__(self, binary: Path):
        self.process = Popen(
            [str(binary)],
            stdin=PIPE,
            stdout=PIPE,
            stderr=PIPE,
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
            raise RuntimeError(f"MCP server closed stdout during {method}. stderr: {stderr}")
        reply = json.loads(line)
        assert reply.get("jsonrpc") == "2.0", reply
        assert reply.get("id") == req_id, reply
        return reply

    def call_tool(self, name: str, arguments=None, *, expect_error=None):
        reply = self.request("tools/call", {"name": name, "arguments": arguments or {}})
        assert "result" in reply, f"Expected tool result for {name}, got: {reply}"
        result = reply["result"]
        content = result.get("content", [])
        if expect_error is not None:
            assert result.get("isError") is True, (
                f"Expected tool error '{expect_error}' for {name}, got: {result}"
            )
            text = content[0]["text"] if content else ""
            assert expect_error in text, f"Expected '{expect_error}' in tool error, got: {text}"
            return text
        if result.get("isError"):
            text = content[0]["text"] if content else str(result)
            raise RuntimeError(f"Tool {name} failed: {text}")
        assert content and content[0]["type"] == "text", result
        parsed = json.loads(content[0]["text"])
        if isinstance(parsed, dict) and "geometryPending" in parsed:
            assert parsed["geometryPending"] is False, parsed
        return parsed, content


def version(snapshot):
    return {"documentId": snapshot["documentId"], "revision": snapshot["revision"]}


def _paeth_predictor(a: int, b: int, c: int) -> int:
    p = a + b - c
    pa = abs(p - a)
    pb = abs(p - b)
    pc = abs(p - c)
    if pa <= pb and pa <= pc:
        return a
    if pb <= pc:
        return b
    return c


def decode_png_rgba(png_bytes: bytes):
    """Decode an 8-bit non-interlaced RGB/RGBA PNG using only Python stdlib."""
    if png_bytes[:8] != b"\x89PNG\r\n\x1a\n":
        raise AssertionError("Invalid PNG signature")

    pos = 8
    width = height = bit_depth = color_type = interlace = None
    idat_chunks = []
    while pos < len(png_bytes):
        length = struct.unpack(">I", png_bytes[pos : pos + 4])[0]
        chunk_type = png_bytes[pos + 4 : pos + 8]
        data = png_bytes[pos + 8 : pos + 8 + length]
        pos += 12 + length
        if chunk_type == b"IHDR":
            width, height, bit_depth, color_type, _comp, _filt, interlace = struct.unpack(">IIBBBBB", data)
        elif chunk_type == b"IDAT":
            idat_chunks.append(data)
        elif chunk_type == b"IEND":
            break

    assert width and height and bit_depth == 8 and interlace == 0, (
        f"Unsupported PNG header: w={width}, h={height}, depth={bit_depth}, interlace={interlace}"
    )
    assert color_type in (2, 6), f"Unsupported PNG color type: {color_type}"
    bpp = 4 if color_type == 6 else 3
    stride = width * bpp

    raw = zlib.decompress(b"".join(idat_chunks))
    expected_len = height * (1 + stride)
    assert len(raw) == expected_len, f"Unexpected decompressed PNG size: {len(raw)} != {expected_len}"

    prev_row = bytearray(stride)
    rgba = bytearray(width * height * 4)
    in_off = 0
    out_off = 0

    for _y in range(height):
        filt = raw[in_off]
        in_off += 1
        row = bytearray(raw[in_off : in_off + stride])
        in_off += stride

        if filt == 0:
            pass
        elif filt == 1:
            for i in range(bpp, stride):
                row[i] = (row[i] + row[i - bpp]) & 0xFF
        elif filt == 2:
            for i in range(stride):
                row[i] = (row[i] + prev_row[i]) & 0xFF
        elif filt == 3:
            for i in range(stride):
                left = row[i - bpp] if i >= bpp else 0
                row[i] = (row[i] + ((left + prev_row[i]) >> 1)) & 0xFF
        elif filt == 4:
            for i in range(stride):
                a = row[i - bpp] if i >= bpp else 0
                b = prev_row[i]
                c = prev_row[i - bpp] if i >= bpp else 0
                row[i] = (row[i] + _paeth_predictor(a, b, c)) & 0xFF
        else:
            raise AssertionError(f"Unknown PNG filter type: {filt}")

        if bpp == 4:
            rgba[out_off : out_off + stride] = row
            out_off += stride
        else:
            for x in range(width):
                r, g, b = row[x * 3 : x * 3 + 3]
                rgba[out_off : out_off + 4] = bytes((r, g, b, 255))
                out_off += 4
        prev_row = row

    return width, height, bytes(rgba)


def inspect_png_quality(png_bytes: bytes, label: str, *, min_width=24, min_height=24, min_visible_ratio=0.05):
    """Validate rendered PNG dimensions, alpha coverage, and color diversity."""
    width, height, rgba = decode_png_rgba(png_bytes)
    assert width >= min_width and height >= min_height, (
        f"{label}: PNG too small ({width}x{height} < {min_width}x{min_height})"
    )
    total_pixels = width * height
    visible = 0
    quantized_colors = set()
    # Sample every pixel for small/medium images; step=2 for very large images
    step = 1 if total_pixels <= 400_000 else 2
    sampled = 0
    for idx in range(0, len(rgba), 4 * step):
        sampled += 1
        a = rgba[idx + 3]
        if a > 8:
            visible += 1
            quantized_colors.add((rgba[idx] >> 4, rgba[idx + 1] >> 4, rgba[idx + 2] >> 4))

    visible_ratio = visible / max(sampled, 1)
    assert visible_ratio >= min_visible_ratio, (
        f"{label}: visible pixel ratio too low ({visible_ratio:.4f} < {min_visible_ratio})"
    )
    assert len(quantized_colors) >= 4, (
        f"{label}: insufficient color diversity ({len(quantized_colors)} quantized colors)"
    )
    return {
        "width": width,
        "height": height,
        "bytes": len(png_bytes),
        "visibleRatio": round(visible_ratio, 4),
        "colorBuckets": len(quantized_colors),
    }


def export_and_verify(client: McpClient, out_path: Path, label: str, *, include_image=False, **kwargs):
    meta, content = client.call_tool(
        "export_png",
        {"path": str(out_path), "includeImage": include_image, **kwargs},
    )
    png_bytes = out_path.read_bytes()
    assert meta["width"] > 0 and meta["height"] > 0, (label, meta)
    assert meta["byteLength"] == len(png_bytes), (label, meta)
    if include_image:
        assert len(content) == 2 and content[1]["type"] == "image", (label, content)
        assert content[1]["mimeType"] == "image/png"
        assert base64.b64decode(content[1]["data"]) == png_bytes, f"{label}: inline base64 mismatch"
    metrics = inspect_png_quality(png_bytes, label)
    assert metrics["width"] == meta["width"] and metrics["height"] == meta["height"], (label, metrics, meta)
    return png_bytes, metrics


def run_animation_sample_pipeline(binary: Path, output: Path):
    output.mkdir(parents=True, exist_ok=True)
    client = McpClient(binary)
    t0 = perf_counter()

    try:
        # 0. Standard MCP handshake
        init_res = client.request(
            "initialize",
            {
                "protocolVersion": "2025-03-26",
                "capabilities": {},
                "clientInfo": {"name": "aojiao7-animation-sample-generator", "version": "1.0.0"},
            },
        )["result"]
        assert init_res["protocolVersion"] == "2025-03-26", init_res
        client.notify("notifications/initialized")
        assert client.request("ping")["result"] == {}

        # 1. Create blank canvas and build full animation-friendly layered scene atomically
        blank, _ = client.call_tool("new_document", {"name": "AnimationSwordSample"})
        assert blank["layers"] == []

        ink = {"color": "#161e36", "width": 4.5}
        thin_ink = {"color": "#161e36", "width": 2.5}

        draft_batch, _ = client.call_tool(
            "apply_document_batch",
            {
                **version(blank),
                "requestId": "aojiao7-draft-v1",
                "operations": [
                    {
                        "op": "createShapes",
                        "shapes": [
                            # --- glow group members (frontmost VFX) ---
                            {
                                "clientId": "flame",
                                "name": "flame",
                                "fill": {
                                    "gradientType": "linear",
                                    "start": [20, -185],
                                    "end": [12, -55],
                                    "stops": [
                                        {"position": 0.0, "color": "#fff8c2"},
                                        {"position": 0.45, "color": "#ff9e3d"},
                                        {"position": 1.0, "color": "#ff3b6b88"},
                                    ],
                                },
                                "opacity": 0.78,
                                "blendMode": "Screen",
                                "geometry": {
                                    "type": "path",
                                    "start": [16, -55],
                                    "closed": True,
                                    "segments": [
                                        {"type": "cubic", "control1": [56, -92], "control2": [76, -150], "to": [46, -198]},
                                        {"type": "cubic", "control1": [38, -162], "control2": [22, -148], "to": [10, -172]},
                                        {"type": "cubic", "control1": [-4, -135], "control2": [-6, -90], "to": [16, -55]},
                                    ],
                                },
                            },
                            {
                                "clientId": "glow_aura",
                                "name": "glow_aura",
                                "fill": {
                                    "gradientType": "radial",
                                    "start": [0, -102],
                                    "end": [64, -102],
                                    "stops": [
                                        {"position": 0.0, "color": "#ffffff"},
                                        {"position": 0.55, "color": "#6de2ff88"},
                                        {"position": 1.0, "color": "#1a7cff00"},
                                    ],
                                },
                                "opacity": 0.58,
                                "blendMode": "Screen",
                                "geometry": {"type": "ellipse", "center": [0, -102], "radii": [54, 128]},
                            },
                            # --- sword group members ---
                            # Note: `guard_notch` sits above `guard_body` so Boolean `subtract` (SubtractFront)
                            # carves the central diamond notch out of the golden crossguard body.
                            {
                                "clientId": "guard_notch",
                                "name": "guard_notch",
                                "fill": "#ffffff",
                                "geometry": {
                                    "type": "path",
                                    "start": [0, 44],
                                    "closed": True,
                                    "segments": [
                                        {"type": "line", "to": [12, 55]},
                                        {"type": "line", "to": [0, 66]},
                                        {"type": "line", "to": [-12, 55]},
                                    ],
                                },
                            },
                            {
                                "clientId": "guard_body",
                                "name": "guard_body",
                                "fill": {
                                    "gradientType": "linear",
                                    "start": [-96, 30],
                                    "end": [96, 68],
                                    "stops": [
                                        {"position": 0.0, "color": "#ffe28a"},
                                        {"position": 0.5, "color": "#e0a12d"},
                                        {"position": 1.0, "color": "#945f14"},
                                    ],
                                },
                                "stroke": ink,
                                "geometry": {
                                    "type": "path",
                                    "start": [-96, 32],
                                    "closed": True,
                                    "segments": [
                                        {"type": "cubic", "control1": [-48, 52], "control2": [48, 52], "to": [96, 32]},
                                        {"type": "line", "to": [82, 64]},
                                        {"type": "quadratic", "control": [0, 82], "to": [-82, 64]},
                                    ],
                                },
                            },
                            {
                                "clientId": "blade_fuller",
                                "name": "blade_fuller",
                                "fill": {
                                    "gradientType": "linear",
                                    "start": [0, -152],
                                    "end": [0, 26],
                                    "stops": [
                                        {"position": 0.0, "color": "#ffffff"},
                                        {"position": 1.0, "color": "#9fdbf0"},
                                    ],
                                },
                                "stroke": {"color": "#4f86a6", "width": 2.0},
                                "geometry": {
                                    "type": "path",
                                    "start": [0, -152],
                                    "closed": True,
                                    "segments": [
                                        {"type": "line", "to": [8, -108]},
                                        {"type": "line", "to": [6, 26]},
                                        {"type": "line", "to": [-6, 26]},
                                        {"type": "line", "to": [-8, -108]},
                                    ],
                                },
                            },
                            {
                                "clientId": "blade",
                                "name": "blade",
                                "fill": {
                                    "gradientType": "linear",
                                    "start": [0, -216],
                                    "end": [0, 40],
                                    "stops": [
                                        {"position": 0.0, "color": "#f4fcff"},
                                        {"position": 0.52, "color": "#8ad0ef"},
                                        {"position": 1.0, "color": "#2f5a88"},
                                    ],
                                },
                                "stroke": ink,
                                "geometry": {
                                    "type": "path",
                                    "start": [0, -216],
                                    "closed": True,
                                    "segments": [
                                        {"type": "line", "to": [36, -132]},
                                        {"type": "line", "to": [26, 40]},
                                        {"type": "line", "to": [-26, 40]},
                                        {"type": "line", "to": [-36, -132]},
                                    ],
                                },
                            },
                            {
                                "clientId": "hilt_wrap",
                                "name": "hilt_wrap",
                                "fill": "#e4b84c",
                                "stroke": thin_ink,
                                "geometry": {"type": "rectangle", "center": [0, 74], "size": [40, 12]},
                            },
                            {
                                "clientId": "hilt_core",
                                "name": "hilt_core",
                                "fill": "#3c2e68",
                                "stroke": ink,
                                "geometry": {"type": "rectangle", "center": [0, 126], "size": [34, 134]},
                            },
                            {
                                "clientId": "pommel",
                                "name": "pommel",
                                "fill": {
                                    "gradientType": "radial",
                                    "start": [-6, 204],
                                    "end": [20, 224],
                                    "stops": [
                                        {"position": 0.0, "color": "#ffe89c"},
                                        {"position": 1.0, "color": "#b87a1c"},
                                    ],
                                },
                                "stroke": ink,
                                "geometry": {"type": "circle", "center": [0, 212], "radius": 24},
                            },
                            # --- arm group members (hand-drawn smear + sleeve sub-group) ---
                            {
                                "clientId": "smear",
                                "name": "smear",
                                "fill": {
                                    "gradientType": "linear",
                                    "start": [-120, -190],
                                    "end": [175, 40],
                                    "stops": [
                                        {"position": 0.0, "color": "#d8f8ff44"},
                                        {"position": 0.55, "color": "#8be8ffdd"},
                                        {"position": 1.0, "color": "#3898ff55"},
                                    ],
                                },
                                "opacity": 0.52,
                                "blendMode": "Screen",
                                "geometry": {
                                    "type": "path",
                                    "start": [-120, -192],
                                    "closed": True,
                                    "segments": [
                                        {"type": "cubic", "control1": [-10, -252], "control2": [145, -195], "to": [178, 36]},
                                        {"type": "cubic", "control1": [132, -88], "control2": [52, -162], "to": [-120, -192]},
                                    ],
                                },
                            },
                            {
                                "clientId": "sleeve_cuff",
                                "name": "sleeve_cuff",
                                "fill": {
                                    "gradientType": "linear",
                                    "start": [-78, 84],
                                    "end": [-44, 174],
                                    "stops": [
                                        {"position": 0.0, "color": "#f5cb69"},
                                        {"position": 1.0, "color": "#b67c22"},
                                    ],
                                },
                                "stroke": ink,
                                "geometry": {
                                    "type": "path",
                                    "start": [-76, 84],
                                    "closed": True,
                                    "segments": [
                                        {"type": "line", "to": [-46, 90]},
                                        {"type": "line", "to": [-46, 168]},
                                        {"type": "line", "to": [-76, 176]},
                                    ],
                                },
                            },
                            {
                                "clientId": "sleeve_cloth",
                                "name": "sleeve_cloth",
                                "fill": {
                                    "gradientType": "linear",
                                    "start": [-255, 86],
                                    "end": [-76, 174],
                                    "stops": [
                                        {"position": 0.0, "color": "#455a94"},
                                        {"position": 1.0, "color": "#202b4f"},
                                    ],
                                },
                                "stroke": ink,
                                "geometry": {
                                    "type": "path",
                                    "start": [-255, 92],
                                    "closed": True,
                                    "segments": [
                                        {"type": "cubic", "control1": [-190, 82], "control2": [-130, 82], "to": [-74, 84]},
                                        {"type": "line", "to": [-74, 176]},
                                        {"type": "cubic", "control1": [-130, 176], "control2": [-195, 172], "to": [-255, 160]},
                                    ],
                                },
                            },
                            {
                                "clientId": "forearm",
                                "name": "forearm",
                                "fill": "#8a5a44",
                                "stroke": ink,
                                "geometry": {
                                    "type": "path",
                                    "start": [-48, 98],
                                    "closed": True,
                                    "segments": [
                                        {"type": "line", "to": [18, 100]},
                                        {"type": "quadratic", "control": [28, 128], "to": [18, 156]},
                                        {"type": "line", "to": [-48, 158]},
                                    ],
                                },
                            },
                        ],
                    },
                    {
                        "op": "addProceduralModifier",
                        "layerId": "$hilt_wrap",
                        "modifier": {
                            "type": "repeatArray",
                            "spacing": [0, 24],
                            "angle": 0,
                            "count": 5,
                        },
                    },
                    {
                        "op": "booleanLayers",
                        "clientId": "guard",
                        "layerIds": ["$guard_body", "$guard_notch"],
                        "operation": "subtract",
                        "name": "guard",
                    },
                    {
                        "op": "groupLayers",
                        "clientId": "glow",
                        "name": "glow",
                        "layerIds": ["$flame", "$glow_aura"],
                    },
                    {
                        "op": "groupLayers",
                        "clientId": "sword",
                        "name": "sword",
                        "layerIds": ["$guard", "$blade_fuller", "$blade", "$hilt_wrap", "$hilt_core", "$pommel"],
                    },
                    {
                        "op": "groupLayers",
                        "clientId": "sleeve",
                        "name": "sleeve",
                        "layerIds": ["$sleeve_cuff", "$sleeve_cloth", "$forearm"],
                    },
                    {
                        "op": "groupLayers",
                        "clientId": "arm",
                        "name": "arm",
                        "layerIds": ["$smear", "$sleeve"],
                    },
                ],
            },
        )
        assert draft_batch["replayed"] is False
        refs = draft_batch["refs"]
        flame_id = refs["flame"]
        blade_id = refs["blade"]
        hilt_wrap_id = refs["hilt_wrap"]
        guard_id = refs["guard"]
        glow_group_id = refs["glow"]
        sword_group_id = refs["sword"]
        sleeve_group_id = refs["sleeve"]
        arm_group_id = refs["arm"]
        smear_id = refs["smear"]

        # Idempotent replay of the exact creation batch must not duplicate anything
        draft_replay, _ = client.call_tool(
            "apply_document_batch",
            {
                **version(blank),
                "requestId": "aojiao7-draft-v1",
                "operations": [{"op": "createShapes", "shapes": [{"name": "unused", "geometry": {"type": "circle", "center": [0, 0], "radius": 1}}]}],
            },
        )
        assert draft_replay["replayed"] is True
        assert draft_replay["revision"] == draft_batch["revision"]

        # Simulate artist selecting `sleeve` to verify subsequent AI edits preserve selection
        client.call_tool("select_layers", {"layerIds": [sleeve_group_id]})
        doc_v1, _ = client.call_tool("read_document")
        assert doc_v1["selectedLayerIds"] == [sleeve_group_id]

        png_draft, draft_metrics = export_and_verify(
            client, output / "01_initial_draft.png", "01_initial_draft", include_image=True
        )

        # 2. Incremental Round 1: Tune procedural RepeatArray count (5 -> 7) and spacing/direction
        wrap_params_v1, _ = client.call_tool(
            "read_layer_parameters", {**version(doc_v1), "layerIds": [hilt_wrap_id]}
        )
        repeat_node_v1 = next(
            n for n in wrap_params_v1[0]["nodes"]
            if "repeat" in n["reference"].lower() or n["name"] == "Repeat Array"
        )
        assert next(p for p in repeat_node_v1["parameters"] if p["name"].lower() == "count")["value"] == 5
        assert next(p for p in repeat_node_v1["parameters"] if p["name"].lower() == "direction")["value"] == [0.0, 96.0]

        tune_wraps_payload = {
            **version(doc_v1),
            "requestId": "aojiao7-tune-wraps-1",
            "edits": [
                {
                    "layerId": hilt_wrap_id,
                    "node": "Repeat Array",
                    "parameters": [
                        {"name": "Count", "value": 7},
                        {"name": "Direction", "value": [0.0, 108.0]},
                    ],
                }
            ],
        }
        wraps_out, _ = client.call_tool("edit_layer_parameters", tune_wraps_payload)
        assert wraps_out["replayed"] is False

        # Replay check for edit_layer_parameters
        wraps_replay, _ = client.call_tool("edit_layer_parameters", tune_wraps_payload)
        assert wraps_replay["replayed"] is True
        assert wraps_replay["revision"] == wraps_out["revision"]

        # Stale revision protection: attempting to write with doc_v1's old revision must fail
        client.call_tool(
            "edit_layers",
            {
                **version(doc_v1),
                "edits": [{"layerId": flame_id, "opacity": 0.2}],
            },
            expect_error="Document changed",
        )

        doc_v2, _ = client.call_tool("read_document")
        assert doc_v2["selectedLayerIds"] == [sleeve_group_id]
        png_wraps, wraps_metrics = export_and_verify(client, output / "02_wraps_tuned.png", "02_wraps_tuned")
        assert png_wraps != png_draft, "Tuning Repeat Array wraps must visibly change rendered PNG"

        # 3. Incremental Round 2: Refine blade tip anchor + bevel curves, tune flame gradient & opacity
        blade_paths_v2, _ = client.call_tool("read_paths", {**version(doc_v2), "layerIds": [blade_id]})
        blade_path = blade_paths_v2[0]
        tip = min(blade_path["anchors"], key=lambda a: a["position"][1])
        left_seg = next(s for s in blade_path["segments"] if s["endId"] == tip["id"])
        right_seg = next(s for s in blade_path["segments"] if s["startId"] == tip["id"])
        tx, ty = tip["position"]

        refine_payload = {
            **version(doc_v2),
            "requestId": "aojiao7-refine-blade-and-flame-1",
            "edits": [
                {
                    "layerId": blade_id,
                    "anchors": [{"id": tip["id"], "position": [tx, ty - 36]}],
                    "segments": [
                        {"id": left_seg["id"], "controls": [[tx - 40, ty + 34], [tx - 15, ty - 14]]},
                        {"id": right_seg["id"], "controls": [[tx + 15, ty - 14], [tx + 40, ty + 34]]},
                    ],
                },
                {
                    "layerId": flame_id,
                    "opacity": 0.88,
                    "fill": {
                        "gradientType": "linear",
                        "start": [26, -210],
                        "end": [12, -55],
                        "stops": [
                            {"position": 0.0, "color": "#ffffff"},
                            {"position": 0.35, "color": "#ffcf4d"},
                            {"position": 0.78, "color": "#ff5e3a"},
                            {"position": 1.0, "color": "#d61a6c77"},
                        ],
                    },
                },
            ],
        }
        refine_out, _ = client.call_tool("edit_layers", refine_payload)
        assert refine_out["replayed"] is False

        # Replay check for edit_layers
        refine_replay, _ = client.call_tool("edit_layers", refine_payload)
        assert refine_replay["replayed"] is True
        assert refine_replay["revision"] == refine_out["revision"]

        doc_final, _ = client.call_tool("read_document")
        assert doc_final["selectedLayerIds"] == [sleeve_group_id]
        blade_paths_final, _ = client.call_tool("read_paths", {**version(doc_final), "layerIds": [blade_id]})

        png_final, final_metrics = export_and_verify(
            client, output / "03_refined_final.png", "03_refined_final", include_image=True
        )
        assert png_final != png_wraps, "Blade tip & flame refinement must visibly change rendered PNG"

        # 4. Single-step undo & redo byte-for-byte PNG consistency
        client.call_tool("undo")
        png_undo, _ = export_and_verify(client, output / "03b_after_undo.png", "03b_after_undo")
        assert png_undo == png_wraps, "Single-step undo must restore exact pre-refinement pixels"

        client.call_tool("redo")
        png_redo, _ = export_and_verify(client, output / "03c_after_redo.png", "03c_after_redo")
        assert png_redo == png_final, "Single-step redo must restore exact refined pixels"

        # 5. Export per-part cropped PNG previews and validate quality
        part_exports = {}
        for part_name, layer_id, min_w, min_h in [
            ("arm", arm_group_id, 200, 200),
            ("sleeve", sleeve_group_id, 200, 80),
            ("smear", smear_id, 200, 180),
            ("sword", sword_group_id, 180, 400),
            ("glow", glow_group_id, 100, 200),
            ("hilt_wrap", hilt_wrap_id, 40, 100),
        ]:
            part_path = output / f"part_{part_name}.png"
            _, part_metrics = export_and_verify(
                client,
                part_path,
                f"part_{part_name}",
                layerIds=[layer_id],
                padding=16,
            )
            assert part_metrics["width"] >= min_w and part_metrics["height"] >= min_h, (
                f"part_{part_name} unexpected bounds: {part_metrics} < {min_w}x{min_h}"
            )
            part_exports[part_name] = {"file": part_path.name, **part_metrics}

        # 6. Save .graphite project, reopen it, and verify complete structural & visual fidelity
        project_path = output / "animation_sword_sample.graphite"
        save_out, _ = client.call_tool("save_document", {"path": str(project_path)})
        assert save_out["byteLength"] > 0 and project_path.exists()

        reopened, _ = client.call_tool("open_document", {"path": str(project_path)})

        # Verify layer tree structure (names, kinds, depths)
        expected_tree = [(l["name"], l["kind"], l["depth"]) for l in doc_final["layers"]]
        reopened_tree = [(l["name"], l["kind"], l["depth"]) for l in reopened["layers"]]
        assert reopened_tree == expected_tree, (reopened_tree, expected_tree)

        reopened_by_name = {l["name"]: l for l in reopened["layers"]}
        required_names = {
            "glow",
            "flame",
            "glow_aura",
            "sword",
            "guard",
            "blade_fuller",
            "blade",
            "hilt_wrap",
            "hilt_core",
            "pommel",
            "arm",
            "smear",
            "sleeve",
            "sleeve_cuff",
            "sleeve_cloth",
            "forearm",
        }
        assert required_names.issubset(reopened_by_name.keys()), (
            f"Missing layers after reopen: {required_names - set(reopened_by_name.keys())}"
        )

        # Verify parent-child hierarchy matches contract
        assert reopened_by_name["flame"]["parentId"] == reopened_by_name["glow"]["id"]
        assert reopened_by_name["glow_aura"]["parentId"] == reopened_by_name["glow"]["id"]
        assert reopened_by_name["guard"]["parentId"] == reopened_by_name["sword"]["id"]
        assert reopened_by_name["blade"]["parentId"] == reopened_by_name["sword"]["id"]
        assert reopened_by_name["hilt_wrap"]["parentId"] == reopened_by_name["sword"]["id"]
        assert reopened_by_name["smear"]["parentId"] == reopened_by_name["arm"]["id"]
        assert reopened_by_name["sleeve"]["parentId"] == reopened_by_name["arm"]["id"]
        assert reopened_by_name["sleeve_cloth"]["parentId"] == reopened_by_name["sleeve"]["id"]

        # Verify gradients, opacity, and blend modes survived save/reopen
        reopened_flame = reopened_by_name["flame"]
        assert reopened_flame["fill"]["kind"] == "gradient"
        assert reopened_flame["fill"]["gradientType"] == "linear"
        assert len(reopened_flame["fill"]["stops"]) == 4
        assert abs(reopened_flame["opacity"] - 0.88) < 1e-6
        assert reopened_flame["blendMode"] == "Screen"

        reopened_aura = reopened_by_name["glow_aura"]
        assert reopened_aura["fill"]["gradientType"] == "radial"
        assert reopened_aura["blendMode"] == "Screen"

        reopened_blade = reopened_by_name["blade"]
        assert reopened_blade["fill"]["kind"] == "gradient"
        assert reopened_blade["fill"]["gradientType"] == "linear"

        # Verify procedural RepeatArray parameters remain intact & editable after reopen
        reopened_wrap_id = reopened_by_name["hilt_wrap"]["id"]
        reopened_wrap_params, _ = client.call_tool(
            "read_layer_parameters", {**version(reopened), "layerIds": [reopened_wrap_id]}
        )
        reopened_repeat = next(
            n for n in reopened_wrap_params[0]["nodes"]
            if "repeat" in n["reference"].lower() or n["name"] == "Repeat Array"
        )
        assert next(p for p in reopened_repeat["parameters"] if p["name"].lower() == "count")["value"] == 7
        assert next(p for p in reopened_repeat["parameters"] if p["name"].lower() == "direction")["value"] == [0.0, 108.0]

        # Verify refined blade path anchors & segments survived save/reopen exactly
        reopened_blade_paths, _ = client.call_tool(
            "read_paths", {**version(reopened), "layerIds": [reopened_blade["id"]]}
        )
        assert reopened_blade_paths[0]["anchors"] == blade_paths_final[0]["anchors"]
        assert reopened_blade_paths[0]["segments"] == blade_paths_final[0]["segments"]

        # Verify reopened full PNG is byte-for-byte identical to saved final PNG
        png_reopened, reopened_metrics = export_and_verify(
            client, output / "04_reopened_final.png", "04_reopened_final"
        )
        assert png_reopened == png_final, "Reopened .graphite PNG must match saved state byte-for-byte"

        elapsed = perf_counter() - t0
        manifest = {
            "projectFile": project_path.name,
            "projectBytes": save_out["byteLength"],
            "elapsedSeconds": round(elapsed, 3),
            "layerCount": len(reopened["layers"]),
            "layerTree": [
                {"name": l["name"], "kind": l["kind"], "depth": l["depth"]}
                for l in reopened["layers"]
            ],
            "globalExports": {
                "initialDraft": {"file": "01_initial_draft.png", **draft_metrics},
                "wrapsTuned": {"file": "02_wraps_tuned.png", **wraps_metrics},
                "refinedFinal": {"file": "03_refined_final.png", **final_metrics},
                "reopenedFinal": {"file": "04_reopened_final.png", **reopened_metrics},
            },
            "partExports": part_exports,
        }
        (output / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")

        print(
            f"PASS: animation sample generated & verified in {elapsed:.2f}s "
            f"(layers={len(reopened['layers'])}, "
            f"final={final_metrics['width']}x{final_metrics['height']}, "
            f"project={save_out['byteLength']} bytes)"
        )
        return manifest
    finally:
        client.close()


def default_binary() -> Path:
    target_dir = Path(os.environ.get("CARGO_TARGET_DIR", "target"))
    return target_dir / "debug" / "graphite-mcp"


def main():
    parser = argparse.ArgumentParser(
        description="Generate and verify the standard animation-friendly layered .graphite sample via graphite-mcp."
    )
    parser.add_argument("--binary", type=Path, default=default_binary())
    parser.add_argument(
        "--output",
        type=Path,
        help="Directory to write animation_sword_sample.graphite, PNG previews, and manifest.json",
    )
    args = parser.parse_args()

    if not args.binary.exists():
        raise SystemExit(
            f"MCP binary not found at {args.binary}. Build it first with:\n"
            "  CARGO_TARGET_DIR=/home/linlin/.cache/graphite-target "
            "CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_DEV_OPT_LEVEL=0 "
            "cargo build --locked -j 4 -p graphite-mcp"
        )

    if args.output:
        run_animation_sample_pipeline(args.binary, args.output)
    else:
        with TemporaryDirectory(prefix="graphite-animation-sample-") as tmp:
            run_animation_sample_pipeline(args.binary, Path(tmp))


if __name__ == "__main__":
    main()
