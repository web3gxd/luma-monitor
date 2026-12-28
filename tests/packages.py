"""Verify the shipped programs match this checkout, without opening a camera."""

import argparse
import os
import re
import subprocess
from pathlib import Path
from struct import unpack_from
from zipfile import ZipFile

ROOT = Path(__file__).resolve().parents[1]
NAME = "LUMA Monitor"


def android_identity(apk, version, code, package, activity="MainActivity"):
    sdk = Path(os.environ["ANDROID_HOME"]) / "build-tools"
    tools = max(
        (
            p
            for p in sdk.iterdir()
            if re.fullmatch(r"\d+\.\d+\.\d+", p.name)
            and (p / "aapt2.exe").is_file()
            and (p / "lib/apksigner.jar").is_file()
        ),
        key=lambda p: tuple(map(int, p.name.split("."))),
    )
    info = subprocess.check_output([tools / "aapt2.exe", "dump", "badging", apk], encoding="utf-8")
    assert f"package: name='{package}' versionCode='{code}' versionName='{version}' " in info, (
        "Wrong Android package"
    )
    assert "application-debuggable" not in info
    assert f"launchable-activity: name='dev.luma.monitor.{activity}'" in info
    subprocess.run(["java", "-jar", tools / "lib/apksigner.jar", "verify", apk], check=True)
    subprocess.run([tools / "zipalign.exe", "-c", "-P", "16", "4", apk], check=True)
    return info


def check_arm64(image):
    # zipalign checks the APK offset. The loader also needs page-compatible ELF segments.
    assert image[:6] == b"\x7fELF\x02\x01" and unpack_from("<H", image, 18)[0] == 183
    table = unpack_from("<Q", image, 32)[0]
    size, count = unpack_from("<HH", image, 54)
    assert size == 56 and table + size * count <= len(image)
    loads = 0
    for i in range(count):
        kind, _, offset, address, _, length, _, align = unpack_from("<II6Q", image, table + size * i)
        if kind == 1:
            assert align >= 16384 and (address - offset) % 16384 == 0
            assert offset + length <= len(image)
            loads += 1
    assert loads


def check_transport(image):
    for method in ("version", "open", "exchange", "receivePreview", "receivePhoto", "close", "closed"):
        assert f"Java_dev_luma_monitor_NativeCore_{method}\0".encode() in image, method


def check(release, windows_only, preview=False):
    app = release / NAME
    config = (ROOT / "android/build.gradle.kts").read_text(encoding="utf-8")
    version = re.search(r'versionName\s*=\s*"([^"]+)"', config)[1]
    launcher = (app / f"app/{NAME}.cfg").read_text(encoding="utf-8").splitlines()
    assert f"java-options=-Djpackage.app-version={version}" in launcher, "Windows version mismatch"
    assert "java-options=-Xms24m" in launcher, "Unexpected initial heap"
    assert "java-options=-Djava.library.path=$APPDIR" in launcher, "Unexpected DLL search path"
    with ZipFile(release / f"{NAME} Windows.zip") as portable:
        expected = {p.relative_to(release).as_posix(): p for p in app.rglob("*") if p.is_file()}
        members = [i.filename for i in portable.infolist() if not i.is_dir()]
        assert sorted(members) == sorted(expected), "Wrong ZIP layout or stale files"
        for name in (
            "LUMA Monitor.exe",
            "app/monitor.jar",
            "app/lumawia.dll",
            "app/luma_core.dll",
            "runtime/bin/server/jvm.dll",
        ):
            assert f"{NAME}/{name}" in expected, name
        if preview:
            assert f"{NAME}/app/viewfinder.exe" in expected
        core = portable.read(f"{NAME}/app/luma_core.dll")
        check_transport(core)
        for method in ("NativeCore_inspect", "Thumbnail_render"):
            assert f"Java_dev_luma_monitor_{method}\0".encode() in core, method
        plugin = "LUMA Selection.lrplugin"
        for name in ("Info.lua", "Import.lua"):
            assert (app / plugin / name).read_bytes() == (ROOT / "windows" / plugin / name).read_bytes(), name
        for name, file in expected.items():
            assert portable.read(name) == file.read_bytes(), name
    with ZipFile(app / "app/monitor.jar") as jar:
        for folder in (ROOT / "web", ROOT / "windows/web"):
            for file in folder.iterdir():
                assert jar.read("web/" + file.name) == file.read_bytes(), file
    print("PASS Windows ZIP, launcher, runtime, native library and web assets")
    if not windows_only:
        path = release / f"{NAME}.apk"
        code = int(re.search(r"versionCode\s*=\s*if \(preview\) (\d+) else (\d+)", config)[1 if preview else 2])
        package = "dev.luma.monitor"
        if preview:
            package += ".vulkan"
            version += re.search(r'versionNameSuffix\s*=\s*"([^"]+)"', config)[1]
        android_identity(path, version, code, package)
        with ZipFile(path) as apk:
            assert apk.testzip() is None
            libraries = ["lib/arm64-v8a/libluma_core.so"]
            if preview:
                surface = "lib/arm64-v8a/libandroid_surface.so"
                libraries.append(surface)
                assert apk.getinfo(surface).compress_type == 0
                renderer = apk.read(surface)
                check_arm64(renderer)
                for method in ("start", "startCube", "stop", "attach", "detach", "submit", "configure", "meter"):
                    assert f"Java_dev_luma_monitor_NativeDisplay_{method}\0".encode() in renderer, method
            assert sorted(n for n in apk.namelist() if n.endswith(".so")) == sorted(libraries)
            lib = apk.getinfo("lib/arm64-v8a/libluma_core.so")
            assert lib.compress_type == 0, "Extracting another copy on install wastes space"
            image = apk.read(lib)
            check_arm64(image)
            check_transport(image)
            assert not any(n in apk.namelist() for n in ("assets/studio.js", "assets/studio.css"))
            for file in (ROOT / "web").iterdir():
                assert apk.read("assets/" + file.name) == file.read_bytes(), file
        print(f"PASS Android {version} package, signature, assets, desktop tools excluded")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--vulkan-preview", action="store_true")
    parser.add_argument("--windows-only", action="store_true")
    parser.add_argument("--release", type=Path, default=ROOT / "release")
    if not __debug__:
        parser.error("Enable Python assertions")
    args = parser.parse_args()
    check(args.release, args.windows_only, args.vulkan_preview)
