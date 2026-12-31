#!/usr/bin/env python3
"""Drive a live egui window. See PROGRESS.md (AOJIAO-28, AOJIAO-40, AOJIAO-48) for the builds."""

import argparse
from bisect import bisect_left
from collections import defaultdict, deque
from contextlib import ExitStack, closing
import json
import math
import os
from pathlib import Path
import statistics
import subprocess
import sys
from tempfile import TemporaryDirectory
import time

from e2e_desktop_ipc import (
    BETWEEN, McpStdioClient, RawDesktopIpcClient, default_target_dir, version,
    wait_for_discovery, wait_for_document_ready, wait_geometry_settled,
)


DURATION = 12 * 24000
RATES = {"pen": 120, "scrub": 60, "mcp": 20}
CASES = [*RATES, "ai_pen", "ai_scrub"]


if os.name == "nt":
    import ctypes
    import socket
    import psutil

    # Python < 3.13 uses the coarse system clock. Match Rust SystemTime's precise FILETIME.
    def wall_time_ns():
        timestamp = ctypes.c_uint64()
        ctypes.windll.kernel32.GetSystemTimePreciseAsFileTime(ctypes.byref(timestamp))
        return (timestamp.value - 116444736000000000) * 100

    class WindowsBenchClient(RawDesktopIpcClient):
        """The isolated Windows benchmark build publishes a loopback port in the socket file."""

        def __init__(self, socket_path, token):
            self.token = token
            self.sock = socket.create_connection(("127.0.0.1", int(socket_path.read_text())), timeout=30)
            self.sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
            self.rfile = self.sock.makefile("r", encoding="utf-8")
            self.wfile = self.sock.makefile("w", encoding="utf-8", newline="\n")
            self._next_id = 1

    def configure_window(directory):
        # The fixture maps XDG_DATA_HOME into the temporary directory, including on Windows.
        profile = directory / "data" / "Graphite"
        profile.mkdir(parents=True)
        ctypes.windll.user32.SetProcessDPIAware()
        scale = 96 / ctypes.windll.user32.GetDpiForSystem()
        (profile / "preferences.ron").write_text(f"(ui_scale: {scale})")
        (profile / "window.ron").write_text("(position: Some((60, 60)), size: Some((1200, 800)))")
else:
    wall_time_ns = time.time_ns


def prepare(desktop, mcp, ai=False):
    snapshot = wait_for_document_ready(mcp, expected_min_layers=7)
    desktop.call_ok("bench_open")
    timeline = mcp.call_tool("read_timeline")
    animation = timeline["animation"]
    actors = [int(key) for key, instance in animation["instances"].items() if instance.get("clipId") == 101]
    assert len(actors) == 2
    # The integration project has skins but no root exposure changes. Repeat the
    # swing for 12 seconds so live playback stays inside the clip during the run.
    clip = animation["clips"]["101"]
    clip["duration"] = DURATION
    clip["children"][0]["mode"] = "loop"
    clip["exposures"] = [
        {"slot": "armArt", "start": t, "end": t + 2000, "attachment": "night"}
        for t in range(12000, DURATION, 24000)
    ]
    for sampler in clip["samplers"]:
        keys, values = sampler["keys"], sampler["values"]
        sampler["keys"] = [t + k for t in range(0, DURATION, 24000) for k in keys[:-1]] + [DURATION]
        sampler["values"] = values[:-1] * 12 + [values[-1]]
    put = {"op": "putClip", "clipId": 101, "clip": clip}
    state = mcp.call_tool("edit_timeline", {**version(timeline), "operations": [put]})
    desktop.call_ok("desktop_zoom_to_fit")
    desktop.call_ok("bench_zoom")
    onion = desktop.call_ok("desktop_set_timeline", {
        "tick": 12000, "clipId": 101, "onionSkin": {"enabled": True, "before": 2, "after": 2, "opacity": 0.45},
    })["onionContours"]
    for actor in actors:
        assert {c["frameOffset"] for c in onion if c["instancePath"] == [actor]} == {-2, -1, 1, 2}
    desktop.call_ok("desktop_activate_tool", {"tool": "freehand"})
    desktop.call_ok("desktop_freehand_options", {"smooth": True, "pressureWidth": True, "lineWeight": 3.0})
    if ai:
        ready = wait_geometry_settled(mcp)
        proposal = mcp.call_tool("propose_inbetween", {**version(ready), **BETWEEN, "requestId": "bench-preview"})
        assert proposal["preview"]["panels"] == ["start", "original", "candidate", "end"]
        workbench = desktop.call_ok("desktop_ai_workbench_state")
        candidate = next(c for c in workbench["candidates"] if c["id"] == "bench-preview")
        assert candidate["hasPreviewPng"] and candidate["status"] == "pending", candidate
        assert version(ready) == version(proposal)
    time.sleep(0.5)
    info = desktop.call_ok("bench_info")
    assert info["window"] == [1200, 800] and info["scale"] == 1 and info["zoom"] == 5 and info["ruler"], info
    return info, len(snapshot["layers"]), len(onion), actors[0], put, state


