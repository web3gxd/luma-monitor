"""Hidden Windows Studio QA. Only disposable folders, no camera or Lightroom.

python tests/native_studio.py --exe build/one-apk/qa/monitor-qa.exe
Append --scenario detail to exercise 24 MP zoom and selection without benchmarking.
Append --bench for a synthetic 24 MP roll, or --bench PATH for a public test JPEG.
"""
import argparse
from hashlib import sha256
from io import BytesIO
import json
import math
import os
from pathlib import Path
import statistics
import struct
import subprocess
import tempfile
import time
import xml.etree.ElementTree as ET

from PIL import Image, ImageOps

ROOT = Path(__file__).resolve().parents[1]
EXE = ROOT / "build/one-apk/qa/monitor-qa.exe"
RDF = "http://www.w3.org/1999/02/22-rdf-syntax-ns#"
XMP = "http://ns.adobe.com/xap/1.0/"
DM = "http://ns.adobe.com/xmp/1.0/DynamicMedia/"
CRS = "http://ns.adobe.com/camera-raw-settings/1.0/"
LEFT, RIGHT, TAB = 37, 39, 9
SAVE = ["key", 83, True]
LIVE = ["key", 76]
SHOWN = ["wait", "shown"]
ALBUM = ["open", "folder", "album"]
ENTER = ["click", "Photo(Enter)"]
EXIT = ["click", "Photo(Leave)"]


