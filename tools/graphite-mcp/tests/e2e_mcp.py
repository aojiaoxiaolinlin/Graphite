"""End-to-end MCP client test driving the compiled `graphite-mcp` binary over stdio JSON-RPC 2.0.

Covers:
1. Standard MCP handshake: initialize -> notifications/initialized -> ping -> tools/list
2. Blank canvas -> multi-layer vector sword created atomically via apply_document_batch (clientId/$ref)
3. PNG preview export (file + inline MCP image content base64 match, plus local layer-cropped export)
   and non-intrusive document tree / bounds inspection
4. Simulated artist path-tool anchor drag -> stale revision rejection (isError: true)
5. Re-read latest version -> single-call multi-layer AI refinement preserving artist edit & selection
   + requestId idempotency replay check
6. Single-step undo (byte-for-byte PNG match with post-drag state), redo (byte-for-byte PNG match with
   AI-refined state), and .graphite save/reopen structure, path & pixel consistency
"""

import argparse
import base64
import json
import os
from pathlib import Path
from subprocess import PIPE, Popen
from tempfile import TemporaryDirectory
from time import perf_counter


class McpClient:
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
            assert result.get("isError") is True, f"Expected tool error '{expect_error}' for {name}, got: {result}"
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


def run_e2e(binary: Path, output: Path):
    output.mkdir(parents=True, exist_ok=True)
    client = McpClient(binary)
    t0 = perf_counter()
    try:
        # 0. MCP Protocol Handshake & Discovery
        init_reply = client.request(
            "initialize",
            {
                "protocolVersion": "2025-03-26",
                "capabilities": {},
                "clientInfo": {"name": "graphite-mcp-e2e", "version": "1.0.0"},
            },
        )
        init_res = init_reply["result"]
        assert init_res["protocolVersion"] == "2025-03-26", init_res
        assert init_res["serverInfo"]["name"] == "graphite-mcp", init_res
        assert "tools" in init_res["capabilities"], init_res

        # Notification must not emit a response.
        client.notify("notifications/initialized")

        ping_reply = client.request("ping")
        assert ping_reply["result"] == {}, ping_reply

        tools_reply = client.request("tools/list")
        tool_names = {tool["name"] for tool in tools_reply["result"]["tools"]}
        required_tools = {
            "new_document",
            "open_document",
            "save_document",
            "read_document",
            "read_layers",
            "read_paths",
            "read_layer_parameters",
            "create_shapes",
            "import_svg",
            "edit_layers",
            "edit_layer_parameters",
            "add_procedural_modifier",
            "group_layers",
            "boolean_layers",
            "delete_layers",
            "duplicate_layers",
            "move_layers",
            "apply_document_batch",
            "undo",
            "redo",
            "export_png",
            "select_layers",
            "pointer_drag",
        }
        assert required_tools.issubset(tool_names), f"Missing tools: {required_tools - tool_names}"

        # Protocol-level error checks
        unknown_method = client.request("nonexistent/method")
        assert unknown_method["error"]["code"] == -32601
        unknown_tool = client.request("tools/call", {"name": "no_such_tool", "arguments": {}})
        assert unknown_tool["error"]["code"] == -32601
        client.call_tool("read_document", expect_error="No active document")

        # 1. Blank canvas -> create multi-layer vector sword in one atomic batch with $ref
        blank, _ = client.call_tool("new_document", {"name": "MCP Sword"})
        assert blank["layers"] == []

        stroke = {"color": "#1c2846", "width": 6}
        batch_out, _ = client.call_tool(
            "apply_document_batch",
            {
                **version(blank),
                "requestId": "mcp-sword-draft-1",
                "operations": [
                    {
                        "op": "createShapes",
                        "shapes": [
                            {
                                "clientId": "guard",
                                "name": "Guard",
                                "fill": "#896ac5",
                                "stroke": stroke,
                                "geometry": {
                                    "type": "path",
                                    "start": [-110, 40],
                                    "closed": True,
                                    "segments": [
                                        {"type": "cubic", "control1": [-55, 72], "control2": [55, 72], "to": [110, 40]},
                                        {"type": "line", "to": [92, 82]},
                                        {"type": "quadratic", "control": [0, 108], "to": [-92, 82]},
                                    ],
                                },
                            },
                            {
                                "clientId": "fuller",
                                "name": "Fuller",
                                "fill": "#e6fbff",
                                "stroke": {"color": "#4f8fa3", "width": 2},
                                "geometry": {
                                    "type": "path",
                                    "start": [0, -130],
                                    "closed": True,
                                    "segments": [
                                        {"type": "line", "to": [10, -80]},
                                        {"type": "line", "to": [8, 45]},
                                        {"type": "line", "to": [-8, 45]},
                                        {"type": "line", "to": [-10, -80]},
                                    ],
                                },
                            },
                            {
                                "clientId": "blade",
                                "name": "Blade",
                                "fill": "#a7e6f0",
                                "stroke": stroke,
                                "geometry": {
                                    "type": "path",
                                    "start": [0, -210],
                                    "closed": True,
                                    "segments": [
                                        {"type": "line", "to": [42, -135]},
                                        {"type": "line", "to": [32, 62]},
                                        {"type": "line", "to": [-32, 62]},
                                        {"type": "line", "to": [-42, -135]},
                                    ],
                                },
                            },
                            {
                                "clientId": "grip",
                                "name": "Grip",
                                "fill": "#463575",
                                "stroke": stroke,
                                "geometry": {"type": "rectangle", "center": [0, 148], "size": [44, 118]},
                            },
                            {
                                "clientId": "pommel",
                                "name": "Pommel",
                                "fill": "#896ac5",
                                "stroke": stroke,
                                "geometry": {"type": "circle", "center": [0, 224], "radius": 28},
                            },
                        ],
                    },
                    {
                        "op": "groupLayers",
                        "clientId": "bladeGroup",
                        "name": "BladeGroup",
                        "layerIds": ["$fuller", "$blade"],
                    },
                    {
                        "op": "groupLayers",
                        "clientId": "hiltGroup",
                        "name": "HiltGroup",
                        "layerIds": ["$guard", "$grip", "$pommel"],
                    },
                ],
            },
        )
        assert batch_out["replayed"] is False
        refs = batch_out["refs"]
        guard_id = refs["guard"]
        blade_id = refs["blade"]
        fuller_id = refs["fuller"]
        pommel_id = refs["pommel"]
        blade_group_id = refs["bladeGroup"]
        hilt_group_id = refs["hiltGroup"]

        # 2. Export PNG preview (file + inline MCP image) & inspect document tree + bounds
        draft_path = output / "01_initial_draft.png"
        draft_meta, draft_content = client.call_tool(
            "export_png",
            {"path": str(draft_path), "includeImage": True},
        )
        assert draft_meta["width"] > 0 and draft_meta["height"] > 0, draft_meta
        assert len(draft_content) == 2 and draft_content[1]["type"] == "image"
        assert draft_content[1]["mimeType"] == "image/png"
        draft_png = draft_path.read_bytes()
        assert base64.b64decode(draft_content[1]["data"]) == draft_png

        # Local cropped preview without path -> includeImage defaults to True
        crop_meta, crop_content = client.call_tool(
            "export_png",
            {"layerIds": [guard_id], "padding": 16},
        )
        assert crop_meta["includedImage"] is True
        assert crop_meta["width"] > 0 and crop_meta["height"] < draft_meta["height"]
        assert len(crop_content) == 2 and crop_content[1]["type"] == "image"
        crop_png = base64.b64decode(crop_content[1]["data"])
        (output / "01b_guard_crop.png").write_bytes(crop_png)

        doc_before_drag, _ = client.call_tool("read_document")
        assert len(doc_before_drag["layers"]) == 7  # 2 groups + 5 leaf shapes
        by_id = {layer["id"]: layer for layer in doc_before_drag["layers"]}
        assert by_id[blade_id]["parentId"] == blade_group_id
        assert by_id[guard_id]["parentId"] == hilt_group_id
        assert by_id[blade_id]["documentBounds"] is not None
        assert by_id[guard_id]["documentBounds"] is not None

        # 3. Simulate artist dragging Guard's left anchor with Path tool, then reject stale revision
        guard_paths_before, _ = client.call_tool("read_paths", {**version(doc_before_drag), "layerIds": [guard_id]})
        left_anchor_before = min(guard_paths_before[0]["anchors"], key=lambda a: a["position"][0])
        ax, ay = left_anchor_before["position"]

        client.call_tool("select_layers", {"layerIds": [guard_id]})
        client.call_tool("pointer_drag", {"tool": "path", "from": [ax, ay], "to": [ax - 24, ay - 18]})

        dragged_path = output / "02_artist_dragged.png"
        client.call_tool("export_png", {"path": str(dragged_path)})
        dragged_png = dragged_path.read_bytes()
        assert dragged_png != draft_png

        # Stale revision request MUST be rejected safely
        client.call_tool(
            "edit_layers",
            {
                **version(doc_before_drag),
                "edits": [{"layerId": guard_id, "fill": "#ff0000"}],
            },
            expect_error="Document changed",
        )

        # 4. Re-read latest version, verify artist's anchor moved, AI refines multiple layers in one call
        doc_after_drag, _ = client.call_tool("read_document")
        assert doc_after_drag["selectedLayerIds"] == [guard_id]
        paths_after_drag, _ = client.call_tool("read_paths", {**version(doc_after_drag), "layerIds": [blade_id, guard_id]})
        blade_path, guard_path_after_drag = paths_after_drag

        left_anchor_after_drag = next(a for a in guard_path_after_drag["anchors"] if a["id"] == left_anchor_before["id"])
        assert left_anchor_after_drag["position"][0] < ax - 10, (left_anchor_before, left_anchor_after_drag)

        tip = min(blade_path["anchors"], key=lambda a: a["position"][1])
        left_seg = next(s for s in blade_path["segments"] if s["endId"] == tip["id"])
        right_seg = next(s for s in blade_path["segments"] if s["startId"] == tip["id"])
        tx, ty = tip["position"]

        refine_payload = {
            **version(doc_after_drag),
            "requestId": "ai-refine-sword-1",
            "edits": [
                {
                    "layerId": blade_id,
                    "fill": "#ccf5ff",
                    "anchors": [{"id": tip["id"], "position": [tx, ty - 38]}],
                    "segments": [
                        {"id": left_seg["id"], "controls": [[tx - 46, ty + 35], [tx - 18, ty - 12]]},
                        {"id": right_seg["id"], "controls": [[tx + 18, ty - 12], [tx + 46, ty + 35]]},
                    ],
                },
                {
                    "layerId": guard_id,
                    "fill": "#f9ad32",
                },
                {
                    "layerId": pommel_id,
                    "fill": "#f9ad32",
                },
                {
                    "layerId": fuller_id,
                    "fill": "#ffffff",
                },
            ],
        }
        refine_out, _ = client.call_tool("edit_layers", refine_payload)
        assert refine_out["replayed"] is False

        # Idempotent retry with identical requestId must replay cleanly without duplicating edits
        replay_out, _ = client.call_tool("edit_layers", refine_payload)
        assert replay_out["replayed"] is True
        assert replay_out["revision"] == refine_out["revision"]

        # Verify artist's selection and dragged guard anchor were both preserved
        doc_after_refine, _ = client.call_tool("read_document")
        assert doc_after_refine["selectedLayerIds"] == [guard_id]
        paths_after_refine, _ = client.call_tool("read_paths", {**version(doc_after_refine), "layerIds": [blade_id, guard_id]})
        blade_path_refined, guard_path_refined = paths_after_refine
        assert guard_path_refined == guard_path_after_drag

        refined_path = output / "03_ai_refined.png"
        client.call_tool("export_png", {"path": str(refined_path)})
        refined_png = refined_path.read_bytes()
        assert refined_png != dragged_png

        # 5. Single-step undo -> artist state; redo -> AI refined state; save & reopen consistency
        client.call_tool("undo")
        undo_path = output / "04_after_undo.png"
        client.call_tool("export_png", {"path": str(undo_path)})
        assert undo_path.read_bytes() == dragged_png, "Undo did not restore exact artist-edited pixels"

        client.call_tool("redo")
        redo_path = output / "05_after_redo.png"
        client.call_tool("export_png", {"path": str(redo_path)})
        assert redo_path.read_bytes() == refined_png, "Redo did not restore exact AI-refined pixels"

        project_path = output / "mcp_sword.graphite"
        save_out, _ = client.call_tool("save_document", {"path": str(project_path)})
        assert save_out["byteLength"] > 0 and project_path.exists()

        reopened, _ = client.call_tool("open_document", {"path": str(project_path)})
        reopened_names = [(l["name"], l["kind"], l["depth"]) for l in reopened["layers"]]
        expected_names = [(l["name"], l["kind"], l["depth"]) for l in doc_after_refine["layers"]]
        assert reopened_names == expected_names, (reopened_names, expected_names)

        reopened_by_name = {l["name"]: l["id"] for l in reopened["layers"]}
        reopened_paths, _ = client.call_tool(
            "read_paths",
            {
                **version(reopened),
                "layerIds": [reopened_by_name["Blade"], reopened_by_name["Guard"]],
            },
        )
        assert reopened_paths[0]["anchors"] == blade_path_refined["anchors"]
        assert reopened_paths[0]["segments"] == blade_path_refined["segments"]
        assert reopened_paths[1]["anchors"] == guard_path_refined["anchors"]
        assert reopened_paths[1]["segments"] == guard_path_refined["segments"]

        reopened_png_path = output / "06_reopened.png"
        client.call_tool("export_png", {"path": str(reopened_png_path)})
        assert reopened_png_path.read_bytes() == refined_png, "Reopened .graphite PNG differs from saved state"

        # 6. Procedural RepeatArray hilt wraps + gradient + opacity/blendMode + boolean via MCP tools
        proc_doc, _ = client.call_tool("new_document", {"name": "MCP Procedural Sword"})
        proc_batch, _ = client.call_tool(
            "apply_document_batch",
            {
                **version(proc_doc),
                "requestId": "mcp-proc-init",
                "operations": [
                    {
                        "op": "createShapes",
                        "shapes": [
                            {
                                "clientId": "blade",
                                "name": "GradientBlade",
                                "fill": {
                                    "gradientType": "linear",
                                    "start": [0, -140],
                                    "end": [0, 40],
                                    "stops": [
                                        {"position": 0.0, "color": "#f0fbff"},
                                        {"position": 1.0, "color": "#2f5785"},
                                    ],
                                },
                                "opacity": 0.9,
                                "blendMode": "Multiply",
                                "geometry": {"type": "rectangle", "center": [0, -50], "size": [36, 180]},
                            },
                            {
                                "clientId": "wrap",
                                "name": "HiltWrap",
                                "fill": "#d4af37",
                                "geometry": {"type": "rectangle", "center": [0, 60], "size": [42, 12]},
                            },
                            {
                                "clientId": "ringA",
                                "name": "RingA",
                                "fill": "#e0a93a",
                                "geometry": {"type": "circle", "center": [0, 180], "radius": 24},
                            },
                            {
                                "clientId": "ringB",
                                "name": "RingB",
                                "fill": "#ffffff",
                                "geometry": {"type": "circle", "center": [10, 180], "radius": 14},
                            },
                        ],
                    },
                    {
                        "op": "addProceduralModifier",
                        "layerId": "$wrap",
                        "modifier": {"type": "repeatArray", "spacing": [0, 22], "angle": 0, "count": 5},
                    },
                    {
                        "op": "booleanLayers",
                        "clientId": "pommel",
                        "layerIds": ["$ringA", "$ringB"],
                        "operation": "subtract",
                        "name": "Pommel",
                    },
                ],
            },
        )
        wrap_id = proc_batch["refs"]["wrap"]
        proc_snap1, _ = client.call_tool("read_document")
        proc_png1_path = output / "07_proc_wraps5.png"
        client.call_tool("export_png", {"path": str(proc_png1_path)})
        proc_png1 = proc_png1_path.read_bytes()

        params_list, _ = client.call_tool("read_layer_parameters", {**version(proc_snap1), "layerIds": [wrap_id]})
        repeat_node = next(n for n in params_list[0]["nodes"] if "repeat" in n["reference"].lower() or n["name"] == "Repeat Array")
        assert next(p for p in repeat_node["parameters"] if p["name"].lower() == "count")["value"] == 5

        client.call_tool(
            "edit_layer_parameters",
            {
                **version(proc_snap1),
                "requestId": "mcp-tune-wraps",
                "edits": [
                    {
                        "layerId": wrap_id,
                        "node": "Repeat Array",
                        "parameters": [
                            {"name": "Count", "value": 8},
                            {"name": "Direction", "value": [0.0, 112.0]},
                        ],
                    }
                ],
            },
        )
        proc_png2_path = output / "08_proc_wraps8.png"
        client.call_tool("export_png", {"path": str(proc_png2_path)})
        proc_png2 = proc_png2_path.read_bytes()
        assert proc_png2 != proc_png1

        # Undo restores exact wraps=5 PNG; redo restores exact wraps=8 PNG.
        client.call_tool("undo")
        proc_undo_path = output / "09_proc_undo.png"
        client.call_tool("export_png", {"path": str(proc_undo_path)})
        assert proc_undo_path.read_bytes() == proc_png1

        client.call_tool("redo")
        proc_project = output / "mcp_procedural_sword.graphite"
        client.call_tool("save_document", {"path": str(proc_project)})
        reopened_proc, _ = client.call_tool("open_document", {"path": str(proc_project)})
        proc_reopen_png = output / "10_proc_reopened.png"
        client.call_tool("export_png", {"path": str(proc_reopen_png)})
        assert proc_reopen_png.read_bytes() == proc_png2

        reopened_wrap = next(l for l in reopened_proc["layers"] if l["name"] == "HiltWrap")
        reopened_params, _ = client.call_tool("read_layer_parameters", {**version(reopened_proc), "layerIds": [reopened_wrap["id"]]})
        reopened_repeat = next(n for n in reopened_params[0]["nodes"] if "repeat" in n["reference"].lower() or n["name"] == "Repeat Array")
        assert next(p for p in reopened_repeat["parameters"] if p["name"].lower() == "count")["value"] == 8

        # Exercise the in-process backend as well as the live IPC suite.
        swing = Path(__file__).resolve().parents[3] / "editor/src/messages/portfolio/document/storage_tests/fixtures/swing.graphite"
        client.call_tool("open_document", {"path": str(swing)})
        timeline, _ = client.call_tool("read_timeline")
        proposal, content = client.call_tool("propose_inbetween", {
            **version(timeline), "clipId": 101, "slot": "armArt", "startTick": 11000, "tick": 12000, "endTick": 13000,
        })
        assert content[1]["mimeType"] == "image/png"
        assert client.call_tool("read_timeline")[0] == timeline
        accepted, _ = client.call_tool("edit_timeline", proposal["accept"])
        pose, _ = client.call_tool("sample_timeline", {"instanceId": 10, "tick": 12000})
        assert pose[0]["slots"][0]["attachment"] == "sleeve"
        asset, _ = client.call_tool("export_g2da", {"path": str(output / "swing.g2da")})
        assert version(asset) == version(accepted) and (output / "swing.g2da").read_bytes().startswith(b"G2DA")
        batch_dir = output / "batch"
        batch, _ = client.call_tool("export_sequence", {
            "outputDir": str(batch_dir), "format": "svg", "startFrame": 3, "endFrame": 8, "step": 5,
            "clips": [{"clip": "10/101"}, {"clip": "11/101", "endFrame": 4}],
        })
        assert version(batch) == version(accepted) and batch["frameCount"] == 3
        assert batch["clips"] == json.loads((batch_dir / "manifest.json").read_text(encoding="utf-8"))["clips"]
        assert (batch_dir / "10%2F101/frame-000008.svg").is_file()
        assert (batch_dir / "11%2F101/frame-000003.svg").is_file()
        client.call_tool("undo")
        assert client.call_tool("read_timeline")[0] == timeline
        print("Headless swing preview, acceptance, G2DA export and undo verified")

        # Clip-local proposals use the same layered pose and IK as an identity placement.
        rig = timeline["animation"]["definitions"]["1"]["rig"]
        rig["joints"].extend([
            {"id": "elbow", "parent": "arm", "rest": {"translation": [5, 0]}},
            {"id": "wrist", "parent": "elbow", "rest": {"translation": [5, 0]}},
        ])
        rig["parameters"].update({"aimX": {"type": "scalar", "default": 6}, "aimY": {"type": "scalar", "default": 9}})
        rig["twoBoneIk"] = [{"root": "arm", "mid": "elbow", "tip": "wrist", "clockwise": True,
                            "target": {"x": "aimX", "y": "aimY"}, "weight": 0.5}]
        rig["layers"] = [{"id": "upper", "mask": ["arm"], "clipId": 105, "weight": 0.5}]
        rig["skins"] = {"alt": {"armArt": "redrawn"}}
        layer = {"name": "upper", "definitionId": 1, "duration": 24000,
                 "samplers": [{"keys": [0], "values": [0.5], "interpolation": "hold"}],
                 "channels": [{"source": {"sampler": 0}, "target": {"kind": "joint", "joint": "arm", "property": "rotation"}}]}
        advanced, _ = client.call_tool("edit_timeline", {**version(timeline), "operations": [
            {"op": "putClip", "clipId": 105, "clip": layer}, {"op": "setRig", "definitionId": 1, "rig": rig},
        ]})
        layered, _ = client.call_tool("propose_inbetween", {
            **version(advanced), "clipId": 101, "slot": "armArt", "startTick": 11000, "tick": 12000, "endTick": 13000,
        })
        sample = {"instanceId": 10, "tick": 12000}
        solved, _ = client.call_tool("sample_timeline", sample)
        assert layered["candidate"]["world"] == solved[0]["slots"][0]["world"] != proposal["candidate"]["world"]
        override, _ = client.call_tool("sample_timeline", {**sample, "rigs": {"10": {"skin": "alt", "ikWeights": {"wrist": 0}}}})
        assert override[0]["joints"]["arm"]["local"]["rotation"] == 0.25
        assert override[0]["slots"][0]["attachment"] == "redrawn"
        print("Layered preview matched IK sample, placement skin and IK weight overrides verified")

        # 7. AI SVG draft -> visual inspect -> point-by-point refinement -> undo/redo/idempotency/diagnostics/reopen
        def find_tree_node(node, target_name):
            if node["name"] == target_name:
                return node
            for child in node.get("children", []):
                found = find_tree_node(child, target_name)
                if found is not None:
                    return found
            return None

        svg_doc, _ = client.call_tool("new_document", {"name": "AI SVG 短剑协作"})
        svg_initial_count = len(svg_doc["layers"])
        sword_svg = """<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 200 300" width="200" height="300">
            <defs>
                <linearGradient id="bladeGrad" x1="0" y1="0" x2="0" y2="1">
                    <stop offset="0%" stop-color="#e3f2fd"/>
                    <stop offset="100%" stop-color="#546e7a"/>
                </linearGradient>
            </defs>
            <g id="短剑">
                <path id="剑身" d="M 100 20 L 116 180 L 84 180 Z" fill="url(#bladeGrad)" stroke="#263238" stroke-width="2"/>
                <rect id="护手" x="55" y="180" width="90" height="18" fill="#d4af37" stroke="#5d4037" stroke-width="2"/>
                <path data-name="剑柄" d="M 90 198 L 110 198 L 110 270 L 90 270 Z" fill="#5d4037"/>
            </g>
        </svg>"""
        svg_payload = {
            **version(svg_doc),
            "requestId": "mcp-svg-sword-1",
            "svg": sword_svg,
            "name": "短剑素材",
            "targetBounds": [[40.0, 20.0], [240.0, 320.0]],
        }
        svg_out, _ = client.call_tool("import_svg", svg_payload)
        assert svg_out["replayed"] is False
        assert svg_out["layerTree"]["name"] == "短剑素材"
        sword_grp = find_tree_node(svg_out["layerTree"], "短剑")
        svg_blade = find_tree_node(svg_out["layerTree"], "剑身")
        svg_guard = find_tree_node(svg_out["layerTree"], "护手")
        svg_handle = find_tree_node(svg_out["layerTree"], "剑柄")
        assert sword_grp is not None and sword_grp["kind"] == "group"
        assert svg_blade is not None and svg_blade["closed"] is True
        assert svg_guard is not None and svg_guard["closed"] is True
        assert svg_handle is not None and svg_handle["closed"] is True
        assert svg_out["diagnostics"]["pathCount"] == 3
        assert svg_out["diagnostics"]["groupCount"] >= 2
        assert svg_out["diagnostics"]["openPaths"] == []
        assert svg_out["diagnostics"]["featureNotices"] == []
        assert svg_out["diagnostics"]["skinningFriendly"] is True

        # Verify targetBounds alignment in document coordinates
        svg_snap, _ = client.call_tool("read_document")
        root_layer = next(l for l in svg_snap["layers"] if l["id"] == svg_out["rootLayerId"])
        bmin, bmax = root_layer["documentBounds"]
        assert bmin[0] >= 35.0 and bmin[1] >= 15.0 and bmax[0] <= 245.0 and bmax[1] <= 325.0, root_layer["documentBounds"]

        # Idempotent replay with identical requestId must not duplicate layers
        svg_replay, _ = client.call_tool("import_svg", svg_payload)
        assert svg_replay["replayed"] is True
        assert svg_replay["rootLayerId"] == svg_out["rootLayerId"]
        assert len(client.call_tool("read_document")[0]["layers"]) == len(svg_snap["layers"])

        # Stale revision with new requestId must return StaleDocument
        client.call_tool(
            "import_svg",
            {**svg_payload, "requestId": "mcp-svg-sword-stale"},
            expect_error="StaleDocument",
        )

        # Export PNG before local refinement
        svg_before_path = output / "11_svg_imported.png"
        client.call_tool("export_png", {"path": str(svg_before_path)})
        svg_before_png = svg_before_path.read_bytes()

        # Use read_paths + edit_layers on returned IDs: recolor 护手 and stretch 剑身 tip anchor
        svg_paths, _ = client.call_tool("read_paths", {**version(svg_snap), "layerIds": [svg_blade["id"]]})
        blade_anchors = svg_paths[0]["anchors"]
        tip_anchor = min(blade_anchors, key=lambda a: a["position"][1])
        stretched_tip = [tip_anchor["position"][0], tip_anchor["position"][1] - 35.0]
        client.call_tool(
            "edit_layers",
            {
                **version(svg_snap),
                "requestId": "mcp-svg-refine-1",
                "edits": [
                    {"layerId": svg_guard["id"], "fill": "#e53935"},
                    {
                        "layerId": svg_blade["id"],
                        "anchors": [{"id": tip_anchor["id"], "position": stretched_tip}],
                    },
                ],
            },
        )
        svg_after_path = output / "12_svg_refined.png"
        client.call_tool("export_png", {"path": str(svg_after_path)})
        svg_after_png = svg_after_path.read_bytes()
        assert svg_after_png != svg_before_png, "SVG refinement should visibly change rendered PNG"

        # Undo refinement -> matches pre-refinement PNG; undo import_svg -> restores blank canvas; redo twice -> matches refined PNG
        client.call_tool("undo")
        svg_undo_edit_path = output / "13_svg_undo_edit.png"
        client.call_tool("export_png", {"path": str(svg_undo_edit_path)})
        assert svg_undo_edit_path.read_bytes() == svg_before_png

        after_undo_import, _ = client.call_tool("undo")
        assert len(after_undo_import["layers"]) == svg_initial_count

        client.call_tool("redo")
        client.call_tool("redo")
        svg_redo_path = output / "14_svg_redo_refined.png"
        client.call_tool("export_png", {"path": str(svg_redo_path)})
        assert svg_redo_path.read_bytes() == svg_after_png

        # Save & reopen .graphite and verify point-by-point editability persists
        svg_project = output / "mcp_svg_sword.graphite"
        client.call_tool("save_document", {"path": str(svg_project)})
        svg_reopened, _ = client.call_tool("open_document", {"path": str(svg_project)})
        reopened_blade = next(l for l in svg_reopened["layers"] if l["name"] == "剑身")
        reopened_blade_paths, _ = client.call_tool("read_paths", {**version(svg_reopened), "layerIds": [reopened_blade["id"]]})
        reopened_tip = min(reopened_blade_paths[0]["anchors"], key=lambda a: a["position"][1])
        assert abs(reopened_tip["position"][1] - stretched_tip[1]) < 1e-3, (reopened_tip, stretched_tip)
        client.call_tool(
            "edit_layers",
            {
                **version(svg_reopened),
                "edits": [
                    {
                        "layerId": reopened_blade["id"],
                        "anchors": [{"id": reopened_tip["id"], "position": [reopened_tip["position"][0], reopened_tip["position"][1] - 10.0]}],
                    }
                ],
            },
        )

        # Diagnostics check: <filter> + open path
        diag_snap, _ = client.call_tool("read_document")
        diag_svg = """<svg xmlns="http://www.w3.org/2000/svg" width="120" height="120">
            <defs><filter id="blur1"><feGaussianBlur stdDeviation="2"/></filter></defs>
            <path id="剑气弧线" d="M 10 10 Q 60 5 110 40" fill="none" stroke="#80deea" stroke-width="3" filter="url(#blur1)"/>
        </svg>"""
        diag_out, _ = client.call_tool("import_svg", {**version(diag_snap), "svg": diag_svg, "name": "诊断样本"})
        assert diag_out["diagnostics"]["skinningFriendly"] is False
        assert len(diag_out["diagnostics"]["openPaths"]) == 1
        assert diag_out["diagnostics"]["openPaths"][0]["name"] == "剑气弧线"
        notice_features = {n["feature"] for n in diag_out["diagnostics"]["featureNotices"]}
        assert "filter" in notice_features, diag_out["diagnostics"]["featureNotices"]
        print("AI SVG import, semantic names, targetBounds, point edit, undo/redo, idempotency, diagnostics & reopen verified")

        elapsed = perf_counter() - t0
        print(
            f"PASS: graphite-mcp E2E verified in {elapsed:.2f}s "
            f"(draft={draft_meta['width']}x{draft_meta['height']}, "
            f"crop={crop_meta['width']}x{crop_meta['height']}, "
            f"project={save_out['byteLength']} bytes)"
        )
    finally:
        client.close()


def default_binary() -> Path:
    target_dir = Path(os.environ.get("CARGO_TARGET_DIR", "target"))
    return target_dir / "debug" / ("graphite-mcp.exe" if os.name == "nt" else "graphite-mcp")


def main():
    parser = argparse.ArgumentParser(description="Run end-to-end stdio MCP verification for graphite-mcp.")
    parser.add_argument("--binary", type=Path, default=default_binary())
    parser.add_argument("--output", type=Path, help="Optional directory to keep exported PNGs and .graphite project")
    args = parser.parse_args()

    if not args.binary.exists():
        raise SystemExit(
            f"MCP binary not found at {args.binary}. Build it first with:\n"
            "  CARGO_TARGET_DIR=/home/linlin/.cache/graphite-target "
            "CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_DEV_OPT_LEVEL=0 "
            "cargo build --locked -j 4 -p graphite-mcp"
        )

    if args.output:
        run_e2e(args.binary, args.output)
    else:
        with TemporaryDirectory(prefix="graphite-mcp-e2e-") as tmp:
            run_e2e(args.binary, Path(tmp))


if __name__ == "__main__":
    main()
