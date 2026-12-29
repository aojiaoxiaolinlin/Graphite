"""Replay a native editing session. Run from the workspace root after building native-driver."""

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
        return
    if not reply["ok"]:
        raise RuntimeError(f"{command} failed: {reply['error']}")
    result = reply["result"]
    if isinstance(result, dict):
        assert result["geometryPending"] is False
    return result


def version(snapshot):
    return {key: snapshot[key] for key in ("documentId", "revision")}


def sword(process, output):
    def send(command, **fields):
        return request(process, command, **fields)

    def render(name):
        path = output / f"{name}.png"
        send("exportPng", path=str(path))
        return path.read_bytes()

    blank = send("newDocument", name="Sword")
    stroke = {"color": "#1c2846", "width": 5}
    shapes = [
        {"name": "Guard", "fill": "#896ac5", "stroke": stroke, "geometry": {
            "type": "path", "start": [-95, 10], "closed": True, "segments": [
                {"type": "cubic", "control1": [-50, 50], "control2": [50, 50], "to": [95, 10]},
                {"type": "line", "to": [78, 60]},
                {"type": "quadratic", "control": [0, 90], "to": [-78, 60]},
            ]}},
        {"name": "Blade", "fill": "#b4edf2", "stroke": stroke, "geometry": {
            "type": "path", "start": [0, -155], "closed": True, "segments": [
                {"type": "line", "to": [35, -90]}, {"type": "line", "to": [28, 52]},
                {"type": "line", "to": [-28, 52]}, {"type": "line", "to": [-35, -90]},
            ]}},
        {"name": "Grip", "fill": "#463575", "stroke": stroke,
         "geometry": {"type": "rectangle", "center": [0, 116], "size": [38, 114]}},
    ]
    created = send("createShapes", **version(blank), shapes=shapes)
    assert [layer["name"] for layer in created["layers"]] == ["Guard", "Blade", "Grip"]
    guard, blade, grip = [layer["id"] for layer in created["layers"]]
    send("selectLayers", layerIds=[guard])
    manual = send("drag", tool="path", **{"from": [-95, 10], "to": [-110, -11]})
    assert manual["revision"] != created["revision"]
    current = send("selectAll")
    ids = [guard, blade]
    send("readSelectionPaths", **version(created), layerIds=ids, expect_error="Document changed")
    guard_path, blade_path = send("readSelectionPaths", **version(current), layerIds=ids)
    assert [-110, -11] in [point["position"] for point in guard_path["anchors"]]
    before = render("manual")

    tip = min(blade_path["anchors"], key=lambda point: point["position"][1])
    left = next(s for s in blade_path["segments"] if s["endId"] == tip["id"])
    right = next(s for s in blade_path["segments"] if s["startId"] == tip["id"])
    edits = [
        {"layerId": guard, "fill": "#f9ad32"},
        {"layerId": blade, "anchors": [{"id": tip["id"], "position": [0, -192]}], "segments": [
            {"id": left["id"], "controls": [[-35, -122], [-16, -165]]},
            {"id": right["id"], "controls": [[16, -165], [35, -122]]},
        ]},
    ]
    changed = send("editSelectedLayers", **version(current), edits=edits)
    assert changed["layers"][0]["fill"]["color"] == "#f9ad32"
    assert changed["layers"][1]["documentBounds"][0][1] == -192
    assert changed["layers"][2]["id"] == grip
    assert changed["layers"][2] == current["layers"][2]
    paths = send("readSelectionPaths", **version(changed), layerIds=ids)
    assert paths[0] == guard_path
    controls = {segment["id"]: segment["controls"] for segment in paths[1]["segments"]}
    for segment in edits[1]["segments"]:
        assert controls[segment["id"]] == segment["controls"]
    after = render("edited")
    assert before != after
    undone = send("undo")
    assert undone["revision"] == current["revision"]
    undo_image = render("undone")
    assert undo_image == before
    redone = send("redo")
    assert redone["revision"] == changed["revision"]
    redo_image = render("redone")
    assert redo_image == after

    document = str(output / "sword.graphite")
    send("saveDocument", path=document)
    opened = send("openDocument", path=document)
    assert opened["documentId"] != changed["documentId"]
    reopened = send("selectAll")
    restored_paths = send("readSelectionPaths", **version(reopened), layerIds=ids)
    assert restored_paths == paths
    restored_image = render("reopened")
    assert restored_image == after

    # The caller can list the targets in reverse order without changing how the layers paint.
    grouped = send("groupSelection", **version(reopened), name="Sword", layerIds=[grip, blade, guard])
    (group,) = grouped["layers"]
    assert group["name"] == "Sword" and group["childIds"] == [guard, blade, grip]
    grouped_image = render("grouped")
    assert grouped_image == after
    ungrouped = send("undo")
    assert ungrouped["revision"] == reopened["revision"]
    redone = send("redo")
    assert redone["revision"] == grouped["revision"]

    send("selectLayers", layerIds=[group["id"]])
    send("editSelection", **version(redone), layerIds=[group["id"]], transform={"translate": [20, 15]})
    members = send("selectLayers", layerIds=group["childIds"])
    assert [layer["id"] for layer in members["layers"]] == group["childIds"]
    assert all(layer["parentId"] == group["id"] for layer in members["layers"])
    moved_paths = send("readSelectionPaths", **version(members), layerIds=ids)
    for original, translated in zip(paths, moved_paths):
        assert translated["anchors"] == [
            {"id": point["id"], "position": [point["position"][0] + 20, point["position"][1] + 15]}
            for point in original["anchors"]
        ]

    moved_tip = {"id": tip["id"], "position": [20, -185]}
    adjusted = send("editSelectedLayers", **version(members), edits=[{"layerId": blade, "anchors": [moved_tip]}])
    assert adjusted["layers"][1]["documentBounds"][0][1] == -185
    grouped_document = str(output / "grouped.graphite")
    send("saveDocument", path=grouped_document)
    send("openDocument", path=grouped_document)
    restored = send("selectAll")
    assert restored["layers"][0]["name"] == "Sword"
    assert restored["layers"][0]["childIds"] == group["childIds"]
    restored_paths = send("readSelectionPaths", **version(restored), layerIds=ids)
    assert restored_paths[0] == moved_paths[0] and moved_tip in restored_paths[1]["anchors"]


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--driver", type=Path, default=Path("target/debug/examples/native-driver"))
    parser.add_argument("--output", type=Path, help="Keep the PNGs and editable document in this folder")
    args = parser.parse_args()
    started = perf_counter()
    with TemporaryDirectory() as temp, Popen([args.driver], stdin=PIPE, stdout=PIPE, text=True, encoding="utf-8") as process:
        directory = args.output or Path(temp)
        directory.mkdir(parents=True, exist_ok=True)
        sword(process, directory)
    if process.returncode:
        raise SystemExit(process.returncode)
    print(f"Native sword scenario passed in {perf_counter() - started:.2f} s")
