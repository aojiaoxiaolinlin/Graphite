#!/usr/bin/env python3
"""Run the locked test suites and replay the swing and run+swing exports on CPU and GPU."""
import os
from pathlib import Path
import subprocess
import tempfile


BEVY = Path(__file__).resolve().parent
ROOT = BEVY.parent
RUNTIME = ROOT / "animation-runtime"
CACHE = Path.home() / ".cache"
EDITOR_TARGET = "graphite-target-bevy-int"


def cargo(workspace, target, *args, capture=False, **extra):
    env = dict(os.environ, CARGO_TARGET_DIR=str(CACHE / target), **extra)
    if workspace != RUNTIME:
        env.update(CARGO_PROFILE_DEV_DEBUG="0", CARGO_PROFILE_DEV_OPT_LEVEL="0")
    return subprocess.run(["cargo", *args], cwd=workspace, env=env, check=True,
                          stdout=subprocess.PIPE if capture else None, text=True).stdout


def run(directory):
    cargo(ROOT, EDITOR_TARGET, "test", "--locked", "-j", "4", "-p", "document-format",
          "-p", "graphite-editor", "-p", "graphite-animation-export", GRAPHITE_SWING_DIR=str(directory))
    cargo(RUNTIME, "graphite-anim-target", "test", "--workspace", "--locked")
    tree = cargo(RUNTIME, "graphite-anim-target", "tree", "--workspace", "--locked", "--prefix", "none", capture=True)
    bevy_crates = {line.partition(" ")[0] for line in tree.splitlines() if line.startswith("bevy")}
    if bevy_crates:
        raise RuntimeError(f"Bevy dependencies in animation-runtime: {sorted(bevy_crates)}")
    print("animation-runtime: 0 Bevy dependencies", flush=True)
    cargo(BEVY, "graphite-bevy-target", "test", "--workspace", "--locked")
    cargo(RUNTIME, "graphite-anim-target", "run", "--release", "--locked", "-p", "animation-bench",
          "--example", "swing", "--", directory / "swing.g2da")
    cargo(BEVY, "graphite-bevy-target", "run", "--release", "--locked", "--example", "acceptance", "--", directory)

    probe = directory / "gpu"
    subprocess.run([os.environ.get("CXX", "c++"), "-std=c++17", "-O2", BEVY / "examples/acceptance/gpu.cpp",
                    "-lEGL", "-lGL", "-o", probe], check=True)
    env = os.environ.copy()
    env.setdefault("EGL_PLATFORM", "surfaceless")
    if Path("/dev/dxg").exists():
        env.setdefault("GALLIUM_DRIVER", "d3d12")
    subprocess.run([probe, directory / "mesh-1.bin", directory / "mesh-2.bin", directory / "run-swing.bin"],
                   env=env, check=True)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="graphite-swing-") as directory:
        run(Path(directory))
