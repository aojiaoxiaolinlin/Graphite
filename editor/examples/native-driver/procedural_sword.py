"""End-to-end regression for AOJIAO-5 via native-driver:
- Procedural hilt wrap using RepeatArray along the sword hilt, then dynamically editing Count and Direction
- Linear and radial gradient fills, layer opacity and blend mode
- Vector boolean operation (subtract) creating a named pommel emblem
- Single-step undo/redo and .graphite save/reopen with byte-for-byte PNG consistency and post-reopen editability
"""

import argparse
import json
import os
from pathlib import Path
from subprocess import PIPE, Popen
from tempfile import TemporaryDirectory
from time import perf_counter


def request(process, command, *, expect_error=None, **fields):
    print(json.dumps({"type": command, **fields}), file=process.stdin, flush=True)
    line = process.stdout.readline()
    if not line:
        raise RuntimeError(f"Driver stopped during {command}")
    reply = json.loads(line)
    if expect_error:
        assert not reply["ok"] and expect_error in reply["error"], reply
        return None
    if not reply["ok"]:
        raise RuntimeError(f"{command} failed: {reply['error']}")
    result = reply["result"]
    if isinstance(result, dict) and "geometryPending" in result:
        assert result["geometryPending"] is False
    return result


def version(snapshot):
    return {key: snapshot[key] for key in ("documentId", "revision")}