def pen_sample(i):
    stroke, point = divmod(i, 24)
    t = min(21, max(0, point - 1)) / 21
    arc = math.sin(math.pi * t)
    return {
        "action": {1: "down", 23: "up"}.get(point, "move"), "leftPressed": 1 <= point < 23,
        "position": [15 + 70 * t, -14 + stroke % 16 * 1.5 + 7 * arc], "pressure": 0.2 + 0.8 * arc,
    }


def drag(desktop, action, tick):
    desktop.call_ok("bench_drag", {"action": action, "fraction": tick / DURATION})


def sample_rss(pid):
    if os.name == "nt":
        memory = psutil.Process(pid).memory_info()
        return memory.rss, memory.peak_wset
    fields = Path(f"/proc/{pid}/status").read_text().splitlines()
    memory = {line.split(":")[0]: int(line.split()[1]) * 1024 for line in fields if line.startswith(("VmRSS:", "VmHWM:"))}
    return memory["VmRSS"], memory["VmHWM"]


def cpu_time_ms(pid):
    if os.name == "nt":
        cpu = psutil.Process(pid).cpu_times()
        return {"process": (cpu.user + cpu.system) * 1000}
    # Task comm is truncated to 15 bytes on Linux. schedstat excludes blocked
    # time, including time waiting inside a synchronous graphics submission.
    process = Path(f"/proc/{pid}")
    stats = (process / "stat").read_text().rsplit(") ", 1)[1].split()
    result = {"process": sum(map(int, stats[11:13])) * 1000 / os.sysconf("SC_CLK_TCK")}
    for task in (process / "task").iterdir():
        try:
            name = (task / "comm").read_text().strip()
            if task.name == str(pid):
                name = "main"
            if name in ("main", "ui-egui", "graphite-node-r"):
                result[name] = int((task / "schedstat").read_text().split()[0]) / 1e6
        except FileNotFoundError:
            continue  # Short-lived worker
    return result


