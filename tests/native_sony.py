"""Exercise Sony through the hidden Windows QA app with generated images and loopback PTP/IP.

python tests/native_sony.py --exe build/one-apk/qa/monitor-qa.exe
Use --scenario to repeat a single check. Each run has its own ignored directory.
"""

import argparse
from collections import deque, namedtuple
from contextlib import ExitStack
from functools import cache, partial
from io import BytesIO
import json
from pathlib import Path
import socketserver
from struct import pack, unpack
import sys
import tempfile
import threading
import time
from unittest.mock import patch

from PIL import Image, ImageChops, ImageDraw

import mock_sony
from native_studio import EXE, ROOT, external as sync, run as run_app


PARAMETERS = {
    "mode": (0x500E, 1),
    "shutter": (0xD20D, 0x10000 + 125),
    "aperture": (0x5007, 560),
    "iso": (0xD21E, 1600),
    "ev": (0x5010, -333),
    "wb": (0x5005, 0x8012),
    "kelvin": (0xD20F, 4500),
    "focus": (0x500A, 1),
    "area": (0xD22C, 0x102),
    "tap": (0xD283, 4),
    "zoomMode": (0xD25F, 3),
    "profile": (0xD23F, 7),
    "format": (0xD241, 9),
    "rate": (0xD242, 30),
    "quality": (0xD26A, 1),
}
EXTRA = {
    0xD25F: (2, 1, (1, 3, 4)),
    0xD23F: (2, 0, (0, 7, 8)),
    0xD241: (2, 8, (8, 9)),
    0xD242: (4, 25, (24, 25, 30, 50)),
    0xD215: (4, 0x8000, ()),
    0xD222: (4, 17, ()),
}
SHUTTER = 'Command("photo")'
SD = 'Command("sd")'
LIVE = [["set", "Power", 0], ["connect"], ["wait", "camera"], ["state", "ready"]]
STUDIO = LIVE + [["click", "Photo(Enter)"], ["wait", "live"], ["state", "before-folder"],
                 ["key", 32], ["set", "Duration", 6], ["open", "folder", "album"],
                 ["wait", "tether"], ["wait", "camera"], ["state", "studio"]]
Counts = namedtuple("Counts", "sessions frames retries shots polls")


