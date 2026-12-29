"""Verify native packages, plugin, calibration, QA isolation, ELF and signatures."""

from argparse import ArgumentParser
import base64
import hashlib
from pathlib import Path
import re
from struct import unpack_from
from zipfile import ZipFile

from packages import NAME, ROOT, android_identity, check_arm64


def check_native(blob):
    for marker in (b"probe.json", b"trace.jsonl", b"LUMA_QA", b"WebView2Loader.dll", b"jvm.dll"):
        assert marker not in blob, f"Unexpected development or legacy component {marker!r}"
    data = (ROOT / "web/resolve.js").read_text(encoding="utf-8").split("atob('")[1].split("'")[0]
    lut = base64.b64decode(data, validate=True)
    assert len(lut) == 33**3*3 and lut in blob, "Resolve calibration missing or changed"
    assert (ROOT / "web/teton.jpg").read_bytes() in blob, "Demo image missing"
    label = "LUMA Native 1.0.0 · ".encode()
    match = re.search(re.escape(label) + rb"([0-9a-f]{8}[+]?|local)", blob)
    assert match, "Missing source revision"
    return match.group(1).decode("ascii")


def check_desktop(directory):
    folder = directory / NAME
    exe = (folder / f"{NAME}.exe").read_bytes()
    pe = unpack_from("<I", exe, 60)[0]
    assert exe[:2] == b"MZ" and exe[pe:pe+6] == b"PE\0\0\x64\x86"
    assert unpack_from("<H", exe, pe + 24 + 68)[0] == 2, "Not a GUI executable"
    assert "LUMA Monitor Native".encode("utf-16le") in exe and b"PerMonitorV2" in exe
    revision = check_native(exe)
    for dll in (b"vcruntime140.dll", b"vcruntime140_1.dll", b"msvcp140.dll", b"jvm.dll"):
        assert dll not in exe.lower(), f"Not a standalone Windows build: {dll!r}"
    assert b"wgpu" in (folder / "THIRD-PARTY.txt").read_bytes()
    plugin = Path("LUMA Selection.lrplugin")
    expected = {f"{NAME}.exe", "LICENSE", "CREDITS.md", "NATIVE.md", "THIRD-PARTY.txt"}
    notices = (folder / "THIRD-PARTY.txt").read_text(encoding="utf-8")
    assert "libusb 1.0." in notices and "LESSER GENERAL PUBLIC LICENSE" in notices
    assert b"libusb-1.0.dll" not in exe.lower(), "Missing static USB library"
    for p in (ROOT / "windows" / plugin).rglob("*"):
        if p.is_file():
            name = p.relative_to(ROOT / "windows")
            assert (folder / name).read_bytes() == p.read_bytes(), name
            expected.add(name.as_posix())
    assert (folder / "LICENSE").read_bytes() == (ROOT / "LICENSE").read_bytes()
    for doc in ("CREDITS.md", "NATIVE.md"):
        assert (folder / doc).read_bytes() == (ROOT / "docs" / doc).read_bytes()
    with ZipFile(directory / f"{NAME} Windows.zip") as portable:
        files = [p for p in portable.namelist() if not p.endswith("/")]
        assert sorted(files) == sorted(NAME + "/" + p for p in expected)
        for p in files:
            assert portable.read(p) == (directory / p).read_bytes(), p
    print("PASS Windows x64, native resources, exact ZIP, Lightroom plugin, Resolve", revision)
    return revision


def check_mobile(directory):
    package = directory / f"{NAME}.apk"
    info = android_identity(package, "1.0.0", "10000", "dev.luma.monitor.nativeapp", "NativeActivity")
    assert re.search(r"^(?:minSdk|sdk)Version:'30'$", info, re.M) and "targetSdkVersion:'35'" in info
    with ZipFile(package) as apk:
        images = [p for p in apk.namelist() if p.endswith(".so")]
        assert images == ["lib/arm64-v8a/libluma_monitor.so"], images
        assert not any(p.endswith((".html", ".js", ".css", ".jar", ".jks", ".pem")) for p in apk.namelist())
        dex = b"".join(apk.read(p) for p in apk.namelist() if p.endswith(".dex"))
        assert b"Landroid/webkit/WebView;" not in dex and b"probe.json" not in dex
        for symbol in ("NativeActivity", "NativeMedia", "receive"):
            assert symbol.encode() in dex
        assert b"wgpu" in apk.read("assets/THIRD-PARTY.txt")
        assert b"libusb1-sys" not in apk.read("assets/THIRD-PARTY.txt")
        assert apk.testzip() is None and apk.getinfo(images[0]).compress_type == 0
        assert apk.read("assets/LICENSE") == (ROOT / "LICENSE").read_bytes()
        so = apk.read(images[0])
        check_arm64(so)
        revision = check_native(so)
        source = (ROOT / "native/app/src/android.rs").read_text(encoding="utf-8")
        symbols = re.findall(r"fn (Java_dev_luma_monitor_NativeActivity_(\w+))", source)
        assert len(symbols) > 5
        for symbol, method in symbols:
            assert symbol.encode() + b"\0" in so and method.encode() in dex, method
        print("PASS signed ARM64, 16 KiB, no WebView, JNI, Resolve", len(dex), "DEX bytes", revision)
        return revision


def main():
    parser = ArgumentParser(description=__doc__)
    parser.add_argument("--release", type=Path, default=ROOT / "release/1.0.0")
    parser.add_argument("--revision", help="Expected short source revision in the selected binaries")
    selected = parser.add_mutually_exclusive_group()
    selected.add_argument("--windows-only", action="store_true")
    selected.add_argument("--android-only", action="store_true")
    args = parser.parse_args()
    if not __debug__:
        parser.error("Enable Python assertions")
    revisions = set()
    if not args.android_only:
        revisions.add(check_desktop(args.release))
    if not args.windows_only:
        revisions.add(check_mobile(args.release))
    assert len(revisions) == 1, f"Windows and Android builds differ: {revisions}"
    if args.revision:
        assert revisions == {args.revision}, f"Expected {args.revision}, found {revisions}"
    remaining = {name for name in (f"{NAME} Windows.zip", f"{NAME}.apk") if (args.release / name).is_file()}
    for entry in (args.release / "SHA256SUMS").read_text(encoding="ascii").splitlines():
        digest, name = entry.split("  ", 1)
        assert name in remaining, f"Unexpected or duplicate checksum: {name}"
        remaining.remove(name)
        assert hashlib.sha256((args.release / name).read_bytes()).hexdigest() == digest
    assert not remaining, f"Missing checksums: {remaining}"


if __name__ == "__main__":
    main()