def drive(case, pid, desktop, mcp):
    scenario = case
    case = scenario.removeprefix("ai_")
    info, layers, contours, actor, put, state = prepare(desktop, mcp, ai=scenario != case)
    # WSL can step wall time during a run. Older builds only record epoch timestamps.
    timestamp_ns = time.monotonic_ns if info.get("monotonic") else wall_time_ns
    if case == "scrub":
        drag(desktop, "move", 1000)
        drag(desktop, "down", 1000)
    if case == "mcp":
        desktop.call_ok("bench_play")

    # One second of warm-up, then six seconds at the target rate. Never skip
    # an input when the editor is late. Keep the actual send time and duration.
    inputs, memory = [], []
    rate = RATES[case]
    start = time.monotonic()
    for i in range(7 * rate):
        if i == rate:
            # A slow warm-up must not create a burst of overdue measured inputs.
            cpu_start = cpu_time_ms(pid)
            start = max(start, time.monotonic() - 1)
        time.sleep(max(0, start + i / rate - time.monotonic()))
        if case == "pen":
            sample = pen_sample(i)
            tag = "hover" if i % 24 == 0 else sample["action"]
            sent = timestamp_ns()
            desktop.call_ok("desktop_pointer_step", sample)
        elif case == "scrub":
            # Distinct target ticks on both legs let us identify coalesced pointer moves.
            tag = 2000 + i * 1000 if i < 284 else 285500 - (i - 284) * 1000
            sent = timestamp_ns()
            drag(desktop, "move", tag)
        else:
            tag = 2000 + 2000 * i
            clip = put["clip"]
            clip["markers"][0]["time"] = tag
            clip["samplers"][1]["values"][1] = 0.1 + (i % 8) * 0.04
            override = {"op": "setOverrides", "instanceId": actor, "parameters": {"wind": i % 3}}
            payload = {**version(state), "operations": [override, put]}
            sent = timestamp_ns()
            state = mcp.call_tool("edit_timeline", payload)
        if i >= rate:
            inputs.append((sent, tag))
            memory.append(sample_rss(pid))

    time.sleep(max(0, start + 7 - time.monotonic()))
    end = timestamp_ns()
    cpu = {name: ms - cpu_start[name] for name, ms in cpu_time_ms(pid).items()}
    time.sleep(0.4)  # Drain the last frames before copying the trace out of the process.
    if case == "scrub":
        drag(desktop, "up", tag)
    trace = desktop.call_ok("bench_trace")
    assert len(trace) < 200_000 and desktop.call_ok("bench_info") == info
    if case == "pen":
        after = wait_geometry_settled(mcp)
        assert len(after["layers"]) - layers == 7 * rate // 24
        stroke = desktop.call_ok("desktop_inspect_topology", {"layerId": after["selectedLayerIds"][0]})
        assert stroke["closed"] and stroke["anchorCount"] >= 4
    return dict(case=scenario, info=info, layers=layers, contours=contours, inputs=inputs, end=end, memory=memory, cpu=cpu, trace=trace)


def capture(case, project, binaries):
    # Windows can stall before publishing the endpoint. Retry only that cold start,
    # with a fresh process and profile. Never retry a measured input or an assertion.
    attempts = 2 if os.name == "nt" else 1
    for attempt in range(attempts):
        with ExitStack() as stack:
            directory = Path(stack.enter_context(TemporaryDirectory(prefix="graphite-bench-")))
            discovery = directory / "discovery.json"
            sock = directory / "desktop.sock"
            client = RawDesktopIpcClient
            if os.name == "nt":
                configure_window(directory)
                client = WindowsBenchClient
            mode = "ai" if case.startswith("ai_") else "1"
            env = dict(os.environ, GRAPHITE_INTERACTION_BENCH=mode, XDG_DATA_HOME=str(directory / "data"), XDG_CONFIG_HOME=str(directory / "config"))
            if sys.platform == "linux":
                env["GRAPHITE_BENCH_MONOTONIC"] = "1"
            process = stack.enter_context(subprocess.Popen([
                binaries / "graphite", "--no-single-instance", "--mcp-ipc", sock, "--mcp-ipc-discovery", discovery, project,
            ], env=env, stdout=subprocess.DEVNULL))
            stack.callback(process.terminate)
            try:
                server = wait_for_discovery(discovery, process)
            except TimeoutError:
                if attempt + 1 == attempts:
                    raise
                print(f"{case}: desktop discovery timed out, retrying startup", file=sys.stderr)
                continue
            desktop = stack.enter_context(closing(client(sock, server["token"])))
            mcp = stack.enter_context(closing(McpStdioClient(binaries / "graphite-mcp", discovery)))
            mcp.request("initialize", {"protocolVersion": "2025-03-26", "capabilities": {}, "clientInfo": {"name": "egui-bench", "version": "1"}})
            mcp.notify("notifications/initialized")
            return drive(case, process.pid, desktop, mcp)


def presentations(trace, *, require_preview_since=None):
    # Each producer sends to the host in FIFO order. Multiple binds before a
    # present overwrite older frames. A redraw request alone is not a present.
    viewport, ui = deque(), deque()
    tick = marker = update = bound_update = None
    bound_ui = (None, None, False)
    preview = False
    for at, event, value in trace:
        if event == "update":
            update = at
        elif event in ("viewport", "reuse"):
            viewport.append(update)
        elif event == "bind_viewport":
            bound_update = viewport.popleft()
        elif event == "tick":
            tick = value
            marker = None
        elif event == "playing_marker":
            marker = value
        elif event == "ai_preview":
            preview = True
        elif event == "ui_frame":
            ui.append((tick, marker, preview))
            tick = marker = None
            preview = False
        elif event == "bind_ui":
            bound_ui = ui.popleft()
        elif event == "present":
            if require_preview_since is not None and at >= require_preview_since:
                assert bound_ui[2], "Presented a frame without the complete AI candidate strip"
            yield at, bound_update, *bound_ui[:2]


