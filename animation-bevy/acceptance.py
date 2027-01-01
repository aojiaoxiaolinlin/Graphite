#!/usr/bin/env python3
"""Check a blank authoring session and replay the swing and run+swing exports on CPU and GPU."""
import argparse
import os
from pathlib import Path
import subprocess
import tempfile


BEVY = Path(__file__).resolve().parent
ROOT = BEVY.parent
RUNTIME = ROOT / "animation-runtime"
CACHE = Path.home() / ".cache"
EDITOR_TARGET = Path(os.environ.get("CARGO_TARGET_DIR", CACHE / "graphite-target-bevy-int")).resolve()
RUNTIME_TARGET = Path(os.environ.get("ANIMATION_RUNTIME_TARGET", CACHE / "graphite-anim-target")).resolve()
BEVY_TARGET = Path(os.environ.get("ANIMATION_BEVY_TARGET", CACHE / "graphite-bevy-target")).resolve()


def cargo(workspace, target, *args, capture=False, **extra):
    env = dict(os.environ, CARGO_TARGET_DIR=str(target), **extra)
    if workspace != RUNTIME:
        env.update(CARGO_PROFILE_DEV_DEBUG="0", CARGO_PROFILE_DEV_OPT_LEVEL="0")
    return subprocess.run(["cargo", *args], cwd=workspace, env=env, check=True,
                          stdout=subprocess.PIPE if capture else None, encoding="utf-8").stdout


def run(directory, desktop=False):
    editor_env = {}
    # Concurrent GPU-backed editor and export tests can stall on Windows.
    # Cargo compilation still uses four jobs and callers can opt into parallel tests.
    if os.name == "nt":
        editor_env["RUST_TEST_THREADS"] = os.environ.get("RUST_TEST_THREADS", "1")
    if desktop:
        gestures = directory / "rig-gestures.json"
        editor_env["GRAPHITE_RIG_GESTURES"] = str(gestures)
        cargo(ROOT, EDITOR_TARGET, "test", "--locked", "-p", "graphite-desktop-ui-egui", "--lib",
              "click_arm_and_sword_socket", **editor_env)
        if not gestures.is_file():
            raise RuntimeError("Missing rig viewport gestures")
    cargo(RUNTIME, RUNTIME_TARGET, "build", "--locked", "-p", "animation-render")
    renderer = RUNTIME_TARGET / "debug" / ("animation-render.exe" if os.name == "nt" else "animation-render")
    cargo(ROOT, EDITOR_TARGET, "test", "--locked", "-j", "4", "-p", "document-format",
          "-p", "graphite-editor", "-p", "graphite-animation-export", GRAPHITE_SWING_DIR=str(directory),
          ANIMATION_RENDER_BIN=str(renderer), **editor_env)
    cargo(RUNTIME, RUNTIME_TARGET, "test", "--workspace", "--locked")
    tree = cargo(RUNTIME, RUNTIME_TARGET, "tree", "--workspace", "--locked", "--prefix", "none", capture=True)
    bevy_crates = {line.partition(" ")[0] for line in tree.splitlines() if line.startswith("bevy")}
    if bevy_crates:
        raise RuntimeError(f"Bevy dependencies in animation-runtime: {sorted(bevy_crates)}")
    print("animation-runtime: 0 Bevy dependencies", flush=True)
    cargo(BEVY, BEVY_TARGET, "test", "--workspace", "--locked")
    cargo(RUNTIME, RUNTIME_TARGET, "run", "--release", "--locked", "-p", "animation-bench",
          "--example", "swing", "--", directory / "swing.g2da")
    cargo(BEVY, BEVY_TARGET, "run", "--release", "--locked", "--example", "acceptance", "--", directory)
    cargo(BEVY, BEVY_TARGET, "run", "--release", "--locked", "--example", "acceptance", "--", directory, "--blank")

    probe = directory / ("gpu.exe" if os.name == "nt" else "gpu")
    compiler = os.environ.get("CXX", "g++" if os.name == "nt" else "c++")
    libs = ["-lopengl32", "-lgdi32"] if os.name == "nt" else ["-lEGL", "-lGL"]
    subprocess.run([compiler, "-std=c++17", "-O2", BEVY / "examples/acceptance/gpu.cpp", *libs, "-o", probe], check=True)
    env = os.environ.copy()
    env.setdefault("EGL_PLATFORM", "surfaceless")
    if Path("/dev/dxg").exists():
        env.setdefault("GALLIUM_DRIVER", "d3d12")
    subprocess.run([probe, directory / "mesh-1.bin", directory / "mesh-2.bin", directory / "run-swing.bin"],
                   env=env, check=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--desktop", action="store_true", help="Author the blank rig with egui viewport clicks (requires desktop assets)")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="graphite-swing-") as directory:
        run(Path(directory), args.desktop)
