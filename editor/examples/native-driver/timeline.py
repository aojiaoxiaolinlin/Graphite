"""Bind the swing fixture to real symbol layers, then exercise timeline edits over JSON Lines."""

import argparse
from copy import deepcopy
import json
from pathlib import Path
from subprocess import PIPE, Popen
from tempfile import TemporaryDirectory
from zipfile import ZipFile

from document_ops import request, version
from procedural_sword import default_binary
from symbols import SAMPLE


SWING = Path(__file__).resolve().parents[2] / "src/messages/portfolio/document/storage_tests/fixtures/swing.graphite"


def run(process, output):
    def send(command, **fields):
        return request(process, command, **fields)

    def write(command, **fields):
        return send(command, **version(send("readDocument")), **fields)

    def symbol(op, **fields):
        return write("editSymbol", operation={"op": op, **fields}).get("refs", {})

    def reject(command, code, **fields):
        print(json.dumps({"type": command, **fields}), file=process.stdin, flush=True)
        reply = json.loads(process.stdout.readline())
        assert not reply["ok"] and reply["code"] == code, reply

    def crop(x):
        path = output / "sword.png"
        send("exportPng", path=str(path), bounds=[[x - 110, -270], [x + 110, 250]])
        return path.read_bytes()

    send("openDocument", path=str(SAMPLE))
    write("applyDocumentBatch", operations=[
        {"op": "createShapes", "shapes": [{"clientId": "grip", "name": "grip", "fill": "#eaad80",
                                          "geometry": {"type": "circle", "center": [0, 120], "radius": 10}}]},
        {"op": "groupLayers", "name": "hand", "layerIds": ["$grip"]},
    ])
    layers = {layer["name"]: layer["id"] for layer in send("readDocument")["layers"]}
    redraw = write("duplicateLayers", items=[{"layerId": layers["smear"], "name": "redrawn", "offset": [0, 0]}])["createdLayerIds"][0]
    write("editLayers", edits=[{"layerId": redraw, "fill": "#fb6243"}])
    sources = {1: "arm", 2: "hand", 3: "sword", 4: "glow"}
    definitions = {key: int(symbol("createDefinition", layerId=layers[name])["definitionId"]) for key, name in sources.items()}
    fixture = json.loads(SWING.read_text())["animation"]
    instances = {}
    for key in (40, 30, 20, 10, 11):
        placement = fixture["instances"][str(key)]
        if "parentDefinitionId" in placement:
            placement["parentId"] = layers[sources[placement["parentDefinitionId"]]]
        else:
            placement["transform"] = {"translation": [-400 if key == 10 else 400, 0]}
        refs = symbol("placeInstance", definitionId=str(definitions[placement["definitionId"]]),
                      parentId=placement.get("parentId"), transform=placement.get("transform", {}))
        instances[key] = int(refs["instanceId"])
    left, right = instances[10], instances[11]

    operations = []
    drawings = {1: {"sleeve": layers["sleeve"], "smear": layers["smear"], "redrawn": redraw},
                3: {"steel": layers["blade"]}, 4: {"lit": layers["glow_aura"]}}
    for key, definition in definitions.items():
        rig = fixture["definitions"][str(key)]["rig"]
        if key in drawings:
            rig["slots"][0]["attachments"] = {name: int(layer) for name, layer in drawings[key].items()}
        operations.append({"op": "setRig", "definitionId": definition, "rig": rig})
    for key, clip in fixture["clips"].items():
        clip["definitionId"] = definitions[clip["definitionId"]]
        for child in clip.get("children", []):
            child["instance"] = instances[child["instance"]]
        for channel in clip.get("channels", []):
            target = channel["target"]
            if "instance" in target:
                target["instance"] = instances[target["instance"]]
        operations.append({"op": "putClip", "clipId": int(key), "clip": clip})
    for actor in (left, right):
        operations.append({"op": "bindInstance", "instanceId": actor, "clipId": 101})
    operations.append({"op": "setOverrides", "instanceId": right, "parameters": {"wind": 2}})
    setup = dict(**version(send("readTimeline")), requestId="bind-swing", operations=operations)
    send("editTimeline", **setup)
    assert send("editTimeline", **setup)["replayed"]
    reject("editTimeline", "StaleDocument", **version(setup), operations=operations)

    def pose(actor, tick, **fields):
        return send("sampleTimeline", instanceId=actor, tick=tick, **fields)

    def markers(start, end):
        return send("timelineMarkers", clipId=101, **{"from": start, "to": end})

    ticks = (11000, 12000, 13000, 14000, 20000)
    original = {actor: [pose(actor, tick) for tick in ticks] for actor in (left, right)}
    for actor in (left, right):
        frames = original[actor]
        assert [p[0]["slots"][0]["attachment"] for p in frames] == ["sleeve", "smear", "smear", "sleeve", "sleeve"]
        assert [p[3]["tick"] for p in frames] == [4000, 5000, 0, 1000, 1000]
        assert [pose(actor, tick) for tick in reversed(ticks)] == frames[::-1]
        assert frames[1][2]["slots"][0]["layerId"] == int(layers["blade"])
        assert frames[1][2]["joints"]["flame"]["local"]["rotation"] == (0.25 if actor == left else 0.5)
    frozen = pose(left, 12000, clocks={"flame": 6000})
    assert frozen[2]["joints"]["tip"] == original[left][1][2]["joints"]["tip"]
    assert frozen[2]["joints"]["flame"]["local"]["rotation"] == 0.125
    assert markers(11000, 14000) == [{"name": "sword_pass", "tick": 12000}]
    assert not markers(12000, 12000)

    state = send("readTimeline")
    invalid = deepcopy(fixture["clips"]["101"])
    invalid["exposures"].append({"slot": "armArt", "start": 13000, "end": 15000, "attachment": None})
    reject("editTimeline", "InvalidExposure", **version(state), operations=[
        {"op": "setOverrides", "instanceId": right, "parameters": {"wind": 0}},
        {"op": "putClip", "clipId": 101, "clip": invalid},
    ])
    reject("sampleTimeline", "InvalidTick", instanceId=left, tick=2**32)
    reject("editTimeline", "InvalidReference", **version(state), operations=[{"op": "bindInstance", "instanceId": left, "clipId": 999}])
    write("deleteLayers", layerIds=[redraw], expect_error="still referenced")
    assert send("readTimeline") == state

    before = [crop(x) for x in (-400, 400)]
    symbol("editDefinition", definitionId=str(definitions[3]), edits=[{"layerId": layers["blade"], "fill": "#c62a64"}])
    after = [crop(x) for x in (-400, 400)]
    assert all(old != new for old, new in zip(before, after))
    path = [instances[key] for key in (20, 30, 40)]
    write("editTimeline", operations=[{"op": "setOverrides", "instanceId": right, "offsets": [{"path": path, "offset": 0}]}])
    expected = {actor: [pose(actor, tick) for tick in ticks] for actor in (left, right)}
    assert expected[left] == original[left]
    assert [p[:3] for p in expected[right]] == [p[:3] for p in original[right]]
    assert [p[3]["tick"] for p in expected[right]] == [3000, 4000, 5000, 0, 0]
    stored = send("readTimeline")["animation"]
    write("editTimeline", operations=[{"op": "redrawFrame", "clipId": 101, "slot": "armArt", "tick": 12000, "attachment": "redrawn"}])
    assert pose(left, 12000)[0]["slots"][0]["layerId"] == int(redraw)
    assert pose(left, 13000) == expected[left][2]
    send("undo")
    assert send("readTimeline")["animation"] == stored
    saved = output / "swing.graphite"
    send("saveDocument", path=str(saved))
    legacy = output / "legacy.graphite"
    with ZipFile(saved) as archive:
        legacy.write_bytes(archive.read("legacy.graphite"))
    for project in (saved, legacy):
        send("openDocument", path=str(project))
        assert send("readTimeline")["animation"] == stored
        assert [crop(x) for x in (-400, 400)] == after
        for actor in (left, right):
            assert [pose(actor, tick) for tick in ticks] == expected[actor]
        assert markers(11000, 14000) == [{"name": "sword_pass", "tick": 12000}]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--driver", type=Path, default=default_binary())
    args = parser.parse_args()
    with TemporaryDirectory() as output, Popen([str(args.driver)], stdin=PIPE, stdout=PIPE, text=True) as process:
        run(process, Path(output))
    assert process.returncode == 0
    print("PASS: nested swing, shared artwork, independent inputs, markers, redraw undo, GDD and legacy JSON")


if __name__ == "__main__":
    main()
