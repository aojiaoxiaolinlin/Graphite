"""Replay shared sword edits in the editor and compare fixed, disjoint PNG crops."""

import argparse
from math import isclose, pi
from pathlib import Path
from subprocess import PIPE, Popen
from tempfile import TemporaryDirectory
from zipfile import ZipFile

from document_ops import request, version
from procedural_sword import default_binary


SAMPLE = Path(__file__).resolve().parents[3] / "tools/graphite-mcp/examples/animation_sword_sample.graphite"


def run(process, output):
    def send(command, **fields):
        return request(process, command, **fields)

    def write(command, **fields):
        return send(command, **version(send("readDocument")), **fields)

    def edit(op, **fields):
        return write("editSymbol", operation={"op": op, **fields})

    def render(label, x=None):
        path = output / f"{label}.png"
        bounds = {} if x is None else {"bounds": [[x - 110, -270], [x + 110, 250]]}
        send("exportPng", path=str(path), **bounds)
        return path.read_bytes()

    send("openDocument", path=str(SAMPLE))
    original = send("readDocument")
    layers = {layer["name"]: layer["id"] for layer in original["layers"]}
    sword, blade = layers["sword"], layers["blade"]
    create = dict(**version(original), requestId="sword", operation={"op": "createDefinition", "layerId": sword, "origin": [0, 120]})
    definition = send("editSymbol", **create)["refs"]["definitionId"]
    replay = send("editSymbol", **create)
    assert replay["replayed"] and replay["refs"]["definitionId"] == definition
    send("editSymbol", **version(original), operation=create["operation"], expect_error="Document changed")
    blank = render("empty", -400)
    left, right = [
        edit("placeInstance", definitionId=definition, name=name, transform={"translation": [x, 0]})
        for name, x in [("left", -400), ("right", 400)]
    ]
    left_layer, right_layer = left["createdLayerIds"][0], right["createdLayerIds"][0]
    assert len(send("readDocument")["layers"]) == len(original["layers"]) + 2
    invalid = [{"layerId": blade, "fill": "#ff0000"}, {"layerId": layers["flame"], "fill": "#ff0000"}]
    prior = send("readSymbols")
    write("editSymbol", operation={"op": "editDefinition", "definitionId": definition, "edits": invalid}, expect_error="outside definition")
    assert send("readSymbols") == prior
    before_left = render("before_left", -400)
    before_right = render("before_right", 400)
    assert blank not in (before_left, before_right)

    edit("editDefinition", definitionId=definition, edits=[{"layerId": blade, "fill": "#c62a64"}])
    recolored = render("shared_left", -400)
    assert recolored not in (blank, before_left)
    assert render("shared_right", 400) not in (blank, before_right)
    right_id = right["refs"]["instanceId"]
    edit("editInstance", instanceId=right_id, transform={"translation": [500, 0]})
    moved = render("moved_right", 500)
    bounds = {layer["id"]: layer["documentBounds"] for layer in send("readDocument")["layers"]}
    assert bounds[right_layer] == [[404, -252], [596, 236]]
    assert moved != blank and render("stationary_left", -400) == recolored
    edit("editInstance", instanceId=right_id, opacity=0.4)
    faded = render("faded", 500)
    assert faded not in (blank, moved) and render("opaque", -400) == recolored
    send("undo")
    assert render("undo", 500) == moved
    send("redo")
    assert render("redo", 500) == faded

    write("editLayers", edits=[{"layerId": layer, "name": "renamed"} for layer in [sword, blade, left_layer, right_layer]])
    write("moveLayers", layerIds=[left_layer], insertIndex=0)
    write("moveLayers", layerIds=[blade], parentId=sword, insertIndex=0)
    reordered = send("readDocument")["layers"]
    by_id = {layer["id"]: layer for layer in reordered}
    assert reordered[0]["id"] == left_layer and by_id[sword]["childIds"][0] == blade
    assert all(by_id[layer]["name"] == "renamed" for layer in [sword, blade, left_layer, right_layer])
    scene = render("scene")
    symbols = send("readSymbols")
    instances = {instance["id"]: instance for instance in symbols["instances"]}
    assert set(instances) == {left["refs"]["instanceId"], right_id}
    assert all(instance["definitionId"] == definition for instance in instances.values())
    assert instances[right_id]["opacity"] == 0.4 and instances[right_id]["transform"]["translation"] == [500, 0]
    assert instances[left["refs"]["instanceId"]]["opacity"] is None
    saved = output / "symbols.graphite"
    send("saveDocument", path=str(saved))
    legacy = output / "legacy.graphite"
    with ZipFile(saved) as archive:
        legacy.write_bytes(archive.read("legacy.graphite"))
    for project in (legacy, saved):
        send("openDocument", path=str(project))
        reopened = send("readSymbols")
        for key in ("definitions", "instances"):
            assert reopened[key] == symbols[key]
        assert render(f"reopened_{project.stem}") == scene
        assert [layer["id"] for layer in send("readDocument")["layers"]] == [layer["id"] for layer in reordered]
    reopened_left = render("reopened_left", -400)
    reopened_right = render("reopened_right", 500)
    edit("editDefinition", definitionId=definition, edits=[{"layerId": blade, "fill": "#51b4dd"}])
    assert render("edited_left", -400) != reopened_left and render("edited_right", 500) != reopened_right

    # Ordinary layer commands must keep the local symbol metadata and undo history in sync.
    write("editLayers", edits=[{"layerId": right_layer, "opacity": 0.6, "transform": {"translate": [25, 0]}}])
    modified = next(i for i in send("readSymbols")["instances"] if i["id"] == right_id)
    assert modified["transform"]["translation"] == [525, 0] and modified["opacity"] == 0.6
    send("undo")
    assert send("readSymbols")["instances"] == symbols["instances"]

    # A quarter turn around the grip (0, 120) sends the tip to the right.
    edit("editInstance", instanceId=right_id, transform={"translation": [700, 0], "rotation": pi / 2})
    rotated = next(layer for layer in send("readDocument")["layers"] if layer["id"] == right_layer)
    for corner, expected in zip(rotated["documentBounds"], [[584, 24], [1072, 216]]):
        assert all(isclose(value, target) for value, target in zip(corner, expected))
    send("undo")

    # An instance inside another source group contributes a real nested reference.
    glow = edit("createDefinition", layerId=layers["glow"])["refs"]["definitionId"]
    before_nesting = render("before_nesting", -400)
    edit("placeInstance", definitionId=glow, parentId=sword)
    assert render("nested", -400) != before_nesting
    prior = send("readSymbols")
    assert any(i["parentDefinitionId"] == definition and i["definitionId"] == glow for i in prior["instances"])
    sword_label, glow_label = f"sword [{definition}]", f"glow [{glow}]"
    first, second = (sword_label, glow_label) if int(definition) < int(glow) else (glow_label, sword_label)
    for parent, chain in [(sword, [sword_label, sword_label]), (layers["glow"], [first, second, first])]:
        write("editSymbol", operation={"op": "placeInstance", "definitionId": definition, "parentId": parent},
              expect_error="Symbol reference cycle: " + " -> ".join(chain))
        assert send("readSymbols") == prior
    write("moveLayers", layerIds=[left_layer], parentId=layers["glow"], expect_error="Symbol reference cycle")
    write("deleteLayers", layerIds=[sword], expect_error="still referenced")
    assert send("readSymbols") == prior
    write("deleteLayers", layerIds=[right_layer])
    assert right_id not in {i["id"] for i in send("readSymbols")["instances"]}
    send("undo")
    assert send("readSymbols")["instances"] == prior["instances"]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--driver", type=Path, default=default_binary())
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()
    with TemporaryDirectory() as temporary, Popen([str(args.driver)], stdin=PIPE, stdout=PIPE, text=True) as process:
        output = args.output or Path(temporary)
        output.mkdir(parents=True, exist_ok=True)
        run(process, output)
    assert process.returncode == 0
    print("PASS: shared sword, local transform and opacity, undo/redo, rename, reorder, GDD/JSON reopen and cycle chains")


if __name__ == "__main__":
    main()
