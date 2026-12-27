"""Lightroom integration on disposable fixtures. Does not launch Lightroom or use user catalogs."""

import argparse
import hashlib
import json
from pathlib import Path
import sqlite3
import struct
import subprocess
import tempfile
import xml.etree.ElementTree as ET


ROOT = Path(__file__).resolve().parents[1]
META = """<x:xmpmeta xmlns:x="adobe:ns:meta/">
<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
<rdf:Description xmlns:xmp="http://ns.adobe.com/xap/1.0/"
 xmlns:xmpDM="http://ns.adobe.com/xmp/1.0/DynamicMedia/"
 xmlns:crs="http://ns.adobe.com/camera-raw-settings/1.0/"
 crs:Exposure2012="+0.55" crs:WhiteBalance="As Shot" {}>
 <crs:ToneCurvePV2012><rdf:Seq><rdf:li>0, 0</rdf:li><rdf:li>255, 255</rdf:li></rdf:Seq></crs:ToneCurvePV2012>
</rdf:Description></rdf:RDF></x:xmpmeta>"""


def luma(folder, *cmd):
    output = subprocess.check_output(
        [
            "java",
            "-ea",
            "-Dfile.encoding=UTF-8",
            "-Djava.library.path=build/native",
            "-cp",
            "build/tests",
            "dev.luma.monitor.LightroomProbe",
            folder.as_uri(),
            *cmd,
        ],
        cwd=ROOT,
        timeout=30,
    )
    return json.loads(output.decode("utf8"))


def synth_raw():
    xml = META.format('xmp:Rating="3"').encode("utf8")
    return struct.pack("<2sHIHHHIII", b"II", 42, 8, 1, 700, 1, len(xml), 26, 0) + xml


def catalog_test(root):
    # Same names in another directory, another extension, a virtual copy, and a cleared rating.
    files = ("Own", "External", "Cleared", "Camera")
    for name in files:
        (root / f"{name}.ARW").write_bytes(synth_raw())
        (root / f"{name}.JPG").write_bytes(b"fixture")
    side = root / "External.xmp"
    side.write_text(META.format('xmp:Rating="4"'), encoding="utf8")
    (root / "External.acr").write_bytes(b"separate develop parameters")
    catalog = root / (root.name + ".lrcat")
    db = sqlite3.connect(catalog)
    try:
        db.executescript("""
            CREATE TABLE Adobe_images(rootFile INT, masterImage INT, rating REAL, pick INT);
            CREATE TABLE AgLibraryFile(id_local INT, folder INT, baseName TEXT, extension TEXT);
            CREATE TABLE AgLibraryFolder(id_local INT, rootFolder INT, pathFromRoot TEXT);
            CREATE TABLE AgLibraryRootFolder(id_local INT, absolutePath TEXT);
            INSERT INTO AgLibraryFolder VALUES (1,1,''),(2,1,'different/');
            INSERT INTO AgLibraryFile VALUES (1,1,'Own','ARW'), (2,1,'External','arw'),
                (3,1,'Cleared','ARW'), (4,2,'Own','ARW'), (5,1,'Own','JPG');
            INSERT INTO Adobe_images VALUES (1,NULL,5,1),(2,NULL,2,-1),(3,NULL,NULL,0),
                (1,42,1,-1),(4,NULL,4,-1),(5,NULL,3,1);
        """)
        db.execute("INSERT INTO AgLibraryRootFolder VALUES (1,?)", (str(root) + "\\",))
        db.commit()
    finally:
        db.close()

    def hashes():
        return {
            p.name: hashlib.sha256(p.read_bytes()).digest()
            for p in root.iterdir()
            if p.suffix.lower() != ".xmp"
        }

    original = hashes()
    snapshot = luma(root)
    assert not snapshot["catalogWarning"], snapshot
    items = {s["name"][:-4]: s for s in snapshot["items"]}
    marks = {name: (s["rating"], s["pick"]) for name, s in items.items()}
    assert marks == {"Own": (5, 1), "External": (4, -1), "Cleared": (0, 0), "Camera": (3, 0)}, marks
    for ext in (".lock", "-wal", "-shm", "-journal"):
        busy = Path(str(catalog) + ext)
        busy.touch()
        try:
            snapshot = luma(root)
            assert snapshot["catalogWarning"]
            assert next(s for s in snapshot["items"] if s["name"] == "Own.JPG")["rating"] == 3
        finally:
            busy.unlink()
    assert hashes() == original
    print("PASS read-only catalog, paired files, XMP priority, virtuals, explicit reset, locks")
    return items


def adobe_test(jar, root, marks):
    assert (
        hashlib.sha256(jar.read_bytes()).hexdigest()
        == "8f7033c579b99fa0d9d6ddcb9448875b5e4b577c350002278ce46997d678b737"
    )
    command = ["java", "-cp", str(jar.resolve()), "tests/AdobeXmp.java"]
    for name, (stars, flag) in marks.items():
        command.extend([(root / (name + ".xmp")).as_uri(), str(stars), str(flag)])
    subprocess.run(command, cwd=ROOT, timeout=30, check=True)


