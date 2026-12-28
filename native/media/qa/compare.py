"""Reproduce the silent Windows recording comparison, without capturing a scene."""
from pathlib import Path
import os
import subprocess
import tempfile

from playwright.sync_api import sync_playwright

from preview7 import ROOT, capture, prepare


def main():
    target = ROOT / "build" / "media-native-target"
    env = {**os.environ, "CARGO_TARGET_DIR": str(target), "CARGO_BUILD_JOBS": "2"}
    subprocess.run(
        ["cargo", "build", "--release", "--locked", "--example", "media_bench"],
        cwd=Path(__file__).resolve().parents[1], env=env, check=True,
    )
    bench = target / "release" / "examples" / "media_bench.exe"
    with sync_playwright() as pw:
        with pw.chromium.launch(headless=True, args=["--disable-webgl"]) as chrome:
            page = prepare(chrome)
            for attempt in range(3):
                folder = Path(tempfile.mkdtemp(dir=ROOT / "build", prefix="media-native-compare-"))
                old = folder / "preview7.webm"
                print(folder, "Preview 7", capture(page, old), flush=True)
                if attempt == 0:
                    print("Preview 7 Opus", capture(prepare(chrome), folder / "preview7-opus.webm", opus=True), flush=True)
                subprocess.run([bench, folder], check=True, timeout=30)
                for path in (old, folder / "native.mp4"):
                    subprocess.run([
                        "ffprobe", "-loglevel", "error", "-select_streams", "v:0",
                        "-count_frames", "-show_entries",
                        "stream=codec_name,width,height,nb_read_frames", "-of", "compact", path,
                    ], check=True, timeout=15)


if __name__ == "__main__":
    main()