def input_latencies(case, inputs, frames, active):
    if case == "pen":
        # Conservative fence: the first presented texture whose graph update
        # began after the editor returned. A single texture can contain many points.
        finished = [at for at, event, _ in active if event == "ipc_editor"]
        assert len(finished) == len(inputs)
        updates = [(update, at) for at, update, _, _ in frames if update is not None]
        assert updates and updates[-1][0] >= finished[-1], "Last stroke did not reach a fresh viewport frame"
        shown = [(sent, updates[bisect_left(updates, (done,))][1])
                 for (sent, tag), done in zip(inputs, finished) if tag != "hover"]
    else:
        # A skipped playhead position or marker must never get credit for the next frame.
        first = {}
        for at, _, tick, marker in frames:
            first.setdefault(tick if case == "scrub" else marker, at)
        shown = [(sent, first[tag]) for sent, tag in inputs if tag in first]
        if case == "scrub":
            assert any(event == "scrub" for _, event, _ in active)
            assert {12000 <= tick % 24000 < 14000 for tick in first if tick is not None} == {False, True}
        else:
            assert len({tick for _, _, tick, marker in frames if marker is not None}) > 1
    latency = [at - sent for sent, at in shown]
    assert shown and min(latency) >= 0, (case, len(shown))
    return latency, len({at for _, at in shown})


def distribution(samples, *, latency=False):
    ordered = sorted(samples)
    assert ordered and ordered[0] >= 0
    quantiles = [ordered[math.ceil(p * len(ordered)) - 1] for p in (0.5, 0.95, 0.99)]
    if not latency:
        quantiles[0] = statistics.mean(ordered)
    return [round(t / 1e6, 3) for t in quantiles]


def tails(samples):
    return [*distribution(samples, latency=True)[:2], round(max(samples) / 1e6, 3)]


def overlap_percent(received, waits, trace, stage):
    """Fraction of total waiting time spent inside a rendering call on the receiving thread."""
    spans = [(at, at - duration) for at, event, duration in trace if event == stage]
    overlap = 0
    for end, wait in zip(received, waits):
        start = end - wait
        index = bisect_left(spans, (start,))
        while index < len(spans) and spans[index][1] < end:
            right, left = spans[index]
            overlap += min(end, right) - max(start, left)
            index += 1
    return round(100 * overlap / sum(waits), 1)