def adobe_roundtrip(adobe, root):
    root.mkdir()
    marks = {f"Frame{r}_{flag}": (r, flag) for r in range(6) for flag in (-1, 0, 1)}
    for name in marks:
        (root / f"{name}.ARW").write_bytes(synth_raw())
        (root / f"{name}.JPG").write_bytes(b"fixture")

    def write_all():
        items = {s["name"][:-4]: s["id"] for s in luma(root)["items"]}
        luma(root, *(f"rate:{items[name]}:{r}:{p}" for name, (r, p) in marks.items()))

    write_all()
    adobe_test(adobe, root, marks)
    for name in marks:
        (root / f"{name}.xmp.adobe").replace(root / f"{name}.xmp")
    after = {s["name"][:-4]: (s["rating"], s["pick"]) for s in luma(root)["items"]}
    assert after == marks, after
    write_all()
    adobe_test(adobe, root, marks)
    print("PASS LUMA to Adobe XMP Core and back, 18 combinations, resaved without losing a flag")


def plugin_test(root, items, adobe=None):
    from lupa.lua51 import LuaRuntime

    locked = {p: p.read_bytes() for p in root.iterdir() if p.suffix.lower() != ".xmp"}
    marks = {"Own": (5, 1), "External": (2, -1), "Camera": (0, 0)}
    commands = [f"rate:{items[name]['id']}:{r}:{p}" for name, (r, p) in marks.items()]
    luma(root, *commands)
    final = {s["name"][:-4]: (s["rating"], s["pick"]) for s in luma(root)["items"]}
    assert final == dict(marks, Cleared=(0, 0)), final
    assert all(path.read_bytes() == data for path, data in locked.items())
    if adobe:
        adobe_test(adobe, root, marks)
    packets = [(root / (name + ".xmp")).read_bytes().decode("utf8") for name in marks]
    desc = ET.fromstring(packets[1])[0][0]
    crs = "{http://ns.adobe.com/camera-raw-settings/1.0/}"
    assert desc.get(crs + "Exposure2012") == "+0.55" and desc.get(crs + "WhiteBalance") == "As Shot"
    assert [li.text for li in desc.find(crs + "ToneCurvePV2012")[0]] == ["0, 0", "255, 255"]
    print("PASS edited XMP, exposure, white balance, tone curve, untouched ACR, catalog and originals")
    lua = LuaRuntime()
    plugin = ROOT / "windows/LUMA Selection.lrplugin"
    info = lua.execute((plugin / "Info.lua").read_text(encoding="utf8"))
    assert info.LrLibraryMenuItems[1].file == "Import.lua"
    command = (plugin / "Import.lua").read_text(encoding="utf8")
    lua.execute((ROOT / "tests/lightroom_fixture.lua").read_text(encoding="utf8"))
    state = lua.globals()
    state.sha256 = lambda data: hashlib.sha256(data.encode("utf8")).hexdigest()
    failures = []
    original = [(0, 2), (1, 4), (-1, 5), (0, 5), (0, 2)]
    for case in (
        "empty",
        "cancel",
        "ok",
        "other",
        "changed",
        "gone",
        "edited",
        "moved",
        "selection",
        "comment",
        "no_raw",
        "oversize",
    ):
        state.sdk = state.setup(case, *packets)
        try:
            lua.execute(command)
            values = [(state.photos[i].pickStatus, state.photos[i].rating) for i in range(1, 6)]
            expected = original.copy()
            if case not in ("cancel", "empty"):
                expected[1:3] = [(-1, 2), (0, None)]
                if case == "other":
                    expected[0] = (1, 5)
                if case == "edited":
                    expected[0] = (0, 3)
                if case == "selection":
                    expected[2] = original[2]
                if case == "ok":
                    expected[:3] = [(1, 2), (-1, 4), (0, 5)]
            assert values == expected, (values, expected)
            assert state.writes == int(case not in ("cancel", "empty"))
            if case == "other":
                lua.execute(command)
                assert state.writes == 1 and state.confirms == 1, "repeated application"
        except Exception as error:
            failures.append((case, str(error).splitlines()[0]))
    assert not failures, failures
    print("PASS plugin Lua 5.1 with SDK fixture, 12 scenarios and idempotent reapply")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--adobe", type=Path, help="Path to Adobe xmpcore 6.1.11 JAR (optional)")
    args = parser.parse_args()
    if not __debug__:
        raise SystemExit("Enable assertions")
    with tempfile.TemporaryDirectory(prefix="LUMA-отбор #1 ") as directory:
        folder = Path(directory).resolve()
        plugin_test(folder, catalog_test(folder), args.adobe)
        if args.adobe:
            adobe_roundtrip(args.adobe, folder / "Adobe")
