"""From a blank MCP canvas to two laps of byte-checked G2DA, SVG and PNG output."""
import os
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory
from xml.etree import ElementTree
import zlib

from dagger import generate


EXAMPLES = Path(__file__).resolve().parent
ROOT = EXAMPLES.parents[2]
EDITOR = Path.home() / ".cache/graphite-target"
ANIMATION = Path.home() / ".cache/graphite-anim-target"


def cargo(target, command, *packages):
    env = dict(os.environ, CARGO_TARGET_DIR=str(target))
    cwd = ROOT
    if target == EDITOR:
        env.update(CARGO_PROFILE_DEV_DEBUG="0", CARGO_PROFILE_DEV_OPT_LEVEL="0")
    else:
        cwd /= "animation-runtime"
    args = ["cargo", command, "--locked", "-j", "4"]
    for name in packages:
        args.extend(["-p", name])
    subprocess.run(args, env=env, cwd=cwd, check=True)


def check_png(data):
    assert data.startswith(b"\x89PNG\r\n\x1a\n")
    assert int.from_bytes(data[16:20], "big") == int.from_bytes(data[20:24], "big") == 512
    assert data[24:26] == bytes([8, 6])  # RGBA8
    image = bytearray()
    offset = 8
    while offset < len(data):
        size = int.from_bytes(data[offset:offset + 4], "big")
        if data[offset + 4:offset + 8] == b"IDAT":
            image.extend(data[offset + 8:offset + 8 + size])
        offset += size + 12
    rows = zlib.decompress(image)
    stride = 1 + 512 * 4
    assert len(rows) == 512 * stride
    # A fully transparent alpha plane has zero residuals under every PNG scanline filter.
    alpha = [rows[y+4:y+stride:4] for y in range(0, len(rows), stride)]
    assert any(map(any, alpha))
    assert not any(alpha[0]) and not any(alpha[-1]), "vertical clipping"


def export(project, directory):
    asset = directory / "swing.g2da"
    subprocess.run([EDITOR / "debug/graphite-animation-export", project, EXAMPLES / "swing.json", asset], check=True)
    subprocess.run([ANIMATION / "debug/animation-render", asset, "swing", directory / "frames",
                    "--fps", "24", "--end", "48000", "--loop", "--y=-32"], check=True)
    return asset.read_bytes()


def verify(out):
    cargo(EDITOR, "build", "graphite-mcp")
    cargo(EDITOR, "test", "graphite-animation-export")
    cargo(ANIMATION, "build", "animation-render")
    out.mkdir(parents=True, exist_ok=True)
    project = out / "dagger.graphite"
    generate(EDITOR / "debug/graphite-mcp", project)
    data = export(project, out)
    with TemporaryDirectory() as tmp:
        reference = Path(tmp)
        saved = export(EXAMPLES / "dagger.graphite", reference)
        assert data == saved, "the regenerated MCP drawing and the committed fixture exported different assets"
        frames = out / "frames"
        assert len(list(frames.glob("frame-*"))) == 96
        for index in range(48):
            for suffix in ("png", "svg"):
                name = f"frame-{index:06}.{suffix}"
                frame = (frames / name).read_bytes()
                assert frame == (reference / "frames" / name).read_bytes(), name
                assert frame == (frames / f"frame-{index % 24:06}.{suffix}").read_bytes(), name
                if suffix == "png":
                    check_png(frame)
                else:
                    root = ElementTree.fromstring(frame)
                    assert (root.get("width"), root.get("height")) == ("512", "512")
                    assert root.find("{http://www.w3.org/2000/svg}path") is not None
        assert len({(frames / f"frame-{i:06}.png").read_bytes() for i in (0, 12, 18)}) == 3
    print(f"PASS: {len(data)} G2DA bytes, 48 SVG + 48 PNG, two matching laps and exports")


if __name__ == "__main__":
    verify(Path(sys.argv[1]).resolve())
