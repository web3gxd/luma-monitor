"""Create independent fixtures for luma-render or check its output against the Resolve export."""

import argparse
import base64
import re
from hashlib import sha256
from io import BytesIO
from pathlib import Path

import numpy as np
import resolve_accuracy
from PIL import Image

ROOT = Path(__file__).resolve().parents[1]


def surface_library(compact=False):
    from packages import check_arm64

    profile = "surface-small" if compact else "release"
    library = ROOT / "native/gpu/target/aarch64-linux-android" / profile / "examples/libandroid_surface.so"
    if not library.is_file():
        flag = " -CompactSurface" if compact else ""
        raise FileNotFoundError(f"Run native/build.ps1 -Gpu -SurfaceProbe{flag} first")
    image = library.read_bytes()
    check_arm64(image)
    for method in ("start", "stop", "attach", "detach", "resize", "submit", "configure", "waveform", "updates", "meter"):
        assert f"Java_dev_luma_monitor_NativeDisplay_{method}\0".encode() in image, method
    print(f"Surface {profile} ARM64 {len(image)} bytes sha256={sha256(image).hexdigest()}")
    return library


def prepare(folder):
    folder.mkdir(exist_ok=True, parents=True)
    table = (ROOT / "web/resolve.js").read_text(encoding="utf-8")
    rgb = base64.b64decode(re.search(r"atob\('(.+?)'\)", table)[1], validate=True)
    assert len(rgb) == 33**3 * 3
    (folder / "resolve.rgb").write_bytes(rgb)
    chart = np.full((4416, 4), 255, dtype=np.uint8)
    chart[:, :3] = np.rint(resolve_accuracy.inputs() * 255)
    (folder / "chart.rgba").write_bytes(chart.tobytes())
    # Same source and compression as the isolated Pixel replay.
    with Image.open(ROOT / "web/teton.jpg") as photo, BytesIO() as data:
        photo.crop((0, 66, 1280, 786)).resize((1024, 576)).save(
            data, "JPEG", quality=92
        )
        (folder / "frame.jpg").write_bytes(data.getvalue())
        with Image.open(data) as decoded:
            (folder / "frame.rgba").write_bytes(decoded.convert("RGBA").tobytes())


def check(folder, export):
    expected, digest = resolve_accuracy.reference(export)
    assert sha256((folder / "resolve.rgb").read_bytes()).hexdigest() == digest
    rgba = np.frombuffer((folder / "graded.rgba").read_bytes(), np.uint8).reshape(
        4416, 4
    )
    assert (rgba[:, 3] == 255).all()
    resolve_accuracy.compare(rgba[:, :3].astype(float), expected)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("folder", type=Path)
    parser.add_argument(
        "--check", type=Path, help="Local 16-bit export. Never sent to a device."
    )
    args = parser.parse_args()
    if not __debug__:
        parser.error("Enable assertions")
    if args.check:
        check(args.folder, args.check)
    else:
        prepare(args.folder)
