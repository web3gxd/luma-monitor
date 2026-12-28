"""Preview 7 vs native photo worker, identical disposable inputs. Run after tests/check.ps1 -JavaOnly."""
import argparse
import io
import os
from pathlib import Path
import struct
import subprocess
import tempfile

from PIL import Image

CRATE = Path(__file__).resolve().parents[1]
ROOT = CRATE.parents[1]


def encoded(image):
    output = io.BytesIO()
    image.save(output, "JPEG", quality=90)
    return output.getvalue()


def fixtures(folder):
    def tag(key, value):
        return struct.pack("<HHII", key, 4, 1, value)

    image = Image.effect_noise((6000, 4000), 32).convert("RGB")
    primary = encoded(image)
    tiny = encoded(image.resize((162, 108)))
    (folder / "Test.JPG").write_bytes(primary)
    tiff = b"II*\0\x08\0\0\0"
    raw = tiff + b"\x03\0" + tag(0x112, 1) + tag(0x201, 50) + tag(0x202, len(primary))
    (folder / "Test.ARW").write_bytes(raw + bytes(4) + primary + bytes(1024))
    for name, direction in [("Exif.JPG", 1), ("Rotated.JPG", 6)]:
        exif = b"Exif\0\0" + tiff + struct.pack("<HHHIII", 1, 0x112, 3, 1, direction, 26)
        exif += b"\x02\0" + tag(0x201, 56) + tag(0x202, len(tiny)) + bytes(4) + tiny
        data = b"\xff\xd8\xff\xe1" + struct.pack(">H", len(exif) + 2) + exif
        (folder / name).write_bytes(data + primary[2:])


def run(folder, decode, rounds):
    env = dict(os.environ, LUMA_PHOTO_FIXTURE=str(folder))
    rust = ["cargo", "test", "--lib", "--locked", "--release"]
    java = [
        "java", "-ea", f"-Djava.io.tmpdir={folder}", "-Djava.library.path=build/native",
        "-Dluma.requireNative=true", "-cp", "build/tests",
    ]
    subprocess.run([*rust, "--no-run"], cwd=CRATE, check=True)
    fixtures(folder)
    if decode:
        env["LUMA_PHOTO_ROUNDS"] = str(rounds)
        subprocess.run([*rust, "navigation_benchmark", "--", "--ignored", "--nocapture"],
                       cwd=CRATE, check=True, env=env)
        return
    print("Preview 7 folder and selection", flush=True)
    subprocess.run([*java, "dev.luma.monitor.FolderBenchmark"], cwd=ROOT, check=True)
    for name in ("Test.JPG", "Exif.JPG", "Test.ARW"):
        print(f"Preview 7 WIC {name}, JPEG-encoded thumbnail", flush=True)
        subprocess.run([*java, "dev.luma.monitor.ThumbnailBenchmark", folder / name, "40"],
                       cwd=ROOT, check=True)
    print("Preview 7 synthetic WIA buffer", flush=True)
    for _ in range(5):
        subprocess.run([*java, "dev.luma.monitor.WiaPhotoBenchmark", "24"], cwd=ROOT, check=True)
    print("Rust folder, WIA buffer, WIC RGBA (raw timings, not end-to-end UI)", flush=True)
    subprocess.run([*rust, "--", "--ignored", "--skip", "navigation_benchmark",
                    "--nocapture", "--test-threads=1"],
                   cwd=CRATE, check=True, env=env)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--decode", action="store_true", help="Only paired WIC tests, no JVM needed")
    parser.add_argument("--rounds", default=12, type=int, help="Paired decoding rounds per format")
    args = parser.parse_args()
    if args.rounds < 1:
        parser.error("--rounds must be positive")
    (CRATE / "target").mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="photo-native-bench-", dir=CRATE / "target") as directory:
        run(Path(directory), args.decode, args.rounds)
