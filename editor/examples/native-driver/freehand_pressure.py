"""Regression test for pressure-sensitive variable-width freehand closed contours (AOJIAO-16).

Verifies on the exact same trajectory with different pressure curves (constant vs spindle vs taper):
- Expected thickness modulation across pressure zones
- Strictly closed, finite Bezier path geometry
- Anchor editing by ID + single-step undo/redo restoration
- .graphite (GDD & legacy JSON) save/reopen exact path data and byte-for-byte PNG consistency
- Fallback to open uniform-width stroked path when pressure is absent (regular mouse)
"""

import argparse
from collections import Counter
from math import isfinite, pi, sin
from pathlib import Path
from subprocess import PIPE, Popen
from tempfile import TemporaryDirectory
from zipfile import ZipFile

from document_ops import request, version
from procedural_sword import default_binary


def sample_cubic(p0, p1, p2, p3, steps=24):
    pts = []
    for i in range(steps):
        t = i / steps
        s = 1.0 - t
        x = s**3 * p0[0] + 3 * s**2 * t * p1[0] + 3 * s * t**2 * p2[0] + t**3 * p3[0]
        y = s**3 * p0[1] + 3 * s**2 * t * p1[1] + 3 * s * t**2 * p2[1] + t**3 * p3[1]
        pts.append((x, y))
    return pts


def sample_layer_path(layer_path):
    anchors = {a["id"]: a["position"] for a in layer_path["anchors"]}
    pts = []
    for seg in layer_path["segments"]:
        start = anchors[seg["startId"]]
        end = anchors[seg["endId"]]
        controls = seg["controls"]
        if len(controls) == 2:
            pts.extend(sample_cubic(start, controls[0], controls[1], end))
        elif len(controls) == 1:
            c = controls[0]
            for i in range(16):
                t = i / 16
                s = 1.0 - t
                pts.append(
                    (
                        s * s * start[0] + 2 * s * t * c[0] + t * t * end[0],
                        s * s * start[1] + 2 * s * t * c[1] + t * t * end[1],
                    )
                )
        else:
            for i in range(12):
                t = i / 12
                pts.append((start[0] + (end[0] - start[0]) * t, start[1] + (end[1] - start[1]) * t))
    return pts


def band_thickness(pts, x_min, x_max):
    ys = [y for (x, y) in pts if x_min <= x <= x_max]
    assert ys, f"No sampled contour points in x-band [{x_min}, {x_max}]"
    return max(ys) - min(ys)


def assert_all_finite(layer_path):
    for anchor in layer_path["anchors"]:
        assert all(isfinite(v) for v in anchor["position"]), anchor
    for seg in layer_path["segments"]:
        for ctrl in seg["controls"]:
            assert all(isfinite(v) for v in ctrl), seg


def is_single_closed_loop(layer_path):
    anchors = {a["id"] for a in layer_path["anchors"]}
    segments = layer_path["segments"]
    if len(anchors) < 3 or len(segments) != len(anchors):
        return False
    out_deg = Counter(seg["startId"] for seg in segments)
    in_deg = Counter(seg["endId"] for seg in segments)
    if any(out_deg[a] != 1 or in_deg[a] != 1 for a in anchors):
        return False
    next_of = {seg["startId"]: seg["endId"] for seg in segments}
    start = segments[0]["startId"]
    curr = start
    visited = set()
    for _ in range(len(anchors)):
        if curr in visited:
            return False
        visited.add(curr)
        curr = next_of[curr]
    return curr == start and len(visited) == len(anchors)


def is_open_path(layer_path):
    segments = layer_path["segments"]
    anchors = {a["id"] for a in layer_path["anchors"]}
    if len(segments) != len(anchors) - 1:
        return False
    deg = Counter()
    for seg in segments:
        deg[seg["startId"]] += 1
        deg[seg["endId"]] += 1
    endpoints = [a for a in anchors if deg[a] == 1]
    return len(endpoints) == 2


def make_trajectory(y, pressure_fn, count=41):
    points = []
    for i in range(count):
        t = i / (count - 1)
        pt = {"position": [40.0 + t * 240.0, y]}
        if pressure_fn is not None:
            pt["pressure"] = pressure_fn(t)
        points.append(pt)
    return points