def run_procedural_sword(process, output: Path):
    def send(command, **fields):
        return request(process, command, **fields)

    def render(name):
        path = output / f"{name}.png"
        send("exportPng", path=str(path))
        return path.read_bytes()

    blank = send("newDocument", name="ProceduralSword")

    # 1. Build sword with linear gradient blade, solid hilt, hilt wrap band, and two pommel circles for boolean subtract.
    batch_out = send(
        "applyDocumentBatch",
        **version(blank),
        requestId="aojiao5-sword-init",
        operations=[
            {
                "op": "createShapes",
                "shapes": [
                    {
                        "clientId": "blade",
                        "name": "Blade",
                        "fill": {
                            "gradientType": "linear",
                            "start": [0, -180],
                            "end": [0, 20],
                            "stops": [
                                {"position": 0.0, "color": "#eaf9ff"},
                                {"position": 0.55, "color": "#7bc6e8"},
                                {"position": 1.0, "color": "#2f5785"},
                            ],
                        },
                        "stroke": {"color": "#1c2846", "width": 4},
                        "geometry": {
                            "type": "path",
                            "start": [0, -180],
                            "closed": True,
                            "segments": [
                                {"type": "line", "to": [28, -110]},
                                {"type": "line", "to": [22, 20]},
                                {"type": "line", "to": [-22, 20]},
                                {"type": "line", "to": [-28, -110]},
                            ],
                        },
                    },
                    {
                        "clientId": "glow",
                        "name": "BladeHighlight",
                        "fill": {
                            "gradientType": "radial",
                            "start": [0, -90],
                            "end": [36, -90],
                            "stops": [
                                {"position": 0.0, "color": "#ffffff"},
                                {"position": 1.0, "color": "#44aaff00"},
                            ],
                        },
                        "opacity": 0.65,
                        "blendMode": "Screen",
                        "geometry": {"type": "ellipse", "center": [0, -90], "radii": [18, 70]},
                    },
                    {
                        "clientId": "guard",
                        "name": "Guard",
                        "fill": "#e0a93a",
                        "stroke": {"color": "#1c2846", "width": 4},
                        "geometry": {"type": "rectangle", "center": [0, 32], "size": [140, 24]},
                    },
                    {
                        "clientId": "hilt",
                        "name": "Hilt",
                        "fill": "#463575",
                        "stroke": {"color": "#1c2846", "width": 4},
                        "geometry": {"type": "rectangle", "center": [0, 110], "size": [32, 132]},
                    },
                    {
                        "clientId": "wrap",
                        "name": "HiltWrap",
                        "fill": "#d4af37",
                        "stroke": {"color": "#1c2846", "width": 2},
                        "geometry": {"type": "rectangle", "center": [0, 62], "size": [38, 12]},
                    },
                    {
                        "clientId": "pommelOuter",
                        "name": "PommelOuter",
                        "fill": "#e0a93a",
                        "geometry": {"type": "circle", "center": [0, 198], "radius": 24},
                    },
                    {
                        "clientId": "pommelCut",
                        "name": "PommelCut",
                        "fill": "#ffffff",
                        "geometry": {"type": "circle", "center": [10, 198], "radius": 14},
                    },
                ],
            },
            {
                "op": "addProceduralModifier",
                "layerId": "$wrap",
                "modifier": {
                    "type": "repeatArray",
                    "spacing": [0, 24],
                    "angle": 0,
                    "count": 5,
                },
            },
            {
                "op": "booleanLayers",
                "clientId": "pommel",
                "layerIds": ["$pommelOuter", "$pommelCut"],
                "operation": "subtract",
                "name": "PommelCrescent",
            },
        ],
    )
    wrap_id = batch_out["refs"]["wrap"]
    pommel_id = batch_out["refs"]["pommel"]

    # 2. Verify document snapshot exposes gradient, opacity, blendMode, and procedural node summaries.
    doc1 = send("readDocument")
    by_id = {l["id"]: l for l in doc1["layers"]}
    blade_layer = next(l for l in doc1["layers"] if l["name"] == "Blade")
    glow_layer = next(l for l in doc1["layers"] if l["name"] == "BladeHighlight")
    assert blade_layer["fill"]["kind"] == "gradient"
    assert blade_layer["fill"]["gradientType"] == "linear"
    assert len(blade_layer["fill"]["stops"]) == 3
    assert glow_layer["fill"]["gradientType"] == "radial"
    assert abs(glow_layer["opacity"] - 0.65) < 1e-6
    assert glow_layer["blendMode"] == "Screen"
    assert by_id[wrap_id]["canEditParameters"] is True
    assert by_id[pommel_id]["name"] == "PommelCrescent"

    png_initial = render("01_initial_wraps5")

    # 3. Read procedural parameters for HiltWrap and dynamically adjust Count (5 -> 7) and Direction ([0, 96] -> [0, 108]).
    params1 = send("readLayerParameters", **version(doc1), layerIds=[wrap_id])
    repeat_node = next(n for n in params1[0]["nodes"] if "repeat" in n["reference"].lower() or n["name"] == "Repeat Array")
    count_before = next(p for p in repeat_node["parameters"] if p["name"].lower() == "count")
    dir_before = next(p for p in repeat_node["parameters"] if p["name"].lower() == "direction")
    assert count_before["value"] == 5
    assert dir_before["value"] == [0.0, 96.0]

    send(
        "editLayerParameters",
        **version(doc1),
        requestId="tune-hilt-wraps",
        edits=[
            {
                "layerId": wrap_id,
                "node": "Repeat Array",
                "parameters": [
                    {"name": "Count", "value": 7},
                    {"name": "Direction", "value": [0.0, 108.0]},
                ],
            }
        ],
    )
    png_tuned = render("02_tuned_wraps7")
    assert png_tuned != png_initial, "Changing RepeatArray Count/Direction must change rendered PNG"

    # 4. Single-step undo / redo byte-for-byte PNG verification.
    send("undo")
    png_undo = render("03_after_undo")
    assert png_undo == png_initial, "Undo must restore exact initial wraps PNG"

    send("redo")
    png_redo = render("04_after_redo")
    assert png_redo == png_tuned, "Redo must restore exact tuned wraps PNG"

    # 5. Save to .graphite, reopen, verify pixel consistency and continued parameter editability.
    project_path = output / "procedural_sword.graphite"
    send("saveDocument", path=str(project_path))
    reopened = send("openDocument", path=str(project_path))
    png_reopened = render("05_reopened")
    assert png_reopened == png_tuned, "Reopened .graphite PNG must match saved state byte-for-byte"

    reopened_doc = send("readDocument")
    reopened_wrap = next(l for l in reopened_doc["layers"] if l["name"] == "HiltWrap")
    reopened_params = send("readLayerParameters", **version(reopened_doc), layerIds=[reopened_wrap["id"]])
    reopened_repeat = next(n for n in reopened_params[0]["nodes"] if "repeat" in n["reference"].lower() or n["name"] == "Repeat Array")
    assert next(p for p in reopened_repeat["parameters"] if p["name"].lower() == "count")["value"] == 7

    # Edit Count -> 9 after reopen to prove procedural parameters stay live.
    send(
        "editLayerParameters",
        **version(reopened_doc),
        edits=[
            {
                "layerId": reopened_wrap["id"],
                "node": "Repeat Array",
                "parameters": [{"name": "Count", "value": 9}],
            }
        ],
    )
    png_reopened_edited = render("06_reopened_wraps9")
    assert png_reopened_edited != png_reopened


def default_binary() -> Path:
    target_dir = Path(os.environ.get("CARGO_TARGET_DIR", "target"))
    return target_dir / "debug" / "examples" / "native-driver"


def main():
    parser = argparse.ArgumentParser(description="Run procedural sword native-driver regression.")
    parser.add_argument("--binary", type=Path, default=default_binary())
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()
    if not args.binary.exists():
        raise SystemExit(f"native-driver binary not found at {args.binary}")

    process = Popen([str(args.binary)], stdin=PIPE, stdout=PIPE, text=True, encoding="utf-8")
    t0 = perf_counter()
    try:
        if args.output:
            args.output.mkdir(parents=True, exist_ok=True)
            run_procedural_sword(process, args.output)
        else:
            with TemporaryDirectory(prefix="graphite-procedural-sword-") as tmp:
                run_procedural_sword(process, Path(tmp))
        print(f"PASS: procedural_sword regression verified in {perf_counter() - t0:.2f}s")
    finally:
        if process.stdin:
            process.stdin.close()
        code = process.wait(timeout=15)
        if code != 0:
            raise SystemExit(f"native-driver exited with code {code}")


if __name__ == "__main__":
    main()
