"""Verify the shipped programs match this checkout, without opening a camera."""
import argparse
from pathlib import Path
from zipfile import ZipFile


ROOT = Path(__file__).resolve().parents[1]
NAME = "LUMA Monitor"


def check(release, windows_only):
    app = release / NAME
    with ZipFile(release / f"{NAME} Windows.zip") as portable:
        expected = {p.relative_to(release).as_posix(): p for p in app.rglob("*") if p.is_file()}
        members = [i.filename for i in portable.infolist() if not i.is_dir()]
        assert sorted(members) == sorted(expected), "Wrong ZIP layout or stale files"
        for name in ("LUMA Monitor.exe", "app/monitor.jar", "app/lumawia.dll", "runtime/bin/server/jvm.dll"):
            assert f"{NAME}/{name}" in expected, name
        for name, file in expected.items():
            assert portable.read(name) == file.read_bytes(), name
    with ZipFile(app / "app/monitor.jar") as jar:
        for folder in (ROOT / "web", ROOT / "windows/web"):
            for file in folder.iterdir():
                assert jar.read("web/" + file.name) == file.read_bytes(), file
    print("PASS Windows ZIP, launcher, runtime, native library and web assets")
    if not windows_only:
        with ZipFile(release / f"{NAME}.apk") as apk:
            assert apk.testzip() is None
            assert not any(n in apk.namelist() for n in ("assets/studio.js", "assets/studio.css"))
            for file in (ROOT / "web").iterdir():
                assert apk.read("assets/" + file.name) == file.read_bytes(), file
        print("PASS Android assets, desktop tools excluded")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--windows-only", action="store_true")
    parser.add_argument("--release", type=Path, default=ROOT / "release")
    if not __debug__:
        parser.error("Enable Python assertions")
    args = parser.parse_args()
    check(args.release, args.windows_only)
