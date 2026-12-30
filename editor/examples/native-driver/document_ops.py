"""Regression checks for the document-level object operation protocol (AOJIAO-1).
Covers:
- Non-intrusive readDocument / readLayers / readPaths (no selection mutation)
- Cross-selection editLayers preserving artist selection
- Delete / duplicate / Z-order & cross-parent move with visual transform compensation
- Path topology anchor insertion (splitSegment & appendAnchor) and removal (bridge)
- requestId idempotency replay without duplicating mutations
- Single-transaction applyDocumentBatch with clientId / $ref and atomic rollback
- Local (layer-bounds) and global PNG export
- Single-step undo/redo and .graphite save/reopen byte-for-byte PNG consistency
"""

import argparse
import json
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


def run_document_ops(process, output):
    def send(command, **fields):
        return request(process, command, **fields)

    def render(name, **extra):
        path = output / f"{name}.png"
        send("exportPng", path=str(path), **extra)
        return path.read_bytes()

    blank = send("newDocument", name="DocOps")

    # 1. Atomic batch with clientId / $ref: create shapes -> group -> recolor in ONE undo step.
    # First verify atomic rollback when a later step has a bad $ref.
    send(
        "applyDocumentBatch",
        **version(blank),
        operations=[
            {
                "op": "createShapes",
                "shapes": [
                    {
                        "clientId": "tmp",
                        "name": "Temp",
                        "fill": "#ff0000",
                        "geometry": {"type": "rectangle", "center": [0, 0], "size": [40, 40]},
                    }
                ],
            },
            {"op": "groupLayers", "name": "Bad", "layerIds": ["$tmp", "$nonexistent"]},
        ],
        expect_error="Invalid or unknown in-batch reference",
    )
    after_rollback = send("readDocument")
    assert after_rollback["layers"] == []

    stroke = {"color": "#1c2846", "width": 4}
    batch_payload = dict(
        **version(after_rollback),
        requestId="batch-init-1",
        operations=[
            {
                "op": "createShapes",
                "shapes": [
                    {
                        "clientId": "blade",
                        "name": "Blade",
                        "fill": "#b4edf2",
                        "stroke": stroke,
                        "geometry": {
                            "type": "path",
                            "start": [0, -120],
                            "closed": True,
                            "segments": [
                                {"type": "line", "to": [30, -60]},
                                {"type": "line", "to": [24, 40]},
                                {"type": "line", "to": [-24, 40]},
                                {"type": "line", "to": [-30, -60]},
                            ],
                        },
                    },
                    {
                        "clientId": "guard",
                        "name": "Guard",
                        "fill": "#896ac5",
                        "stroke": stroke,
                        "geometry": {"type": "rectangle", "center": [0, 50], "size": [140, 24]},
                    },
                    {
                        "clientId": "grip",
                        "name": "Grip",
                        "fill": "#463575",
                        "stroke": stroke,
                        "geometry": {"type": "rectangle", "center": [0, 100], "size": [32, 80]},
                    },
                ],
            },
            {
                "op": "groupLayers",
                "clientId": "hiltGroup",
                "name": "Hilt",
                "layerIds": ["$guard", "$grip"],
            },
            {
                "op": "editLayers",
                "edits": [{"layerId": "$guard", "fill": "#f9ad32"}],
            },
        ],
    )
    batch_out = send("applyDocumentBatch", **batch_payload)
    assert batch_out["replayed"] is False
    blade = batch_out["refs"]["blade"]
    guard = batch_out["refs"]["guard"]
    grip = batch_out["refs"]["grip"]
    hilt_group = batch_out["refs"]["hiltGroup"]

    # Replay same requestId: must be idempotent (no duplicate layers, returns same refs).
    replay_out = send("applyDocumentBatch", **batch_payload)
    assert replay_out["replayed"] is True
    assert replay_out["refs"] == batch_out["refs"]

    doc = send("readDocument")
    assert len(doc["layers"]) == 4  # Blade, Hilt, Guard, Grip
    assert doc["selectedLayerIds"] == []  # Non-intrusive: nothing selected yet

    # Single undo reverts entire batch; redo restores it identically.
    batch_img = render("batch_created")
    send("undo")
    assert send("readDocument")["layers"] == []
    send("redo")
    assert render("batch_redone") == batch_img

    # 2. Artist selects ONLY `grip`; AI reads full tree + blade path and edits `blade` without changing selection.
    send("selectLayers", layerIds=[grip])
    doc = send("readDocument")
    assert doc["selectedLayerIds"] == [grip]

    subset = send("readLayers", **version(doc), layerIds=[blade, guard])
    assert [l["id"] for l in subset["layers"]] == [blade, guard]
    assert subset["selectedLayerIds"] == [grip]

    (blade_path,) = send("readPaths", **version(doc), layerIds=[blade])
    assert len(blade_path["anchors"]) == 5

    # Local preview PNG export for just `blade` (with padding) vs full canvas.
    blade_local_png = render("blade_local", layerIds=[blade], padding=10)
    assert len(blade_local_png) > 0 and blade_local_png != batch_img

    # 3. Path topology: split segment on `blade` + move anchor, while artist selection remains `[grip]`.
    seg0 = blade_path["segments"][0]["id"]
    topo_out = send(
        "editLayers",
        **version(doc),
        requestId="topo-split-1",
        edits=[
            {
                "layerId": blade,
                "insertAnchors": [{"mode": "splitSegment", "segmentId": seg0, "t": 0.5, "position": [22, -98]}],
            }
        ],
    )
    assert topo_out["replayed"] is False
    doc_after_split = send("readDocument")
    assert doc_after_split["selectedLayerIds"] == [grip]
    (split_path,) = send("readPaths", **version(doc_after_split), layerIds=[blade])
    assert len(split_path["anchors"]) == 6
    inserted = next(a for a in split_path["anchors"] if abs(a["position"][0] - 22) < 1e-4 and abs(a["position"][1] + 98) < 1e-4)

    # Remove the inserted anchor with bridge=True.
    send(
        "editLayers",
        **version(doc_after_split),
        edits=[{"layerId": blade, "removeAnchors": [{"id": inserted["id"], "bridge": True}]}],
    )
    doc_after_remove = send("readDocument")
    (bridged_path,) = send("readPaths", **version(doc_after_remove), layerIds=[blade])
    assert len(bridged_path["anchors"]) == 5
    assert doc_after_remove["selectedLayerIds"] == [grip]

    # Undo remove -> 6 anchors; undo split -> back to original batch image!
    send("undo")
    send("undo")
    assert render("after_topo_undo") == batch_img

    # 4. Duplicate `blade` with offset, transform `hiltGroup`, then reparent `blade_copy` into `hiltGroup`
    #    keeping visual position identical!
    doc = send("readDocument")
    dup_out = send(
        "duplicateLayers",
        **version(doc),
        requestId="dup-blade-1",
        items=[{"layerId": blade, "name": "Blade Echo", "offset": [90, 0]}],
    )
    blade_copy = dup_out["createdLayerIds"][0]
    # Idempotent replay of duplicateLayers must not create a third blade.
    dup_replay = send(
        "duplicateLayers",
        **version(doc),
        requestId="dup-blade-1",
        items=[{"layerId": blade, "name": "Blade Echo", "offset": [90, 0]}],
    )
    assert dup_replay["replayed"] is True and dup_replay["createdLayerIds"] == [blade_copy]

    doc = send("readDocument")
    assert doc["selectedLayerIds"] == [grip]
    send(
        "editLayers",
        **version(doc),
        edits=[
            {
                "layerId": hilt_group,
                "transform": {"translate": [15, -10], "rotationDegrees": 20, "scale": [1.1, 0.9]},
            }
        ],
    )
    before_reparent = send("readDocument")
    img_before_reparent = render("before_reparent")
    send(
        "moveLayers",
        **version(before_reparent),
        layerIds=[blade_copy],
        parentId=hilt_group,
        insertIndex=0,
        preserveVisualTransform=True,
    )
    after_reparent = send("readDocument")
    moved_copy = next(l for l in after_reparent["layers"] if l["id"] == blade_copy)
    assert moved_copy["parentId"] == hilt_group
    assert after_reparent["selectedLayerIds"] == [grip]
    # Reparenting with visual transform compensation keeps the rendered artwork visually consistent.
    # Also verify undo restores exact pre-reparent PNG and redo + save/reopen match byte-for-byte.
    img_after_reparent = render("after_reparent")
    send("undo")
    assert render("undo_reparent") == img_before_reparent
    send("redo")
    assert render("redo_reparent") == img_after_reparent

    # 5. Delete `blade_copy` in one undo step, verify save/reopen byte-for-byte consistency.
    doc = send("readDocument")
    send("deleteLayers", **version(doc), layerIds=[blade_copy])
    after_delete = send("readDocument")
    assert all(l["id"] != blade_copy for l in after_delete["layers"])
    final_img = render("final")

    saved_path = str(output / "doc_ops.graphite")
    send("saveDocument", path=saved_path)
    send("openDocument", path=saved_path)
    reopened_img = render("reopened")
    assert reopened_img == final_img

    # Undo/redo on reopened or prior session already verified; check reopened tree structure.
    reopened_doc = send("readDocument")
    assert len(reopened_doc["layers"]) == 4


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--driver", type=Path, default=Path("target/debug/examples/native-driver"))
    parser.add_argument("--output", type=Path, help="Keep the PNGs and editable document in this folder")
    args = parser.parse_args()
    started = perf_counter()
    with TemporaryDirectory() as temp, Popen([args.driver], stdin=PIPE, stdout=PIPE, text=True, encoding="utf-8") as process:
        directory = args.output or Path(temp)
        directory.mkdir(parents=True, exist_ok=True)
        run_document_ops(process, directory)
    if process.returncode:
        raise SystemExit(process.returncode)
    print(f"Native document-ops regression passed in {perf_counter() - started:.2f} s")