@cache
def jpeg(size, token):
    with Image.new("RGB", size, (32, token * 11, 80)) as image, BytesIO() as data:
        width, height = size
        draw = ImageDraw.Draw(image)
        draw.rectangle((0, 0, width // 2, height // 2), fill=(240, 16, 20))
        draw.text((40, 40), f"Synthetic {token}", fill="white", font_size=36)
        image.save(data, format="JPEG", quality=91)
        return data.getvalue()


def pair(stem, token):
    # Distinct TIFF-signature placeholders exercise exact 8 MiB payload transport,
    # duplicate naming and pairing. LUMA must display the JPEG, never decode this RAW.
    raw = b"II*\0" + bytes([token]) * ((8 << 20) - 4)
    return [(stem + ".ARW", raw), (stem + ".JPG", jpeg((6000, 4000) if token == 1 else (1200, 800), token))]


def check_pair(folder, stem, token):
    for name, data in pair(stem, token):
        assert (folder / name).read_bytes() == data, (folder, name)


class Device(mock_sony.Camera):
    def __init__(self, rig):
        super().__init__()
        self.rig = rig
        self.sent_frame = False
        rig.sessions.append(time.monotonic())
        rig.current = self

    def call(self, op, key, payload, frame):
        r = self.rig
        if r.cut == "all":
            (r.work / "lost").touch()
            raise ConnectionResetError
        if op == 0x9209:
            if r.cut == "status-busy":
                return 0x2019, b""
            if r.cut == "status":
                r.cut = None
                raise ConnectionResetError
            r.polls += 1
            if r.report:
                marker, r.report = r.report, None
                (r.work / ("status-" + marker)).touch()
        if op == 0x1009 and key == 0xFFFFC002:
            if r.cut == "one" and self.sent_frame:
                raise ConnectionResetError
            if r.busy:
                r.retries += 1
                return 0x2019, b""
            self.sent_frame = True
            r.frames += 1
        if op == 0x9205:
            r.writes.append((key, unpack("<" + mock_sony.TYPES[mock_sony.PROPS[key][0]], payload)[0]))
            if r.ignore_write:
                r.report = "ignored"
                return 0x2001, b""  # Sony accepted a request but kept the old value.
            if len(r.writes) == len(PARAMETERS):
                r.report = "applied"
        if op == 0x9207:
            value, = unpack("<I" if key == 0xD2E4 else "<h", payload)
            r.controls.append((key, value))
            if key == 0xD2E4 and r.tap_gate:
                (r.work / "tap-sent").touch()
                if not r.tap_gate.wait(3):
                    raise TimeoutError("Tap acknowledgement barrier expired")
            if r.watch_half and (key, value) == (0xD2C1, 2):
                (r.work / "half-down").touch()
            if key == 0xD2C8:
                if r.cut == "rec":
                    r.cut = None
                    raise ConnectionResetError  # accepted on wire, no acknowledgement
                if r.ignore_rec:
                    return 0x2001, b""
            if (key, value) == (0xD2C2, 2):
                r.shots += 1
                if r.shots == r.reject:
                    return 0x2019, b""
                if r.capture:
                    r.capture(r.shots)
        self.values[0xD215] = 0x8000 + (len(r.pending) if time.monotonic() >= r.ready_at else 0)
        if key == 0xFFFFC001 and r.pending:
            name, data = r.pending[0]
            if op == 0x1008:
                return 0x2001, bytes(8) + pack("<I", len(data)) + bytes(40) + mock_sony.string(name)
            if op == 0x1009:
                if r.swap:
                    r.swap = False
                    r.rename("album", "unplugged")
                    (r.work / "album").mkdir()
                if name == r.delay_after:
                    r.ready_at = float("inf")
                r.files.append(name)
                if r.delay_after and len(r.files) % 2 == 0:
                    (r.work / f"pair-{len(r.files) // 2}").touch()
                return 0x2001, r.pending.popleft()[1]
        return super().call(op, key, payload, frame)


class Rig:
    def __init__(self, work, exe):
        self.work, self.exe = work, exe
        self.sessions, self.controls, self.writes, self.files = [], [], [], []
        self.current = self.cut = self.capture = self.report = self.delay_after = None
        self.frames = self.retries = self.shots = self.ready_at = self.polls = 0
        self.reject = self.tap_gate = None
        self.ignore_rec = self.ignore_write = self.busy = self.swap = self.watch_half = False
        self.pending = deque()
        self.snap = {}

    def rename(self, old, new):
        source, target = self.work / old, self.work / new
        assert source.resolve().parent == target.resolve().parent == self.work.resolve()
        assert not target.exists()
        source.rename(target)

    def observe(self, label, action):
        self.snap[label] = Counts(len(self.sessions), self.frames, self.retries, self.shots, self.polls)
        action()

    def destination(self, label, dest, left=42):
        self.current.values.update({0xD222: dest, 0xD249: left})
        self.report = label

    def run(self, steps, hooks=None):
        barriers = {label: partial(self.observe, label, action) for label, action in (hooks or {}).items()}
        with ExitStack() as stack:
            props = EXTRA.copy()
            if self.capture:
                props[0x500E] = (6, 1, (1, 2, 3, 4))
            stack.enter_context(patch.dict(mock_sony.PROPS, props))
            stack.enter_context(patch.object(mock_sony, "Camera", lambda: Device(self)))
            server = stack.enter_context(socketserver.ThreadingTCPServer(("127.0.0.1", 0), mock_sony.Handler))
            host, port = server.server_address
            if host != "127.0.0.1":
                raise RuntimeError("QA must be loopback-only")
            server.daemon_threads = True
            frame = jpeg((1024, 576), 0)
            server.frame = pack("<IIII", 16, len(frame), 0, 0) + frame
            threading.Thread(target=server.serve_forever, args=(.05,), daemon=True).start()
            stack.callback(server.shutdown)
            states, self.events = run_app(self.exe, self.work, steps, barriers, size=(865, 544), port=port)
        assert self.snap.keys() == barriers.keys(), self.snap
        assert states["ready"]["size"] == [1024, 576] and states["ready"]["camera"]
        return states


def controls(r):
    center = [432.5, 269]
    quarter = [248.5, 165.5]  # 16:9 fit, no side panel at 865 x 544 logical pixels
    steps = LIVE + [
        ["set", "Scopes", 0], ["pointer", "down", *center], ["pointer", "up", *center],
        ["wait", "idle"], ["state", "tap"], ["click", "Zoom"],
        ["pointer", "down", *center], ["pointer", "move", 380, 250],
        ["pointer", "move", *center], ["pointer", "up", *center], ["wait", "idle"],
        ["set", "Mirror", 1], ["set", "SafeSize", 80], ["set", "Crop", 1],
        ["pointer", "down", *quarter], ["pointer", "up", *quarter], ["wait", "idle"],
        ["state", "cropped"], ["click", "Open(Controls)"], ["state", "top"],
    ]
    for command in ["af", "cancel", "mf:-3", "mf:-1", "mf:1", "mf:3", "zoom:-1", "zoom:1"]:
        steps += [["click", f'Command("{command}")'], ["wait", "idle"]]
    for name, (_, value) in PARAMETERS.items():
        if name in ("wb", "zoomMode"):
            steps += [["pointer", "wheel", 400, 270, -5 if name == "wb" else -25], ["state", name]]
        steps += [["click", f'Select(Camera("{name}"))'], ["click", f'SetParam("{name}", {value})'],
                  ["wait", "idle"]]
    steps += [["wait", "file:status-applied"], 150, ["state", "applied"], ["back"], ["click", "RecSony"], ["wait", "rec"],
              ["state", "recording"], ["click", "StopSony"], ["wait", "idle"], ["state", "stopped"]]
    s = r.run(steps)
    assert len(r.sessions) == 1
    assert r.writes == list(PARAMETERS.values()), r.writes
    assert s["applied"]["sony"]["settings"] == {k: v for k, (_, v) in PARAMETERS.items()}
    assert s["tap"]["sony"]["focus"] == [.5, .5], s["tap"]["sony"]["focus"]
    assert s["cropped"]["sony"]["focus"] == [.25, .25], s["cropped"]["view"]
    assert r.controls == [
        (0xD2E4, 320 << 16 | 240), (0xD2E4, 383 << 16 | 192),
        (0xD2C1, 2), (0xD2C1, 1), (0xD2E5, 2), (0xD2E5, 1),
        *((0xD2D1, v) for v in (-3, -1, 1, 3)), *((0xD2DD, v) for v in (-1, 0, 1, 0)),
        (0xD2C8, 2), (0xD2C8, 1),
    ], r.controls
    assert s["recording"]["rec"] and not s["stopped"]["rec"] and not s["stopped"]["sony"]["pending"]


def enabled(state, action):
    return any(row[0] == action for row in state["controls"])


def locked_setting(r):
    # The mode dial can be switched on the body while the picker is open.
    code, value = PARAMETERS["mode"]
    kind, initial, choices = mock_sony.PROPS[code]
    picker = 'Select(Camera("mode"))'
    option = f'SetParam("mode", {value})'

    def lock(on):
        mock_sony.PROPS[code] = (kind, initial, () if on else choices)
        if not on:
            r.report = "unlocked"
            r.ignore_write = True

    steps = LIVE + [
        ["click", "Open(Controls)"], ["click", picker], *sync("lock"),
        ["click", option], ["wait", "idle"], 350, ["state", "locked"],
        *sync("unlock"), ["wait", "file:status-unlocked"], 150,
        ["click", picker], ["click", option], ["wait", "file:status-ignored"], 150,
        *sync("retry"), ["click", picker], ["click", option], ["wait", "idle"],
        350, ["state", "changed"],
    ]
    s = r.run(steps, {"lock": partial(lock, True), "unlock": partial(lock, False),
                      "retry": lambda: setattr(r, "ignore_write", False)})
    assert not enabled(s["locked"], picker) and "недоступна" in s["locked"]["message"]
    assert s["retry"]["sony"]["settings"]["mode"] == initial
    assert s["changed"]["sony"]["settings"]["mode"] == value
    assert len(r.sessions) == 1 and r.writes == [(code, value)] * 2 and not r.controls


def body_controls(r):
    # The camera button wins a race against REC in both directions. No wire
    # command may toggle recording again, even if the UI still shows the old state.
    def toggle(value):
        r.current.values.update({0xD21D: value, 0xD284: 0})

    steps = LIVE + [
        *sync("started"), ["click", "RecSony"], ["wait", "rec"], ["state", "on"],
        *sync("stopped"), ["click", "StopSony"], ["wait", "idle"], 350, ["state", "off"],
        ["pointer", "down", 432.5, 269], ["pointer", "up", 432.5, 269],
        ["wait", "idle"], ["state", "no-touch"],
    ]
    s = r.run(steps, {"started": partial(toggle, 1), "stopped": partial(toggle, 0)})
    for label, recorded in [("on", True), ("off", False)]:
        assert s[label]["rec"] == recorded and not s[label]["sony"]["pending"]
        assert "Проверь статус REC" in s[label]["message"]
    assert s["no-touch"]["sony"]["focus"] is None and "фокус" in s["no-touch"]["message"]
    assert len(r.sessions) == 1 and not r.controls, r.controls


def profiles(r):
    # QA redirects all valid Sony endpoints to this rig's ephemeral loopback port.
    # Exercise IP validation, the direct-address shortcut, persistence and removal.
    address = "192.168.122.1"
    saved = f'Source(Wifi("{address}"))'
    keyboard = [["click", f"IpKey('{key}')"] for key in "192.0.2.1"]  # TEST-NET-1
    first = r.run([
        ["click", "Open(Sources)"], ["click", "Ip"], *keyboard,
        ["click", "Wifi"], ["state", "invalid"], ["back"], ["click", "Direct"],
        ["click", "Wifi"], ["wait", "camera"], ["state", "ready"],
    ])
    invalid = first["invalid"]
    assert "IPv4" in invalid["hint"] and not invalid["prefs"]["cameras"] and not invalid["camera"]
    prefs = first["ready"]["prefs"]
    assert len(r.sessions) == 1 and prefs["cameras"] == [{"Wifi": address}] and any(prefs["guid"])
    second = r.run([
        ["click", "Open(Sources)"], ["state", "persisted"], ["click", saved],
        ["wait", "camera"], ["state", "ready"], ["click", "Open(Sources)"],
        ["click", "Delete(0)"], ["state", "forgotten"], ["click", "Disconnect"],
        ["wait", "disconnected"], ["state", "done"],
    ])
    assert enabled(second["persisted"], saved) and second["ready"]["prefs"] == prefs
    assert second["forgotten"]["camera"] and not second["forgotten"]["prefs"]["cameras"]
    after_exit = json.loads((r.work / "preferences.json").read_bytes())
    assert not after_exit["cameras"] and after_exit["guid"] == prefs["guid"]
    assert len(r.sessions) == 2 and not r.controls and not second["done"]["camera"]


def busy_status(r):
    # The body can still send good JPEGs after its REC status has expired.
    # Fresh confirmation with unchanged bits must restore the recording frame.
    steps = LIVE + [["set", "Power", 2], ["click", "RecSony"], ["wait", "rec"],
                    ["capture", "confirmed"], *sync("busy-status"), 4450,
                    ["capture", "uncertain"], *sync("recover-status"), 1450,
                    ["state", "fresh"], ["click", "StopSony"], ["wait", "idle"], ["state", "off"]]
    s = r.run(steps, {"busy-status": lambda: setattr(r, "cut", "status-busy"),
                      "recover-status": lambda: setattr(r, "cut", None)})
    lost = s["recover-status"]
    assert lost["camera"] and not lost["waiting"] and not lost["rec"], "REC must expire independently of JPEGs"
    assert not enabled(lost, "RecSony") and lost["sony"]["stale"]
    assert r.snap["recover-status"].frames - r.snap["busy-status"].frames > 10
    assert s["fresh"]["rec"] and enabled(s["fresh"], "StopSony")
    assert not s["off"]["rec"] and not s["off"]["sony"]["stale"]
    assert len(r.sessions) == 1 and r.controls == [(0xD2C8, 2), (0xD2C8, 1)], r.controls


def reconnect(r):
    # Neither a busy camera nor a frozen picture should trigger reconnection.
    # A transport failure *after* click must not repeat the REC command.
    steps = LIVE + [["click", "Freeze"], 240, *sync("hold"), 620, *sync("held"),
                    ["click", "Freeze"], ["wait", "camera"], ["click", "Clean"],
                    ["capture", "healthy"], *sync("busy"), 4400, ["capture", "stale"],
                    *sync("stale"), 1200, *sync("recover"),
                    ["wait", "camera"], ["key", 9], ["state", "fresh"],
                    *sync("lose-ack"), ["click", "RecSony"], ["wait", "serial:2", 12000],
                    ["state", "recovered"], *sync("ignore-rec"), ["click", "RecSony"],
                    650, ["state", "pending"], ["wait", "idle", 10000], ["state", "unconfirmed"]]
    s = r.run(steps, {
        "hold": lambda: None, "held": lambda: None,
        "busy": lambda: setattr(r, "busy", True),
        "stale": lambda: None,
        "recover": lambda: setattr(r, "busy", False),
        "lose-ack": lambda: setattr(r, "cut", "rec"),
        "ignore-rec": lambda: setattr(r, "ignore_rec", True),
    })
    assert s["hold"]["frozen"] and r.snap["held"].frames == r.snap["hold"].frames, r.snap
    assert s["stale"]["waiting"] and s["stale"]["warning"] and s["stale"]["clean"]
    # Check that the warning reached the actual clean feed, not just model state.
    with Image.open(r.work / "healthy.jpg") as before, Image.open(r.work / "stale.jpg") as after:
        center = ImageChops.difference(before, after).crop((300, 250, 565, 294))
        assert sum(center.convert("L").histogram()[32:]) >= 100, "Clean feed hid the signal warning"
    assert 1 <= r.snap["recover"].retries - r.snap["stale"].retries <= 7, r.snap
    assert not s["fresh"]["warning"] and s["fresh"]["sony"]["serial"] == 1
    assert not s["recovered"]["rec"] and not s["recovered"]["sony"]["pending"]
    assert s["pending"]["sony"]["pending"] and not enabled(s["pending"], "RecSony")
    assert not s["unconfirmed"]["rec"] and "не подтвердила" in s["unconfirmed"]["message"]
    assert len(r.sessions) == 2 and r.controls == [(0xD2C8, 2)] * 2, (r.sessions, r.controls)


def ceiling(r, cut="all"):
    # A connection which shows a single JPEG and then dies must not reset the retry budget.
    steps = LIVE + [
        *sync("cut"), ["wait", "disconnected", 24000], ["state", "exhausted"], 800,
        *sync("restore"), ["click", "Open(Sources)"], ["click", 'Source(Wifi(""))'],
        ["wait", "camera"], ["state", "manual"],
    ]
    s = r.run(steps, {"cut": lambda: setattr(r, "cut", cut), "restore": lambda: setattr(r, "cut", None)})
    assert s["exhausted"]["warning"] and s["exhausted"]["sony"]["tries"] == 3
    assert not s["exhausted"]["camera"] and r.snap["restore"].sessions == 4, r.sessions
    assert len(r.sessions) == 5 and not r.controls
    if cut == "one":
        assert r.snap["restore"].frames - r.snap["cut"].frames == 3, r.snap
    delays = [round(b - a, 2) for a, b in zip(r.sessions, r.sessions[1:4])]
    print("Reconnect delays including initial session, seconds", delays, flush=True)
    assert all(t >= lower for t, lower in zip(delays, (1.2, 2.5, 5.1))), delays
    assert s["manual"]["sony"]["serial"] == 5 and not s["manual"]["warning"]


def cancel_retry(r):
    steps = LIVE + [
        *sync("cut"), ["wait", "file:lost"], 180, ["click", "Open(Sources)"], ["state", "backoff"],
        ["click", "Disconnect"], ["wait", "disconnected"], 1750, ["state", "cancelled"],
    ]
    s = r.run(steps, {"cut": lambda: setattr(r, "cut", "all")})
    assert s["backoff"]["sony"]["tries"] == 1 and enabled(s["backoff"], "Disconnect")
    assert not s["cancelled"]["camera"] and len(r.sessions) == 1 and not r.controls


def interrupted(r):
    # A new gesture invalidates the first AF acknowledgement. Losing a frozen
    # session must not leave the old still in place after a successful recovery.
    r.tap_gate = threading.Event()
    steps = LIVE + [
        ["set", "Scopes", 0], ["pointer", "down", 432.5, 269], ["pointer", "up", 432.5, 269],
        ["wait", "file:tap-sent"], ["pointer", "down", 300, 240],
        ["pointer", "move", 360, 240], ["pointer", "up", 360, 240], *sync("release"),
        ["wait", "idle"], ["state", "late"], ["click", "Freeze"], *sync("hold"),
        ["wait", "serial:2", 9000], ["state", "fresh"],
    ]
    s = r.run(steps, {"release": r.tap_gate.set, "hold": lambda: setattr(r, "cut", "status")})
    assert r.controls == [(0xD2E4, 320 << 16 | 240)] and s["late"]["sony"]["focus"] is None
    assert s["hold"]["frozen"] and not s["fresh"]["frozen"] and not s["fresh"]["warning"]
    assert len(r.sessions) == 2 and r.frames > r.snap["hold"].frames


def suspend(r):
    (r.work / "album").mkdir()
    r.watch_half = True
    r.capture = lambda n: r.pending.extend(pair("UNEXPECTED", n))
    steps = LIVE + [
        # The 10 s release belongs to Android. A minimized Windows monitor
        # keeps the session but sends no controls, status or preview requests.
        ["hide"], 300, *sync("hidden"), 10800, *sync("idle"),
        ["show"], ["wait", "camera"], 500, *sync("resume"),
        # Hide during the 260 ms half-press. AF must be released without a shutter.
        ["open", "folder", "album"], ["wait", "tether"], ["click", SHUTTER],
        ["wait", "file:half-down"], ["hide"], 700, ["show"], ["wait", "camera"], ["state", "cancelled"],
    ]
    s = r.run(steps, {name: lambda: None for name in ("hidden", "idle", "resume")})
    assert r.snap["hidden"] == r.snap["idle"], r.snap
    assert s["idle"]["ms"] - s["hidden"]["ms"] >= 10000
    assert s["hidden"]["present"] == s["idle"]["present"] < s["resume"]["present"]
    assert s["hidden"]["camera"] and s["resume"]["camera"] and not s["resume"]["warning"]
    assert r.snap["resume"].frames > r.snap["idle"].frames
    assert len(r.sessions) == 1 and s["cancelled"]["photo"]["tether"]
    assert r.controls == [(0xD2C1, 2), (0xD2C1, 1)] and not r.shots and not r.files


def check_studio(r, s):
    assert len(r.sessions) == 1
    assert s["studio"]["sony"]["dest"] == 17 and s["studio"]["photo"]["tether"]
    assert not enabled(s["before-folder"], SHUTTER) and enabled(s["studio"], SHUTTER)
    assert not r.pending
    assert r.controls == [(0xD2C1, 2), (0xD2C2, 2), (0xD2C2, 1), (0xD2C1, 1)] * r.shots, r.controls


def tether(r):
    album = r.work / "album"
    album.mkdir()
    # All three captures reuse a filename, as after a counter reset on the body.
    r.capture = lambda n: r.pending.extend(pair("DSC01234", n))

    def restore():
        r.rename("album", "replacement")
        r.rename("unplugged", "album")

    def burst(indices):
        for i in indices:
            r.pending.extend(reversed(pair(f"BURST{i:03}", i + 4)))

    steps = STUDIO + [
        ["click", SHUTTER], ["wait", "photo:DSC01234.JPG", 12000], ["state", "first"],
        ["key", 76], ["wait", "live"], ["key", 32], ["wait", "photo:DSC01234_1.JPG"],
        ["state", "second"], ["key", 76], ["wait", "live"],
        *sync("swap-at-read"), ["click", SHUTTER], ["wait", "blocked"], 800,
        ["state", "blocked"], ["key", 32], ["click", "Photo(Leave)"], 150,
        *sync("restore"), ["wait", "photo:DSC01234_2.JPG", 14000], ["state", "restored"],
        # A blocked exit must not execute later when a pending transfer completes.
        ["key", 76], ["wait", "live"], 850, ["wait", "folder:album", 1500],
        ["hide"], 350, *sync("burst"),
        ["wait", "file:album/BURST001.ARW", 15000], 9900, *sync("late-burst"),
        ["wait", "file:album/BURST002.ARW", 15000], 300, *sync("transferred"),
        ["show"], ["wait", "photo:BURST002.JPG", 12000], ["state", "latest"],
    ]
    s = r.run(steps, {
        "swap-at-read": lambda: setattr(r, "swap", True), "restore": restore,
        "burst": lambda: burst((0, 1)), "late-burst": lambda: burst((2,)), "transferred": lambda: None,
    })
    check_studio(r, s)
    assert r.shots == 3 and len(r.files) == 12, (r.shots, r.files)
    assert s["first"]["size"] == [6000, 4000]
    for i, label in enumerate(["first", "second", "restored"], start=1):
        state = s[label]["photo"]
        assert state["count"] == i and state["raw"] and not state["blocked"], state
        check_pair(album, "DSC01234" + (f"_{i-1}" if i > 1 else ""), i)
    assert not enabled(s["blocked"], SHUTTER)
    assert s["restore"]["photo"]["active"] and s["restore"]["photo"]["blocked"]
    assert not list((r.work / "replacement").iterdir()), "Replacement directory was modified"
    assert r.snap["burst"].frames == r.snap["transferred"].frames, "Hidden preview kept polling"
    assert s["late-burst"]["camera"] and s["late-burst"]["ms"] - s["burst"]["ms"] >= 10000
    assert s["burst"]["present"] == s["transferred"]["present"]
    for metric in ("thumb_requests", "analyses"):
        assert s["burst"]["photo"][metric] == s["transferred"]["photo"][metric], metric
    assert not any(e["event"] == "photo" and s["burst"]["ms"] < e["ms"] < s["transferred"]["ms"]
                   for e in r.events), "Hidden Studio displayed a frame"
    assert s["latest"]["photo"]["count"] == 6 and s["latest"]["photo"]["raw"]
    for i in range(3):
        check_pair(album, f"BURST{i:03}", i + 4)


def access(r):
    album = r.work / "album"
    album.mkdir()
    r.capture = lambda n: r.pending.extend(pair(f"SAFE{n}", n))

    hooks = {"unplug": lambda: r.rename("album", "unplugged"),
             "restore": lambda: r.rename("unplugged", "album")}
    steps = STUDIO + [
        *sync("unplug"), ["wait", "blocked"], ["state", "offline"], ["key", 32],
        *sync("restore"), ["wait", "tether"], ["state", "online"],
    ]
    for label, destination, photos in [("pc-only", 1, 42), ("card-only", 16, 42),
                                       ("full-card", 17, 0), ("safe", 17, 42)]:
        hooks["set-" + label] = partial(r.destination, label, destination, photos)
        steps += [*sync("set-" + label), ["wait", "file:status-" + label], 150,
                  ["state", label], ["key", 32]]
    steps += [["wait", "photo:SAFE1.JPG", 12000], ["state", "saved"]]
    s = r.run(steps, hooks)
    check_studio(r, s)
    assert s["offline"]["photo"]["offline"] and not s["offline"]["photo"]["tether"]
    assert s["online"]["photo"]["tether"] and enabled(s["online"], SHUTTER)
    assert [s[k]["sony"]["dest"] for k in ("pc-only", "card-only", "full-card")] == [1, 16, 17]
    assert s["full-card"]["sony"]["photos"] == 0
    assert not any(enabled(s[k], SHUTTER) for k in ("offline", "pc-only", "card-only", "full-card"))
    assert enabled(s["safe"], SHUTTER) and r.shots == 1 and len(r.files) == 2
    check_pair(album, "SAFE1", 1)


def card_only(r):
    # Without a tether folder only the explicit SD action can release the shutter.
    r.capture = lambda n: None
    steps = LIVE + [
        ["click", "Photo(Enter)"], ["wait", "live"], *sync("card"),
        ["wait", "file:status-card"], 150, ["state", "studio-card"], ["key", 32], ["wait", "idle"],
        ["click", "Open(Controls)"], *sync("explicit"), ["click", SD], ["wait", "idle"],
        *sync("pc"), ["wait", "file:status-pc"], 150, ["state", "pc-only"],
        ["back"], ["key", 32], ["wait", "idle"], ["state", "done"],
    ]
    s = r.run(steps, {"card": partial(r.destination, "card", 16), "explicit": lambda: None,
                      "pc": partial(r.destination, "pc", 1)})
    assert s["studio-card"]["sony"]["dest"] == 16 and not enabled(s["studio-card"], SHUTTER)
    assert not s["studio-card"]["photo"]["folder"] and not s["studio-card"]["photo"]["tether"]
    assert enabled(s["explicit"], SD) and not r.snap["explicit"].shots
    assert s["pc-only"]["sony"]["dest"] == 1 and not enabled(s["pc-only"], SD)
    assert not enabled(s["pc-only"], SHUTTER) and not enabled(s["done"], SHUTTER)
    assert r.snap["pc"].shots == r.shots == 1 and not r.files
    assert r.controls == [(0xD2C1, 2), (0xD2C2, 2), (0xD2C2, 1), (0xD2C1, 1)], r.controls


def changed_destination(r):
    # Switch destination on the body while the corresponding button is still
    # enabled. The last status read before half-press must reject both changes.
    (r.work / "album").mkdir()
    r.capture = lambda n: None
    steps = LIVE + [
        ["click", "Photo(Enter)"], ["wait", "live"], *sync("card"),
        ["wait", "file:status-card"], 150, ["click", "Open(Controls)"], *sync("to-pc"),
        ["click", SD], ["wait", "idle"], ["wait", "file:status-to-pc"], 250,
        ["state", "changed-pc"], ["back"], ["open", "folder", "album"], ["wait", "tether"],
        *sync("pc"), ["wait", "file:status-pc"], 60, *sync("to-card"),
        ["click", SHUTTER], ["wait", "idle"], ["wait", "file:status-to-card"], 250,
        ["state", "changed-card"],
    ]
    hooks = {name: partial(r.destination, name, dest) for name, dest in
             [("card", 16), ("to-pc", 17), ("pc", 17), ("to-card", 16)]}
    s = r.run(steps, hooks)
    assert enabled(s["to-pc"], SD) and enabled(s["to-card"], SHUTTER)
    assert s["changed-pc"]["sony"]["dest"] == 17 and "Camera Only" in s["changed-pc"]["message"]
    assert s["changed-card"]["sony"]["dest"] == 16 and "PC + Camera" in s["changed-card"]["message"]
    assert not r.controls and not r.files, r.controls


def switch(r):
    old, new = r.work / "album", r.work / "next"
    old.mkdir()
    new.mkdir()

    def capture(n):
        r.pending.extend(pair(f"FRAME{n}", n))
        r.ready_at = time.monotonic() + .5

    r.capture = capture
    r.delay_after = "FRAME1.ARW"
    steps = STUDIO + [
        ["click", SHUTTER], ["open", "folder", "next"], ["state", "requested"],
        ["wait", "file:album/FRAME1.ARW", 12000], ["wait", "folder:next", 12000],
        *sync("release-companion"), ["wait", "file:album/FRAME1.JPG", 12000],
        ["state", "changed"], ["key", 32], ["wait", "photo:FRAME2.JPG", 12000],
        ["state", "new-album"],
    ]
    s = r.run(steps, {"release-companion": lambda: setattr(r, "ready_at", 0)})
    check_studio(r, s)
    assert r.shots == 2 and len(r.files) == 4, r.files
    assert s["changed"]["photo"]["count"] == 0
    assert s["new-album"]["photo"]["count"] == 1 and s["new-album"]["photo"]["raw"]
    check_pair(old, "FRAME1", 1)
    check_pair(new, "FRAME2", 2)
    assert not list(old.glob("FRAME2.*")) and not list(new.glob("FRAME1.*"))


def burst_switch(r, stems):
    """All shutter acknowledgements precede all files, and each pair arrives separately."""
    old, new = r.work / "album", r.work / "next"
    old.mkdir()
    new.mkdir()
    tails = []

    def capture(n):
        # A JPEG-first pair tests the other order across a filename rollover.
        files = pair(stems[n - 1], n)
        if n == 2:
            files.reverse()
        tails.append(files[-1][0])
        r.ready_at = float("inf")
        r.pending.extend(files)

    def release(index):
        r.delay_after = tails[index]
        r.ready_at = 0

    r.capture = capture
    steps = STUDIO.copy()
    for i in range(len(stems)):
        steps.append(["click", SHUTTER] if i % 2 == 0 else ["key", 32])
        if i == len(stems) - 1:
            steps.append(["open", "folder", "next"])
        steps.append(["wait", "idle"])
    hooks = {}
    for i in range(len(stems)):
        label = f"release-{i + 1}"
        hooks[label] = partial(release, i)
        steps += [*sync(label), ["wait", f"file:pair-{i + 1}"]]
        if i + 1 < len(stems):
            steps.append(1200)  # deliberately exceed the companion settling window
    steps += [["wait", "folder:next", 12000], ["state", "changed"]]
    s = r.run(steps, hooks)
    check_studio(r, s)
    assert r.shots == len(stems) and len(r.files) == 2 * len(stems), r.files
    assert all(s[label]["photo"]["folder"] == "album" for label in hooks)
    assert not list(new.iterdir()), f"Previous burst leaked to next folder: {list(new.iterdir())}"
    assert s["changed"]["photo"]["count"] == 0
    for i, stem in enumerate(stems):
        repeats = stems[:i].count(stem)
        check_pair(old, stem + (f"_{repeats}" if repeats else ""), i + 1)


def rejected(r):
    # A busy response to the second click must neither cancel the first capture
    # nor hold the album open waiting for a file the camera will never send.
    old, new = r.work / "album", r.work / "next"
    old.mkdir()
    new.mkdir()
    r.reject = 2
    r.capture = lambda n: r.pending.extend(pair("ACCEPTED", n))
    r.ready_at = float("inf")
    steps = STUDIO + [
        ["click", SHUTTER], ["wait", "idle"], ["click", SHUTTER], ["open", "folder", "next"],
        ["wait", "idle"], 1200, *sync("release"), ["wait", "file:album/ACCEPTED.JPG", 10000],
        ["wait", "folder:next", 4000], ["state", "changed"],
    ]
    s = r.run(steps, {"release": lambda: setattr(r, "ready_at", 0)})
    check_studio(r, s)
    assert r.shots == 2 and r.files == ["ACCEPTED.ARW", "ACCEPTED.JPG"]
    assert s["release"]["photo"]["folder"] == "album" and not list(new.iterdir())
    check_pair(old, "ACCEPTED", 1)


def simultaneous(r, late_fifo=False):
    """Make six objects ready in one poll or delay a repeated-name JPEG batch."""
    old, new = r.work / "album", r.work / "next"
    old.mkdir()
    new.mkdir()
    photos = []
    r.capture = lambda n: photos.append(pair("BURST" if late_fifo else f"FAST{n}", n))

    def publish():
        assert len(photos) == 3, "A repeated Space while busy issued an extra shutter"
        r.pending.extend(photo[0] for photo in photos)
        if not late_fifo:
            r.pending.extend([photos[1][1], photos[0][1], photos[2][1]])

    def companions():
        # A temporary replacement at the old path must not receive the late JPEGs.
        r.rename("album", "unplugged")
        old.mkdir()
        r.pending.extend(photo[1] for photo in photos)

    def restore():
        r.rename("album", "replacement")
        r.rename("unplugged", "album")

    steps = STUDIO + [
        ["click", SHUTTER], ["key", 32], ["key", 32], ["wait", "idle"],
        ["key", 32], ["key", 32], ["wait", "idle"],
        ["click", SHUTTER], ["open", "folder", "next"], ["wait", "idle"],
        *sync("publish"),
    ]
    hooks = {"publish": publish}
    if late_fifo:
        hooks.update(companions=companions, restore=restore)
        steps += [["wait", "file:album/BURST_2.ARW", 12000], ["wait", "folder:next", 4000],
                  *sync("companions"), ["wait", "blocked"], *sync("restore"),
                  ["wait", "file:album/BURST_2.JPG", 12000]]
    else:
        steps.append(["wait", "file:album/FAST3.JPG", 12000])
    steps += [["wait", "folder:next", 4000], ["state", "changed"]]
    s = r.run(steps, hooks)
    check_studio(r, s)
    assert r.shots == 3 and len(r.files) == 6 and not list(new.iterdir())
    assert s["changed"]["photo"]["count"] == 0
    if late_fifo:
        assert s["restore"]["photo"]["blocked"] and not list((r.work / "replacement").iterdir())
    names = ("BURST", "BURST_1", "BURST_2") if late_fifo else ("FAST1", "FAST2", "FAST3")
    for i, name in enumerate(names, 1):
        check_pair(old, name, i)


CASES = {"controls": controls, "reconnect": reconnect, "ceiling": ceiling, "flap": partial(ceiling, cut="one"),
         "profiles": profiles, "locked": locked_setting, "body": body_controls, "status": busy_status,
         "cancel": cancel_retry, "interrupted": interrupted, "suspend": suspend, "card": card_only,
         "destination": changed_destination,
         "access": access, "tether": tether, "switch": switch, "rejected": rejected,
         "simultaneous": simultaneous, "fifo": partial(simultaneous, late_fifo=True),
         "double": partial(burst_switch, stems=["DSC00009", "DSC00010"]),
         "triple": partial(burst_switch, stems=["DSC09999", "DSC00001", "DSC00001"])}


def main():
    if hasattr(sys.stdout, "reconfigure"):
        sys.stdout.reconfigure(encoding="utf-8")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--exe", type=Path, default=EXE)
    parser.add_argument("--scenario", choices=["all", *CASES], default="all")
    args = parser.parse_args()
    if not __debug__:
        raise RuntimeError("Assertions must be enabled")
    if sys.platform != "win32":
        parser.error("Sony integration needs Windows")
    exe = args.exe.resolve(strict=True)
    binary = exe.read_bytes()
    if b"probe.json" not in binary or b"LUMA_QA" not in binary:
        parser.error("Use a Windows executable built with --features qa")
    del binary
    base = ROOT / "build" / "one-sony-temp"
    base.mkdir(parents=True, exist_ok=True)
    for name, scenario in CASES.items():
        if args.scenario in ("all", name):
            folder = Path(tempfile.mkdtemp(dir=base, prefix=name + "-"))
            print("RUN", folder, flush=True)
            rig = Rig(folder, exe)
            scenario(rig)
            print("PASS", name, "sessions", len(rig.sessions), "frames", rig.frames,
                  "settings", len(rig.writes), "shutters", rig.shots, "files", len(rig.files), flush=True)


if __name__ == "__main__":
    main()