def run(process, output):
    def send(command, **fields):
        return request(process, command, **fields)

    def read_paths(ids):
        doc = send("readDocument")
        return send("readPaths", **version(doc), layerIds=ids)

    def write(command, **fields):
        return send(command, **version(send("readDocument")), **fields)

    def render(name):
        path = output / f"{name}.png"
        send("exportPng", path=str(path), bounds=[[0, 0], [320, 320]])
        return path.read_bytes()

    send("newDocument", name="FreehandPressure")

    # 1. Draw the same horizontal trajectory with 3 distinct pressure profiles + 1 regular mouse stroke.
    curves = [
        ("constant", 60.0, lambda _t: 0.5),
        ("spindle", 130.0, lambda t: 0.1 + 0.9 * sin(t * pi)),
        ("taper", 200.0, lambda t: 1.0 - 0.9 * t),
    ]
    layer_ids = {}
    for label, y, pressure_fn in curves:
        send("freehandStroke", points=make_trajectory(y, pressure_fn), lineWeight=24.0, smooth=True, pressureWidth=True)
        selected = send("readDocument")["selectedLayerIds"]
        assert len(selected) == 1, f"{label} should select its created layer"
        layer_ids[label] = selected[0]

    # Regular mouse stroke (no pressure): must remain an open stroked path.
    send("freehandStroke", points=make_trajectory(270.0, None), lineWeight=8.0, smooth=True, pressureWidth=True)
    mouse_layer_id = send("readDocument")["selectedLayerIds"][0]

    all_ids = [*layer_ids.values(), mouse_layer_id]
    by_layer = {entry["layerId"]: entry for entry in read_paths(all_ids)}

    for label, layer_id in layer_ids.items():
        lp = by_layer[layer_id]
        assert is_single_closed_loop(lp), f"{label}: variable-width contour must be a single strictly closed loop"
        assert len(lp["anchors"]) >= 4
        assert_all_finite(lp)

    assert is_open_path(by_layer[mouse_layer_id]), "Mouse stroke without pressure must remain an open path"

    # 2. Verify width variation on the same trajectory across the 3 pressure curves.
    c_pts = sample_layer_path(by_layer[layer_ids["constant"]])
    c_left = band_thickness(c_pts, 65, 95)
    c_mid = band_thickness(c_pts, 145, 175)
    c_right = band_thickness(c_pts, 225, 255)
    assert abs(c_left - c_mid) < 1.0 and abs(c_mid - c_right) < 1.0, (c_left, c_mid, c_right)

    s_pts = sample_layer_path(by_layer[layer_ids["spindle"]])
    s_left = band_thickness(s_pts, 50, 70)
    s_mid = band_thickness(s_pts, 145, 175)
    s_right = band_thickness(s_pts, 250, 270)
    assert s_mid > s_left * 1.8 and s_mid > s_right * 1.8, (s_left, s_mid, s_right)

    t_pts = sample_layer_path(by_layer[layer_ids["taper"]])
    t_left = band_thickness(t_pts, 50, 75)
    t_mid = band_thickness(t_pts, 145, 175)
    t_right = band_thickness(t_pts, 245, 270)
    assert t_left > t_mid * 1.2 and t_mid > t_right * 1.4, (t_left, t_mid, t_right)

    # 3. Edit a contour anchor directly by ID, verify movement, then single-step undo & redo.
    spindle_id = layer_ids["spindle"]
    spindle_before = by_layer[spindle_id]
    anchor_to_move = spindle_before["anchors"][0]
    moved_pos = [anchor_to_move["position"][0], anchor_to_move["position"][1] - 18.0]

    before_edit_png = render("before_edit")
    write(
        "editLayers",
        edits=[{"layerId": spindle_id, "anchors": [{"id": anchor_to_move["id"], "position": moved_pos}]}],
    )
    (after_edit_lp,) = read_paths([spindle_id])
    after_anchor = next(a for a in after_edit_lp["anchors"] if a["id"] == anchor_to_move["id"])
    assert abs(after_anchor["position"][1] - moved_pos[1]) < 1e-4, (after_anchor, moved_pos)
    after_edit_png = render("after_edit")
    assert after_edit_png != before_edit_png

    send("undo")
    (undone_lp,) = read_paths([spindle_id])
    assert undone_lp == spindle_before
    assert render("after_undo") == before_edit_png

    send("redo")
    (redone_lp,) = read_paths([spindle_id])
    assert redone_lp == after_edit_lp
    assert render("after_redo") == after_edit_png

    # 4. Save .graphite (GDD + embedded legacy JSON), reopen both, verify exact path data & PNG bytes.
    expected_paths = read_paths(all_ids)
    expected_png = render("before_save")

    saved = output / "freehand_pressure.graphite"
    send("saveDocument", path=str(saved))
    legacy = output / "freehand_pressure_legacy.graphite"
    with ZipFile(saved) as archive:
        legacy.write_bytes(archive.read("legacy.graphite"))

    for project in (saved, legacy):
        send("openDocument", path=str(project))
        reopened_paths = read_paths(all_ids)
        assert reopened_paths == expected_paths, f"Path mismatch after reopening {project.name}"
        assert render(f"reopened_{project.stem}") == expected_png, f"PNG mismatch after reopening {project.name}"

    print(
        f"PASS freehand_pressure: constant=({c_left:.2f},{c_mid:.2f},{c_right:.2f}) "
        f"spindle=({s_left:.2f},{s_mid:.2f},{s_right:.2f}) "
        f"taper=({t_left:.2f},{t_mid:.2f},{t_right:.2f})"
    )


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", type=Path, default=default_binary())
    args = parser.parse_args()
    with TemporaryDirectory(prefix="graphite-freehand-") as tmp:
        output = Path(tmp)
        with Popen([str(args.binary)], stdin=PIPE, stdout=PIPE, text=True) as process:
            run(process, output)
            process.stdin.close()
            assert process.wait() == 0


if __name__ == "__main__":
    main()