def summarize(data):
    inputs, trace, end = data["inputs"], data["trace"], data["end"]
    begin = inputs[0][0]
    seconds = (end - begin) / 1e9
    assert all(a[0] <= b[0] for a, b in zip(trace, trace[1:])), "System clock jumped"
    active = [(at, event, value) for at, event, value in trace if begin <= at < end]
    case = data["case"].removeprefix("ai_")
    preview_since = begin if case != data["case"] else None
    frames = [frame for frame in presentations(trace, require_preview_since=preview_since) if frame[0] >= begin]
    latency, distinct = input_latencies(case, inputs, frames, active)
    sends = deque((at, count) for at, event, count in trace if event == "send")
    waits = []
    queued = peak = 0
    for at, event, count in trace:
        if at >= end:
            break
        if event == "send":
            queued += count
        elif event == "receive":
            sent, size = sends.popleft()
            assert size == count
            queued -= count
            if at >= begin:
                waits.append(at - sent)
        if at >= begin:
            peak = max(queued, peak)
    values = defaultdict(list)
    times = defaultdict(list)
    editor = 0
    for at, event, value in active:
        times[event].append(at)
        values[event].append(value)
        if event in ("editor", "ipc_editor"):
            editor += value
        if event == "present":
            if len(times[event]) > 1:
                values["editor_per_present"].append(editor)
            editor = 0
    assert set(values["expanded"]) == {102, 103, 104}
    assert len(times["dispatch"]) == len(inputs)
    if case != "pen":
        assert values["playhead"]
    dispatch = [at - sent for (sent, _), at in zip(inputs, times["dispatch"])]
    presents = times["present"]
    gaps = [b - a for a, b in zip(presents, presents[1:])]
    clock = times["clock"]
    empty_slots = sum(bisect_left(presents, a) == bisect_left(presents, b) for a, b in zip(clock, clock[1:]))
    rss, hwm = zip(*data["memory"])
    return {
        "case": data["case"], "info": data["info"], "layers": data["layers"], "onion_contours": data["contours"],
        "seconds": round(seconds, 3), "requests": len(inputs), "presented_inputs": len(latency), "distinct_presents": distinct,
        "latency_p50_p95_p99_ms": distribution(latency, latency=True),
        "latency_max_ms": round(max(latency) / 1e6, 3),
        "present_gap_p50_p95_max_ms": tails(gaps),
        "stage_p50_p95_max_ms": {key: tails(values[key]) for key in ("ipc_editor", "write_result", "present", "viewport", "ui_submit") if values[key]},
        "runtime_updates": len(times["update"]), "write_waits": len(times["write_wait"]),
        "ai_previews": len(times["ai_preview"]), "deferred_ui": len(times["deferred_ui"]), "ui_reuses": len(times["ui_reuse"]),
        "ui_patches": len(times["ui_patch"]),
        "mean_p95_p99_ms": {
            "client_to_dispatch": distribution(dispatch), "ui_queue": distribution(waits), "present_gap": distribution(gaps),
            **{key: distribution(values[key]) for key in ("clock_delay", "editor_per_present", "viewport", "layout", "timeline", "ui_frame", "ui_submit", "present", "acquire")},
        },
        "cpu_ms_per_second": {name: round(ms / seconds, 1) for name, ms in data["cpu"].items()},
        "dispatch_overlap_present_pct": overlap_percent(times["dispatch"], dispatch, trace, "present"),
        "ui_queue_overlap_submit_pct": overlap_percent(times["receive"], waits, trace, "ui_submit"),
        "rss_mean_peak_process_hwm_mb": [round(x / 1e6, 1) for x in (statistics.mean(rss), max(rss), max(hwm))],
        "ui_messages_per_s": round(sum(values["receive"]) / seconds, 1), "ui_peak_pending": peak, "ui_final_pending": queued,
        "playhead_deltas": len(values["playhead"]), "viewport_frames": len(values["viewport"]), "ui_frames": len(values["ui_frame"]),
        "presents": len(presents), "clock_ms": round(statistics.median(values["clock"]) / 1e6, 3), "slots": len(clock) - 1,
        "slots_without_present": empty_slots, "gaps_over_25ms": sum(g > 25_000_000 for g in gaps),
    }


def main():
    build = "cargo build --locked --profile fast-bench -p graphite-desktop -p graphite-mcp --features graphite-desktop/interaction-bench"
    parser = argparse.ArgumentParser(
        description=__doc__,
        epilog=f"Build from the repository root with\n  {build}",
        formatter_class=argparse.RawDescriptionHelpFormatter,
    )
    parser.add_argument("project", type=Path, help="run-swing.graphite from run_and_swing_on_shared_rig")
    parser.add_argument("--output", type=Path, help="save raw JSON traces for independent analysis")
    parser.add_argument("--cases", nargs="+", choices=CASES, default=list(RATES),
                        help="default: pen scrub mcp. Add ai_pen ai_scrub to measure with a live four-panel preview")
    args = parser.parse_args()
    binaries = default_target_dir() / "fast-bench"
    for name in ("graphite", "graphite-mcp"):
        binary = binaries / (f"{name}.exe" if os.name == "nt" else name)
        if not binary.is_file():
            raise SystemExit(f"Missing benchmark binary: {binary}\nBuild both binaries with {build}")
    if args.output:
        args.output.mkdir(parents=True, exist_ok=True)
    for case in args.cases:
        data = capture(case, args.project.resolve(strict=True), binaries)
        if args.output:
            (args.output / f"{case}.json").write_text(json.dumps(data))
        print(json.dumps(summarize(data)), flush=True)


if __name__ == "__main__":
    main()