def jpeg(w=720, h=480, orientation=None):
    image = Image.new("RGB", (w, h))
    for i, color in enumerate(("#c02132", "#2aaa54", "#2b62ce", "#f7c861")):
        x, y = i % 2 * (w // 2), i // 2 * (h // 2)
        image.paste(color, (x, y, x + w // 2, y + h // 2))
    image.paste("black", (w * 2 // 5, h // 3, w // 2, 2 * h // 3))
    image.paste("white", (w // 2, h // 3, w * 3 // 5, 2 * h // 3))
    out, exif = BytesIO(), Image.Exif()
    if orientation:
        exif[274] = orientation
    image.save(out, "JPEG", quality=94, exif=exif if orientation else b"")
    return out.getvalue()


def xmp(stars):
    return (f'<rdf:RDF xmlns:rdf="{RDF}"><rdf:Description rdf:about="" xmlns:xmp="{XMP}" '
            f'xmp:Rating="{stars}" xmlns:crs="{CRS}" crs:Exposure2012="+0.55"/></rdf:RDF>').encode()


def raw(data, orientation=1, stars=0):
    # Minimal ARW with embedded preview, EXIF orientation and an on-camera rating.
    def tag(key, kind, n, value):
        return struct.pack("<HHII", key, kind, n, value)

    packet = xmp(stars)
    return (b"II*\0" + struct.pack("<IH", 8, 4) + tag(274, 3, 1, orientation)
            + tag(513, 4, 1, 62 + len(packet)) + tag(514, 4, 1, len(data))
            + tag(700, 1, len(packet), 62) + bytes(4) + packet + data)


def put(folder, name, data, order):
    path = folder / name
    path.write_bytes(data)
    # Stable ordering even when the filesystem coalesces timestamps.
    os.utime(path, (1700000000 + order,) * 2)
    return path


def sidecar(path, stars, pick, develop=False):
    header, checksum, xml = path.read_bytes().split(b"\n", 2)
    assert header == f"<?luma-selection {stars} {pick}?>".encode(), (path, header)
    digest = sha256(header + b"\n" + xml).hexdigest()
    assert checksum == f"<?luma-sha256 {digest}?>".encode(), path
    fields = ET.fromstring(xml).find(f".//{{{RDF}}}Description").attrib
    assert fields[f"{{{XMP}}}Rating"] == str(stars)
    assert fields[f"{{{DM}}}pick"] == str(pick)
    assert fields.get(f"{{{DM}}}good") == (str(pick == 1) if pick else None)
    if develop:
        assert fields[f"{{{CRS}}}Exposure2012"] == "+0.55"


def originals(folder):
    return {f.name: sha256(f.read_bytes()).digest() for f in folder.iterdir()
            if f.suffix.lower() in (".arw", ".jpg", ".jpeg")}


def at(label):
    return ["state", label]


def shown(filename):
    return ["wait", "shown:" + filename, 12000]


def run(exe, work, steps, hooks=None, size=(2880, 1920), timeout=55, *, port=None):
    # Match native_monitor.desktop's QA protocol with a file barrier for external
    # changes. The Windows-only suite does not require the Android SDK or Perfetto.
    exe = Path(exe).resolve(strict=True)
    work = Path(work).resolve(strict=True)
    if b"probe.json" not in exe.read_bytes():
        raise ValueError("Use an executable built with --features qa")
    config = dict(port=port, size=size, steps=[["wait", "frame"], *steps])
    (work / "probe.json").write_text(json.dumps(config), encoding="utf-8")
    trace = work / "trace.jsonl"
    trace.write_bytes(b"")
    events = []
    states = {}
    startup = subprocess.STARTUPINFO()
    startup.dwFlags |= subprocess.STARTF_USESHOWWINDOW
    startup.wShowWindow = subprocess.SW_HIDE
    until = time.monotonic() + timeout
    with trace.open("rb") as stream, (work / "stderr.txt").open("w") as log:
        app = subprocess.Popen([exe], cwd=work, stderr=log, env=dict(os.environ, LUMA_QA=str(work)),
                               startupinfo=startup, creationflags=subprocess.CREATE_NO_WINDOW)
        try:
            while True:
                pos = stream.tell()
                line = stream.readline()
                if not line.endswith(b"\n"):
                    stream.seek(pos)
                    if app.poll() is not None and stream.tell() == trace.stat().st_size:
                        break
                    if time.monotonic() > until:
                        raise TimeoutError(f"Studio stalled after {events[-1:]}")
                    time.sleep(.01)
                    continue
                assert not line.startswith(b"ERROR"), line.decode()
                event = json.loads(line)
                events.append(event)
                if event["event"] == "state":
                    label = event["name"]
                    states[label] = event
                    if hooks and label in hooks:
                        hooks[label]()
                        (work / label).touch()
        finally:
            if app.poll() is None:
                app.kill()
            app.wait()
    assert app.returncode == 0, (work / "stderr.txt").read_text(encoding="utf-8", errors="replace")
    assert events and events[0]["event"] == "start", events[:1]
    errors = [event for event in events if event["event"] == "error"]
    assert not errors, (errors, states.get("failure", {}).get("photo"))
    assert events[-1]["event"] == "end", events[-1]
    return states, events


def selected(states, label, name, **expected):
    row = states[label]["photo"]
    for field, value in dict(file=name, shown=True, **expected).items():
        assert row[field] == value, (label, field, value, row)
    return row


def check_review(exe, work):
    folder = work / "album"
    folder.mkdir()
    small = jpeg(1280, 720)
    for i in range(1, 5):
        if i != 4:
            put(folder, f"D{i}.JPG", jpeg(2250, 1500, 6) if i == 3 else small, i)
        if i != 1:
            put(folder, f"D{i}.ARW", raw(small), i)
    before = originals(folder)
    steps = [
        ["set", "Log", 1], ["set", "Peak", 1], at("video"), ENTER, at("entry"),
        ["click", "Photo(Choose)"], at("chooser"), ["back"], ALBUM, shown("D1.JPG"),
        ["keys", [80, 53]], at("jpeg"), LIVE, ["key", LEFT], shown("D4.ARW"),
        ["click", "Photo(One)"], at("one"), ["set", "Keep", 1], ["key", LEFT],
        shown("D3.JPG"), at("portrait"), ["click", "Photo(Zoom(1.35))"], at("plus"),
        ["key", RIGHT], shown("D4.ARW"), at("keep"), LIVE, ["wait", "live"],
        ["key", LEFT], shown("D4.ARW"), at("back"), ["click", "Photo(Fit)"],
        ["key", LEFT], shown("D3.JPG"), at("fit"), ["set", "Keep", 0], ["key", 90],
        ["wait", "full"], at("native"), ["key", RIGHT], shown("D4.ARW"), at("reset"),
        ALBUM, ["wait", "folder"], shown("D4.ARW"), ["wait", "thumbs"], 320, at("same"),
        ["key", 66], ["key", TAB], at("clean"), ["pointer", "down", 410, 290],
        ["pointer", "up", 410, 290], ["key", 72], ["key", 72], ["key", 66],
        ["set", "Limits", 1], at("redrawn"),
    ]
    for _ in range(4):
        steps += [["set", "Filter", 4], ["wait", "indexed"], at("none"), ["set", "Filter", 0]]
    steps += [at("cached"), ["keys", [LEFT, LEFT, 88]], shown("D2.JPG"), at("fast"),
              # First album in a fresh session. The four stems get IDs 1–4.
              ["click", "Photo(Open(3))"], shown("D3.JPG"), ["set", "Duration", 6],
              ["click", "Select(Choice(Duration))"], ["keys", [38, 38, 40, 27]], at("cancel_duration"),
              ["click", "Select(Choice(Duration))"], ["keys", [38, 38, 38, 38, 13]], at("manual"),
              ["click", "Photo(Step(-1))"],
              shown("D2.JPG"), at("previous"),
              ["pointer", "wheel", 410, 290, 100], at("wheel_limit"),
              ["click", "Photo(Zoom(1.35))"], at("plus_limit"), ["key", 96],
              ["pointer", "pinch", 410, 290, 100], at("pinch_limit"), ["key", 96],
              EXIT, ["wait", "video"], at("restore"), ["key", 122], ENTER, EXIT, ["wait", "video"], at("fullscreen")]
    s, events = run(exe, work, steps)
    print("APP", events[0], flush=True)
    assert s["entry"]["full"] and not s["entry"]["photo"]["shutter"]
    assert s["chooser"]["page"] == "Some(Library)"
    selected(s, "jpeg", "D1.JPG", count=4, raw=False, edits=0, mark=[0, 0])
    selected(s, "same", "D4.ARW", count=4, raw=True, thumbs=4)
    selected(s, "fast", "D2.JPG", edits=0, mark=[0, 0])
    for label, duration in (("cancel_duration", 6), ("manual", 2)):
        assert s[label]["select"] == "None" and s[label]["prefs"]["values"]["Duration"] == duration
        selected(s, label, "D3.JPG", timer=False)
    selected(s, "previous", "D2.JPG", timer=False)
    for label in ("wheel_limit", "plus_limit", "pinch_limit"):
        assert abs(s[label]["pixel_scale"] - 20 * s["previous"]["pixel_scale"]) < .001, label
    assert s["portrait"]["size"] == [1500, 2250]
    assert s["clean"]["clean"] and not s["redrawn"]["clean"]
    assert not s["clean"]["controls"], s["clean"]["controls"]
    for label, scale in (("one", 1), ("portrait", 1), ("plus", 1.35), ("keep", 1.35),
                         ("back", 1.35), ("fit", 1920 / 2250), ("native", 1), ("reset", 2.25)):
        assert abs(s[label]["pixel_scale"] - scale) < .001, (label, s[label]["pixel_scale"])
        assert s[label]["graded"] == 0
    assert s["none"]["photo"]["filtered"] == 0
    assert s["same"]["photo"]["analyses"] == s["redrawn"]["photo"]["analyses"] > 0
    assert s["same"]["photo"]["thumb_requests"] == s["cached"]["photo"]["thumb_requests"]
    assert s["video"]["graded"] == s["restore"]["graded"] != 0
    assert not s["restore"]["full"] and s["fullscreen"]["full"]
    assert originals(folder) == before and not list(folder.glob("*.xmp"))
    print("PASS Studio entry, preserved video, pair identity, JPEG-only protection, zoom, clean, cache", flush=True)


def external(label):
    # The runner changes one of our fixtures, then releases this QA barrier.
    return [at(label), ["wait", f"file:{label}"]]


def check_detail(exe, work):
    """A 24 MP fit is not a 1:1 image. Only the displayed shot may receive marks."""
    folder = work / "album"
    folder.mkdir()
    full, fit = [6000, 4000], [2880, 1920]
    data = jpeg(*full)
    put(folder, "A.JPG", data, 1)
    put(folder, "A.ARW", raw(data), 1)
    put(folder, "B.ARW", raw(data), 2)
    before = originals(folder)
    steps = [
        ALBUM, shown("A.JPG"), at("fit"),
        # Z requests detail for the *same* visible shot. P and 5 must both stick.
        ["keys", [90, 80, 53]], ["wait", "full"], at("detail"), SAVE, ["wait", "xmp"],
        ["click", "Photo(Open(1))"], shown("A.JPG"), at("active"),
        # In contrast, the next shot has not yet been presented. Neither may be marked.
        ["keys", [RIGHT, 88, 50]], shown("B.ARW"), at("moving"),
        ["key", 90], ["set", "Filter", 2], 250, shown("B.ARW"), at("filtered"),
        ["set", "Filter", 0], ["click", "Photo(One)"], ["wait", "full"], ["set", "Keep", 1],
        ["pointer", "down", 370, 240], ["pointer", "move", 740, 240],
        ["pointer", "up", 740, 240], at("pan"), ["key", LEFT], shown("A.JPG"), at("kept"),
        LIVE, ["wait", "live"], ["key", LEFT], shown("B.ARW"), at("centered"),
        SAVE, ["wait", "xmp"],
    ]
    s, _ = run(exe, work, steps, size=tuple(fit))
    selected(s, "fit", "A.JPG", texture=fit, full=False)
    selected(s, "detail", "A.JPG", mark=[5, 1], edits=1, texture=full, full=True)
    active = selected(s, "active", "A.JPG", mark=[5, 1], edits=0)
    # Clicking the current thumbnail can retain 1:1 or return to Fit, never upscale Fit to 100%.
    scale = s["active"]["pixel_scale"]
    assert abs(scale - .48) < .001 or (scale == 1 and active["texture"] == full), (scale, active)
    selected(s, "moving", "B.ARW", mark=[0, 0], edits=0, texture=fit)
    selected(s, "filtered", "B.ARW", filtered=1)
    selected(s, "kept", "A.JPG", mark=[5, 1], edits=0)
    selected(s, "centered", "B.ARW", mark=[0, 0], edits=0)
    for label in ("detail", "filtered", "pan", "kept", "centered"):
        assert s[label]["pixel_scale"] == 1 and s[label]["photo"]["texture"] == full, label
    if "uv_center" in s["pan"]:
        pan = s["pan"]["uv_center"]
        assert pan[0] < .45 and math.dist(s["kept"]["uv_center"], pan) < .001, pan
        assert math.dist(s["centered"]["uv_center"], [.5, .5]) < .001, s["centered"]["uv_center"]
    sidecar(folder / "A.xmp", 5, 1)
    assert not (folder / "B.xmp").exists() and originals(folder) == before
    print("PASS 24 MP detail, rapid Z/P/5, visible selection, active thumbnail, filter and Live", flush=True)


def check_marks(exe, work):
    folder = work / "album"
    folder.mkdir()
    data = jpeg()
    for i in range(1, 5):
        put(folder, f"M{i}.ARW", raw(data), i)
        put(folder, f"M{i}.JPG", data, i)
    before = originals(folder)
    first, second, third, fourth = [folder / f"M{i}.xmp" for i in range(1, 5)]
    first.write_bytes(xmp(0))
    second.write_bytes(xmp(0))
    fourth.write_bytes(b"foreign packet")
    steps = [
        ALBUM, shown("M1.JPG"), ["keys", [80, 53]], at("pick"), ["key", RIGHT], shown("M2.JPG"),
        ["click", "Photo(Pick(-1))"], ["click", "Photo(Stars(2))"], at("reject"), SAVE,
        SHOWN, *external("retry"), SAVE, ["wait", "xmp"], at("saved"),
        ["set", "Filter", 1], shown("M1.JPG"), at("picks"),
        ["set", "Filter", 3], shown("M2.JPG"), at("rejected"),
        ["set", "Filter", 4], shown("M1.JPG"), at("best"),
        ["set", "Filter", 2], shown("M3.JPG"), at("unmarked"), ["set", "Filter", 0],
        ["set", "Quick", 1], ["key", 80], shown("M4.JPG"), at("quick"),
        ["keys", [80, 52]], at("protected"), ["set", "Quick", 0], ["key", LEFT],
        shown("M3.JPG"), ["keys", [85, 52]], at("clear"), EXIT, at("unsaved"),
        ["click", "Photo(Cancel)"], at("cancel"), EXIT, ["click", "Photo(Discard)"],
        ["wait", "video"], ALBUM, shown("M1.JPG"), ["key", RIGHT], shown("M2.JPG"),
        ["key", RIGHT], shown("M3.JPG"), at("reopened"), ["set", "Advance", 1],
        ["key", 85], shown("M4.JPG"), at("advance"), EXIT, ["click", "Photo(Apply)"],
        ["wait", "video"], at("done"),
    ]
    # A read-only second sidecar simulates a partial batch failure without
    # taking a disk offline. Only the failed write should be retried.
    written = []

    def unlock():
        sidecar(first, 5, 1, True)
        written.append(first.stat().st_mtime_ns)
        assert second.read_bytes() == xmp(0)
        second.chmod(0o600)

    second.chmod(0o400)
    try:
        s, _ = run(exe, work, steps, {"retry": unlock})
    finally:
        second.chmod(0o600)
    selected(s, "pick", "M1.JPG", edits=1, mark=[5, 1])
    selected(s, "reject", "M2.JPG", edits=2, mark=[2, -1])
    selected(s, "retry", "M2.JPG", edits=1, mark=[2, -1])
    assert written == [first.stat().st_mtime_ns], "Retry rewrote an already saved selection"
    selected(s, "saved", "M2.JPG", edits=0, mark=[2, -1])
    for label, count in (("picks", 1), ("rejected", 1), ("best", 1), ("unmarked", 2)):
        assert s[label]["photo"]["filtered"] == count, s[label]["photo"]
    selected(s, "quick", "M4.JPG", edits=0)
    assert s["protected"]["photo"]["mark"][0] < 0 and not s["protected"]["photo"]["edits"]
    selected(s, "clear", "M3.JPG", edits=1, mark=[4, 0])
    assert s["unsaved"]["page"] == "Some(Unsaved)"
    selected(s, "cancel", "M3.JPG", edits=1, mark=[4, 0])
    selected(s, "reopened", "M3.JPG", edits=0, mark=[0, 1])
    selected(s, "advance", "M4.JPG", edits=1)
    assert not s["done"]["photo"]["active"]
    sidecar(first, 5, 1, True)
    sidecar(second, 2, -1, True)
    sidecar(third, 0, 0)
    assert fourth.read_bytes() == b"foreign packet" and originals(folder) == before
    # An unsuccessful Quick write must neither advance nor erase the pending flag.
    second.chmod(0o400)
    try:
        restarted, _ = run(exe, work, [
            ALBUM, shown("M1.JPG"), at("first"), ["key", RIGHT], shown("M2.JPG"), at("second"),
            ["key", RIGHT], shown("M3.JPG"), at("third"), ["key", LEFT], shown("M2.JPG"),
            ["set", "Quick", 1], ["key", 80], SHOWN, at("failed_quick"),
            EXIT, ["click", "Photo(Discard)"], ["wait", "video"],
        ])
    finally:
        second.chmod(0o600)
    selected(restarted, "first", "M1.JPG", mark=[5, 1])
    selected(restarted, "second", "M2.JPG", mark=[2, -1])
    selected(restarted, "third", "M3.JPG", mark=[0, 0])
    selected(restarted, "failed_quick", "M2.JPG", mark=[2, 1], edits=1)
    sidecar(second, 2, -1, True)
    print("PASS P/X/U, ratings, retry, filters, quick/advance, cancel/discard/save, XMP after restart", flush=True)


def check_watcher(exe, work):
    folder = work / "album"
    folder.mkdir()
    tiny, larger = jpeg(), jpeg(1080, 720)
    put(folder, "A.ARW", raw(tiny, 6, 2), 1)
    put(folder, "B.ARW", raw(tiny), 2)
    put(folder, "B.JPG", tiny, 2)
    before = originals(folder)
    pair, foreign = folder / "A.JPG", folder / "A.xmp"
    hooks = {
        "partial": lambda: pair.write_bytes(larger[:4]),
        "complete": lambda: pair.write_bytes(larger),
        "remove": pair.unlink,
        "change": lambda: foreign.write_bytes(xmp(3)),
        "new": lambda: put(folder, "C.JPG", tiny, 3),
        "removed": lambda: (folder / "A.ARW").rename(work / "aside.ARW"),
    }
    steps = [
        ALBUM, shown("A.ARW"), at("embedded"), ["keys", [80, 52]],
        *external("partial"), 780, at("incomplete"), *external("complete"), shown("A.JPG"),
        at("paired"), *external("remove"), shown("A.ARW"), at("fallback"),
        ["key", RIGHT], shown("B.JPG"), ["keys", [88, 53]], *external("change"), 780,
        at("conflict"), SAVE, SHOWN, at("resolved"), ["click", "Photo(ReloadConflicts)"],
        ["key", LEFT], shown("A.ARW"), at("fresh"), ["hide"], *external("new"), 900,
        at("hidden"), ["show"], shown("C.JPG"), at("visible"),
        ["keys", [LEFT, LEFT]], shown("A.ARW"), ["key", 80], *external("removed"),
        ["wait", "live"], at("gone"), SAVE, at("review"), ["click", "Photo(ReloadConflicts)"],
        at("resolved_missing"),
    ]
    s, _ = run(exe, work, steps, hooks)
    old = selected(s, "embedded", "A.ARW", count=2, mark=[2, 0])
    selected(s, "incomplete", "A.ARW", rev=old["rev"], edits=1, mark=[4, 1])
    for name, file in (("paired", "A.JPG"), ("fallback", "A.ARW")):
        row = selected(s, name, file, count=2, current=old["current"], edits=1, mark=[4, 1])
        assert row["rev"] > old["rev"]
        old = row
    assert s["embedded"]["size"] == s["fallback"]["size"] == [480, 720]
    assert s["paired"]["size"] == [1080, 720]
    selected(s, "conflict", "B.JPG", edits=2, conflicts=1)
    selected(s, "resolved", "B.JPG", edits=1, conflicts=1)
    assert s["resolved"]["page"] == "Some(Conflicts)"
    selected(s, "fresh", "A.ARW", edits=0, mark=[3, 0])
    assert s["new"]["photo"]["count"] == s["hidden"]["photo"]["count"] == 2
    assert s["hidden"]["present"] == s["new"]["present"]
    selected(s, "visible", "C.JPG", count=3, raw=False)
    assert s["gone"]["photo"]["conflicts"] == s["gone"]["photo"]["edits"] == 1
    assert s["review"]["page"] == "Some(Conflicts)" and s["resolved_missing"]["photo"]["edits"] == 0
    (work / "aside.ARW").rename(folder / "A.ARW")
    assert foreign.read_bytes() == xmp(3)
    sidecar(folder / "B.xmp", 5, -1)
    assert originals(folder) == {**before, "C.JPG": sha256(tiny).digest()}
    print("PASS ARW -> partial JPEG -> full JPEG -> ARW, external XMP conflict, hidden watcher", flush=True)


def check_selection(exe, work):
    folder = work / "album"
    folder.mkdir()
    tiny = jpeg()
    for i in range(1, 35):
        put(folder, f"S{i:02}.ARW", raw(tiny, stars=5 if i in (15, 34) else 0), i)
    for i in (1, 2, 8):
        put(folder, f"S{i:02}.JPG", tiny, i)
    put(work, "BAD.ARW", b"II*\x00" + bytes(850), 25)
    put(folder, "X.txt", b"not a photo", 0)
    before = originals(folder)
    steps = [
        ["open", "jpeg", ["album/S02.ARW", "album/S02.JPG", "album/S08.JPG"]],
        shown("S02.JPG"), at("subset"), ["key", RIGHT], shown("S08.JPG"),
        ["open", "jpeg", "album/X.txt"], ["wait", "folder"], SHOWN, at("invalid"),
        # The missing-preview hint allows one second for a delayed companion.
        ["open", "jpeg", "BAD.ARW"], ["wait", "folder"], 1450, at("missing"),
        ALBUM, shown("S01.JPG"), ["set", "Filter", 4], ["wait", "indexed"],
        shown("S15.ARW"), at("indexed"), ["key", RIGHT], shown("S34.ARW"),
        at("second"), LIVE, ["set", "Filter", 0], ["wait", "live"], at("live"),
        ["key", LEFT], shown("S34.ARW"), ["key", TAB], at("start"),
        ["keys", [LEFT, LEFT, LEFT, RIGHT, 88]], shown("S32.ARW"), at("jump"),
        ["key", TAB], at("roll"),
    ]
    for i in range(26, 1, -6):
        file = f"S{i:02}." + ("JPG" if i in (2, 8) else "ARW")
        steps += [["keys", [LEFT] * 6], shown(file), 200, at(f"roll{i}")]
    steps += [EXIT, ["wait", "video"], at("done")]
    s, _ = run(exe, work, steps)
    selected(s, "subset", "S02.JPG", subset=True, count=2, raw=True)
    selected(s, "invalid", "S08.JPG", subset=True, count=2, raw=True)
    assert s["invalid"]["message"] and s["missing"]["photo"]["count"] == 0
    assert "ARW" in s["missing"]["message"]
    selected(s, "indexed", "S15.ARW", subset=False, unread=False, filtered=2, mark=[5, 0])
    selected(s, "second", "S34.ARW", filtered=2)
    assert not s["live"]["photo"]["file"]
    selected(s, "jump", "S32.ARW", edits=0, mark=[0, 0])
    assert s["start"]["photo"]["thumb_requests"] == s["jump"]["photo"]["thumb_requests"]
    assert s["roll2"]["photo"]["thumb_requests"] >= 34
    assert max(row["photo"]["thumbs"] for row in s.values()) <= 24
    assert not s["done"]["photo"]["thumbs"]
    assert originals(folder) == before and not list(folder.glob("*.xmp"))
    print("PASS subset pairs, invalid choice, unsupported ARW, lazy stars, rapid reversal without a stale edit", flush=True)


def check_pixels(exe, work):
    folder = work / "album"
    folder.mkdir()
    steps = [ALBUM, shown("J1.JPG"), at("bright"), ["key", 66], ["capture", "clip"],
             ["key", TAB], at("clean"), ["capture", "off"]]
    fixtures = {}
    for kind in ("J", "R"):
        for i in range(1, 9):
            name = f"{kind}{i}"
            filename = name + (".JPG" if kind == "J" else ".ARW")
            encoded = jpeg(orientation=i)
            put(folder, filename, encoded if kind == "J" else raw(jpeg(), i), len(fixtures))
            if fixtures:
                steps += [["key", RIGHT], shown(filename)]
            steps += [at(name), ["capture", name]]
            fixtures[name] = encoded
    before = originals(folder)
    s, _ = run(exe, work, steps, size=(1440, 960))

    def pixel(image, row, u, v):
        x, y, w, h = row["view"]
        scale = row["scale"]
        return image.getpixel((round((x + u * w) * scale), round((y + v * h) * scale)))

    def similar(got, wanted):
        assert max(abs(c - d) for c, d in zip(got, wanted)) < 9, (got, wanted)

    for name, encoded in fixtures.items():
        expected = ImageOps.exif_transpose(Image.open(BytesIO(encoded)))
        assert s[name]["size"] == list(expected.size), name
        with Image.open(work / f"{name}.jpg") as capture:
            for u, v in [(.22, .27), (.77, .23), (.19, .77), (.73, .78)]:
                ref = expected.getpixel((int(expected.width * u), int(expected.height * v)))
                similar(pixel(capture, s[name], u, v), ref)
    with Image.open(work / "clip.jpg") as clip, Image.open(work / "off.jpg") as off:
        similar(pixel(clip, s["bright"], .45, .5), (0, 91, 255))
        similar(pixel(clip, s["bright"], .55, .5), (255, 27, 36))
        similar(pixel(off, s["clean"], .45, .5), (0, 0, 0))
        similar(pixel(off, s["clean"], .55, .5), (255, 255, 255))
    assert originals(folder) == before
    print("PASS displayed sRGB patches, all 8 EXIF orientations on JPEG and embedded ARW, red/blue clipping, clean", flush=True)


def roll_name(index):
    return f"DSC{index:05}.JPG"


def timing(singles, held, frames, last):
    # Nearest-rank p95. This intentionally reports the maximum for small samples.
    assert last >= held[-1] and min(singles) > 0
    return dict(count=len(singles), median_ms=round(statistics.median(singles), 1),
                p95_ms=round(sorted(singles)[math.ceil(len(singles) * .95) - 1], 1),
                hold_keys=len(held), hold_frames=len(frames),
                hold_first_ms=round(frames[0] - held[0], 1),
                hold_tail_ms=round(last - held[-1], 1),
                hold_total_ms=round(last - held[0], 1),
                singles_ms=[round(n, 1) for n in singles])


def check_bench(exe, work, source, rounds, preview7):
    folder = work / "album"
    folder.mkdir()
    if source == "synthetic":
        # Match photo_smoke.py's 24 MP test scene and quality.
        out = BytesIO()
        with Image.open(ROOT / "web/teton.jpg") as scene:
            scene.resize((6000, 4000)).save(out, "JPEG", quality=94)
        data = out.getvalue()
    else:
        data = Path(source).read_bytes()
    with Image.open(BytesIO(data)) as original:
        if original.format != "JPEG" or original.size != (6000, 4000) or original.getexif().get(274, 1) != 1:
            raise ValueError("Use a public 6000 x 4000 JPEG with no rotation")
    print("ROLL", len(data), "bytes", sha256(data).hexdigest(), flush=True)
    for i in range(1, 23):
        put(folder, roll_name(i), data, i)
    # Clean mode excludes thumbnail generation and ensures that both renderers
    # compare the same interactions. Use fresh filenames, one unmeasured warmup.
    steps = [ENTER, ["key", TAB], ALBUM, shown(roll_name(1)), ["key", RIGHT],
             shown(roll_name(2)), at("start")]
    for i in range(3, 3 + rounds):
        steps += [["key", RIGHT], shown(roll_name(i))]
    steps += [at("single"), LIVE, ["key", LEFT], shown(roll_name(22)), at("hold")]
    keys = [LEFT] * 18 + [RIGHT] * 4
    steps += [["key", code, False, i > 0] for i, code in enumerate(keys)]
    steps += [shown(roll_name(8)), at("end"), ["key", 90], ["wait", "full", 12000],
              at("detail"), ["key", 90], at("fit")]
    s, events = run(exe, work, steps, timeout=60 + 4 * rounds)
    print("APP", events[0], flush=True)
    selected(s, "end", roll_name(8), edits=0, texture=[2880, 1920])
    selected(s, "detail", roll_name(8), full=True, texture=[6000, 4000])
    assert s["detail"]["pixel_scale"] == 1 and abs(s["fit"]["pixel_scale"] - .48) < .001
    assert s["start"]["clean"] and s["end"]["clean"]
    assert s["start"]["photo"]["thumb_requests"] == s["end"]["photo"]["thumb_requests"]
    assert s["start"]["photo"]["analyses"] == s["end"]["photo"]["analyses"]

    def between(start, end, kind):
        window = events[events.index(s[start]) + 1:events.index(s[end])]
        return [v for v in window if v["event"] == kind]

    taps = between("start", "single", "key")
    single_frames = between("start", "single", "photo")
    assert [v["file"] for v in single_frames] == [roll_name(i) for i in range(3, 3 + rounds)]
    singles = [v["ms"] - k["ms"] for k, v in zip(taps, single_frames, strict=True)]
    repeated = between("hold", "end", "key")
    assert [v["code"] for v in repeated] == keys
    held = [v["ms"] for v in repeated]
    frames = [v["ms"] for v in between("hold", "end", "photo")]
    assert len(frames) >= 2, "No intermediate display while holding the arrow"
    report = timing(singles, held, frames, frames[-1])
    print("NATIVE key -> wgpu present", json.dumps(report), flush=True)
    if preview7:
        reference = old_studio(work, rounds, keys, [t - held[0] for t in held])
        print("PREVIEW 7 JS key -> second animation frame", json.dumps(reference), flush=True)
        print("JS proxy uses a localhost JPEG fixture. Neither method measures physical display latency.", flush=True)
    return report


def old_studio(work, rounds, keys, offsets):
    """Preview 7 client and a static localhost JPEG source. No Java/WebView timing claim."""
    import shutil
    from playwright.sync_api import sync_playwright
    from web_smoke import static_site

    # Fixtures and client assets only. The local server never exposes a user folder.
    for src in [ROOT / "web", ROOT / "windows/web"]:
        for path in src.iterdir():
            if path.suffix in {".js", ".css", ".svg", ".jpg", ".html"}:
                shutil.copyfile(path, work / path.name)
    with static_site(work) as url, sync_playwright() as pw:
        with pw.chromium.launch(args=["--enable-gpu", "--use-angle=d3d11"]) as browser:
            page = browser.new_page(viewport={"width": 1280, "height": 853}, device_scale_factor=2.25)
            page.add_init_script("""
            {
              const get = window.fetch;
              const items = Array.from({length:22}, (_,i) => ({id:i+1, raw:false, pick:0, rating:0,
                  name:'DSC'+String(i+1).padStart(5,'0')+'.JPG'}));
              window.fetch = (input, init) => {
                const {pathname,search} = new URL(input, location.href);
                if (pathname === '/api') return Promise.resolve(Response.json({}));
                if (pathname !== '/photos') return get(input,init);
                const cmd = search.slice(1);
                if (cmd.startsWith('image:')) return get('/album/'+items[Number(cmd.slice(6))-1].name,init);
                if (cmd.startsWith('thumb:')) return get('/teton.jpg',init);
                return Promise.resolve(Response.json(cmd==='list:0' ? {folder:'QA',revision:1,items} : {}));
              };
            }""")
            page.goto(url + "#isolated")
            page.click("#photoMode")
            page.wait_for_function("document.getElementById('pCaption').textContent.includes('DSC00022.JPG')")
            page.click("#pClean")
            result = page.evaluate("""async ({rounds,keys,offsets}) => {
              const pause = n => new Promise(resolve => setTimeout(resolve, n));
              const frames = [];
              const number = () => +document.getElementById('pCaption').textContent.match(/DSC(\\d+)/)[1];
              new MutationObserver(() => {
                const image = document.getElementById('pImage'), id = number();
                requestAnimationFrame(() => requestAnimationFrame(() => {
                  if (image.isConnected) frames.push({id,ms:performance.now()});
                }));
              }).observe(document.getElementById('pSurface'), {childList:true});
              const key = (code, repeat=false) => {
                const start = performance.now();
                document.body.dispatchEvent(new KeyboardEvent('keydown',{code,bubbles:true,cancelable:true,repeat}));
                return start;
              };
              const settle = async (id, after=0) => {
                const until = performance.now()+10000;
                while (frames.at(-1)?.id !== id || frames.at(-1).ms < after) {
                  if (performance.now()>until) throw Error('Preview 7 timeout '+id);
                  await pause(5);
                }
                return frames.at(-1).ms;
              };
              key('KeyL');key('ArrowRight');await settle(1);
              key('ArrowRight');await settle(2);
              const singles=[];
              for(let i=3;i<3+rounds;i++){
                const start=key('ArrowRight');singles.push((await settle(i))-start);
              }
              key('KeyL');key('ArrowLeft');await settle(22);
              frames.length=0;
              const held=[], start=performance.now();
              for(let i=0;i<keys.length;i++){
                const delay=offsets[i]-(performance.now()-start);
                if(delay>0) await pause(delay);
                held.push(key(keys[i]===37?'ArrowLeft':'ArrowRight',i>0));
              }
              // Frame eight is crossed twice. Ignore a previous presentation
              // from the first direction when measuring the reversal.
              const last = await settle(8, held.at(-1));
              return [singles,held,frames.map(f=>f.ms),last];
            }""", dict(rounds=rounds, keys=keys, offsets=offsets))
            return timing(*result)


def main():
    checks = (check_review, check_detail, check_marks, check_selection, check_watcher, check_pixels)
    cases = {check.__name__.removeprefix("check_"): check for check in checks}
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--exe", type=Path, default=EXE)
    parser.add_argument("--bench", nargs="?", const="synthetic", metavar="PUBLIC_JPEG")
    group = parser.add_mutually_exclusive_group()
    group.add_argument("--bench-only", action="store_true", help="Skip functional matrix")
    group.add_argument("--scenario", choices=cases, help="Run a single functional scenario")
    parser.add_argument("--preview7", action="store_true", help="Compare JS client in headless Playwright Chromium")
    parser.add_argument("--rounds", type=int, default=10, choices=range(3, 19))
    parser.add_argument("--max-p95-ms", type=float, help="Optional same-host key-to-present regression limit")
    args = parser.parse_args()
    if not __debug__:
        parser.error("Tests require Python assertions, omit -O")
    if os.name != "nt":
        parser.error("Studio QA needs Windows")
    if (args.bench_only or args.preview7 or args.max_p95_ms is not None) and not args.bench:
        parser.error("Use --bench to run the navigation benchmark")
    exe = args.exe.resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="one-studio-", dir=ROOT / "build") as directory:
        root = Path(directory)
        if not args.bench_only:
            for check in (cases[args.scenario],) if args.scenario else checks:
                work = root / check.__name__
                work.mkdir()
                check(exe, work)
        if args.bench:
            work = root / "bench"
            work.mkdir()
            report = check_bench(exe, work, args.bench, args.rounds, args.preview7)
            if args.max_p95_ms is not None:
                assert report["p95_ms"] <= args.max_p95_ms, report


if __name__ == "__main__":
    main()
