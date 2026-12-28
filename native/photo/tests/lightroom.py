"""Run Preview 7's disposable Lightroom, Lua SDK and Adobe tests against luma-photo."""
import argparse
import os
from pathlib import Path
import subprocess
import sys
import tempfile

CRATE = Path(__file__).resolve().parents[1]
ROOT = CRATE.parents[1]
sys.path.insert(0, str(ROOT / "tests"))
sys.path.append(str(ROOT / "build" / "luatest"))
import lightroom_smoke as smoke


def native(folder, *commands):
    exe = CRATE / os.getenv("CARGO_TARGET_DIR", "target") / "debug/examples/fixture.exe"
    output = subprocess.check_output([exe, folder, *commands], timeout=30).decode("utf8")
    warning, *rows = output.splitlines()
    items = []
    for row in rows:
        number, name, stars, pick = row.split("\t")
        items.append(dict(id=int(number), name=name, rating=int(stars), pick=int(pick)))
    return dict(catalogWarning=warning, items=items)


if __name__ == "__main__":
    if not __debug__:
        raise SystemExit("Run with assertions enabled")
    parser = argparse.ArgumentParser()
    parser.add_argument("--adobe", type=Path, help="Local Adobe XMP Core 6.1.11 jar")
    args = parser.parse_args()
    subprocess.run(["cargo", "build", "--locked", "--example", "fixture"], cwd=CRATE, check=True)
    smoke.luma = native
    (ROOT / "build").mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="photo-native-lr-отбор #1 ", dir=ROOT / "build") as directory:
        root = Path(directory).resolve()
        smoke.plugin_test(root, smoke.catalog_test(root), args.adobe)
        if args.adobe:
            smoke.adobe_roundtrip(args.adobe, root / "Adobe")
