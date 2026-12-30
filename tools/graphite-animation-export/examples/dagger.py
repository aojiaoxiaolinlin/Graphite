"""Author the layered dagger fixture via the same stdio calls as the Graphite MCP test."""
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "graphite-mcp/tests"))
from e2e_mcp import McpClient, version


def shape(name, fill, geometry, width=0):
    obj = dict(name=name, clientId=name, fill="#" + fill, geometry=geometry)
    if width:
        obj["stroke"] = dict(color="#191c45", width=width)
    return obj


def path(name, color, start, *edges, width=0):
    segments = []
    for edge in edges:
        if len(edge) == 2:
            segments.append(dict(type="line", to=edge))
        elif len(edge) == 4:
            segments.append(dict(type="quadratic", control=edge[:2], to=edge[2:]))
        else:
            segments.append(dict(type="cubic", control1=edge[:2], control2=edge[2:4], to=edge[4:]))
    return shape(name, color, dict(type="path", start=start, segments=segments, closed=True), width)


def orb(name, color, center, radius, width=0):
    return shape(name, color, dict(type="circle", center=center, radius=radius), width)


# Top to bottom inside each group. The sword's coordinates are relative to the grip.
parts = {
    "sword": [
        orb("spark", "eefffc", (-2, -49), 3),
        orb("jewel", "10cabd", (0, -47), 9, 3),
        path("wing", "fff1ae", (-47, -63), (0, -49), (47, -63), (36, -53), (0, -44), (-36, -53)),
        path("guard", "e79548", (-54, -70), (-36, -59, -15, -63, 0, -56), (15, -63, 36, -59, 54, -70),
             (40, -44), (12, -39), (8, -34), (-8, -34), (-12, -39), (-40, -44), width=3),
        path("inlay", "f4ffff", (0, -207), (6, -159), (2, -83), (-4, -72), (-6, -159)),
        path("facet", "2573ac", (0, -232), (19, -168), (14, -54), (-4, -54), (2, -156)),
        path("steel", "81e6ee", (0, -236), (21, -170), (16, -51), (-16, -51), (-21, -170), width=4),
        path("wrap", "9d83ec", (-8, -29), (8, -35), (8, -29), (-8, -23)),
        orb("stud", "ffe7a2", (0, 44), 6),
        orb("pommel", "eea252", (0, 44), 13, 3),
        shape("grip", "493581", dict(type="rectangle", center=[0, 0], size=[19, 84]), 3),
    ],
    "arm": [
        path("thumb", "ffbc8a", (265, 315), (270, 301, 283, 304), (300, 311), (301, 320, 281, 315), (276, 322), width=2),
        path("hand", "dd7567", (245, 313), (260, 313), (270, 301, 283, 304), (297, 306), (306, 325, 292, 336), (251, 332), width=3),
    ],
    "sleeve": [
        path("band", "ffc268", (230, 302), (249, 299), (254, 340), (230, 340), width=3),
        path("fold", "916de9", (149, 298), (188, 301, 206, 305, 231, 306), (175, 317)),
        path("cloth", "49338b", (135, 288), (180, 290, 222, 307, 240, 303), (245, 338), (189, 355, 143, 350), (125, 324, 135, 288), width=4),
    ],
    "smear": [
        path("flash", "fff5c8", (159, 258), (223, 280, 250, 308), (211, 294)),
        path("sweep", "9d6bee", (118, 248), (200, 257, 236, 281, 259, 311), (251, 340), (184, 352, 149, 328), (181, 329), (117, 296), (159, 301), width=3),
    ],
    "flame": [
        path("hot", "bcfff9e0", (277, 98), (253, 65, 282, 68, 280, 44), (308, 82, 282, 81, 282, 99)),
        path("fire", "16beb4bb", (268, 135), (201, 70, 290, 89, 269, 27), (307, 45, 275, 85, 314, 62), (299, 126), (287, 114), (268, 135)),
    ],
    "glow": [
        path("halo", "19d9e1", (242, 115), (277, 50), (323, 111), (306, 242), (259, 242)),
        orb("ember", "14b9d4b7", (308, 36), 5),
    ],
}

parts["glow"][0].update(opacity=0.32, blendMode="Screen")
facet = next(layer for layer in parts["sword"] if layer["name"] == "facet")
facet["fill"] = {
    "gradientType": "linear", "start": [0, -232], "end": [0, -54],
    "stops": [{"position": 0, "color": "#2c99be"}, {"position": 1, "color": "#1e4f96"}],
}


def generate(binary, destination):
    client = McpClient(binary)
    try:
        client.request("initialize", {"protocolVersion": "2025-03-26", "capabilities": {}, "clientInfo": {"name": "dagger", "version": "1"}})
        client.notify("notifications/initialized")
        doc, _ = client.call_tool("new_document", {"name": "Dagger"})
        for name, shapes in parts.items():
            ops = [dict(op="createShapes", shapes=shapes)]
            if name == "sword":
                ops.append(dict(op="addProceduralModifier", layerId="$wrap", modifier=dict(type="repeatArray", spacing=[0, 11], count=6)))
            ops.append(dict(op="groupLayers", name=name, clientId=name, layerIds=["$" + s["name"] for s in shapes]))
            doc, _ = client.call_tool("apply_document_batch", {**version(doc), "operations": ops})
        doc, _ = client.call_tool("read_document")
        sword = next(layer for layer in doc["layers"] if layer["name"] == "sword")
        client.call_tool("edit_layers", {**version(doc), "edits": [{"layerId": sword["id"], "transform": {"translate": [282, 320]}}]})
        client.call_tool("save_document", {"path": str(destination)})
    finally:
        client.close()


if __name__ == "__main__":
    generate(Path(sys.argv[1]), Path(sys.argv[2]))
