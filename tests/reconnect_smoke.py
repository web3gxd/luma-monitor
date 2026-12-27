"""Interrupt real PTP/IP sockets on the mock adapter. Never contact a camera."""
import argparse
from io import BytesIO
import os
import re
import threading
import time

from PIL import Image
from playwright.sync_api import expect, sync_playwright

from desktop_smoke import ROOT, servers
import mock_sony


class UnstableCamera(mock_sony.Camera):
    sessions = []

    def __init__(self):
        super().__init__()
        self.frames = self.empty = self.shutters = self.moves = 0
        self.busy = False
        self.drop = False
        self.silent = False
        self.waiting = threading.Event()
        self.resume = threading.Event()
        self.sessions.append(self)

    def call(self, op, key, payload, frame):
        if self.drop:
            raise EOFError
        if op == 0x1009 and key == 0xffffc002:
            if self.busy:
                self.empty += 1
                return 0x2019, b""
            if self.silent:
                self.waiting.set()
                self.resume.wait(15)
                self.silent = False
            self.frames += 1
        if op == 0x9207 and key == 0xd2c2 and payload == b"\x02\x00":
            self.shutters += 1
        if op == 0x9207 and key == 0xd2c8:
            self.moves += 1
        return super().call(op, key, payload, frame)


def connect(page, ip):
    page.click("#source")
    if not UnstableCamera.sessions:
        page.fill("#ip", ip)
        page.click("#wifi")
    else:
        page.locator("#savedCameras button").first.click()
    expect(page.locator("#source")).to_contain_text("ZV-E10")
    expect(page.locator("#badge")).to_contain_text("LIVE", timeout=15000)
    expect(page.locator("#warning")).to_be_hidden()
    assert len(UnstableCamera.sessions) > 0
    camera = UnstableCamera.sessions[-1]
    assert camera.frames > 0 and not camera.shutters and not camera.moves
    return camera


def until(page, expression):
    # Playwright's wait_for_function uses eval, disabled by the packaged site's CSP.
    deadline = time.monotonic() + 5
    while not page.evaluate(expression):
        if time.monotonic() >= deadline:
            raise AssertionError(expression)
        page.wait_for_timeout(40)


def check(page, url, ip, cycles):
    errors = []
    page.on("pageerror", lambda e: errors.append(str(e)))
    page.set_default_timeout(12000)
    page.goto(url)
    until(page, "original.width>1")
    camera = connect(page, ip)
    page.click("#log")
    page.click("#peak")
    page.click("#freeze")
    page.wait_for_timeout(350)
    held = camera.frames
    page.wait_for_timeout(1250)
    assert held == camera.frames, (held,camera.frames)
    page.click("#freeze")
    until(page, "!frozen && performance.now()-frameTime<350")
    camera.busy = True
    expect(page.locator("#warning")).to_be_visible(timeout=6000)
    expect(page.locator("#badge")).not_to_contain_text("LIVE")
    expect(page.locator("#local")).to_be_disabled()
    expect(page.locator("#still")).to_be_disabled()
    timeouts = camera.empty
    page.wait_for_timeout(1200)
    retry = camera.empty-timeouts
    assert 1 <= retry <= 6, retry
    camera.busy = False
    expect(page.locator("#warning")).to_be_hidden(timeout=3000)
    expect(page.locator("#local")).to_be_enabled()
    expect(page.locator("#badge")).to_contain_text("LIVE")
    print(f"PASS freeze, busy, {retry} retries in 1.2 s, recovery without reconnect", flush=True)

    # A stalled transport also blocks status on the serialized camera worker.
    camera.silent = True
    assert camera.waiting.wait(5)
    try:
        # Record the actual transition. Playwright's exponential retry loop can
        # poll at 3.8 s and then miss the entire 4.0–4.6 s window.
        age = page.evaluate("""() => new Promise(resolve=>{
            const warning=$('warning');
            const done=()=>{
                observer.disconnect();clearTimeout(timeout);
                resolve(warning.hidden?-1:performance.now()-frameTime);
            };
            const observer=new MutationObserver(done);
            const timeout=setTimeout(done,4600);
            observer.observe(warning,{attributes:true,attributeFilter:['hidden']});
            if(!warning.hidden)done();
        })""")
        assert 4000 <= age <= 4600, f"Frame age when stalled: {age} ms"
        expect(page.locator("#warning")).to_be_visible(timeout=500)
        expect(page.locator("#badge")).not_to_contain_text("LIVE")
    finally:
        camera.resume.set()
    expect(page.locator("#warning")).to_be_hidden(timeout=3000)
    print(f"PASS silent socket marked stale in {age:.0f} ms, recovered before read timeout", flush=True)

    # A reply arriving just after the socket deadline must not desynchronize transaction IDs.
    camera.waiting.clear()
    camera.resume.clear()
    camera.silent = True
    assert camera.waiting.wait(5)
    try:
        page.wait_for_timeout(5400)
        expect(page.locator("#warning")).to_be_visible(timeout=500)
        expect(page.locator("#badge")).not_to_contain_text("LIVE")
    finally:
        camera.resume.set()
    expect(page.locator("#badge")).to_contain_text("LIVE", timeout=4500)
    assert len(UnstableCamera.sessions) == 1 and not camera.shutters and not camera.moves
    print("PASS late PTP response drained, same session and no control replay", flush=True)

    for cycle in range(cycles):
        if cycle == 0:
            page.click("#camera")
            page.click("#photo")
            expect(page.locator("#photo")).to_be_enabled()
            page.click("#close")
            page.click("#rec")
            expect(page.locator("#film")).to_contain_text("REC SONY")
            assert camera.moves == 1 and camera.shutters == 1
        start = time.monotonic()
        camera.drop = True
        expect(page.locator("#rec")).to_be_hidden(timeout=8000)
        expect(page.locator("#film")).to_be_hidden()
        expect(page.locator("#badge")).not_to_contain_text("LIVE")
        expect(page.locator("#warning")).to_be_visible()
        until(page, "!working")
        lost = time.monotonic()
        camera = connect(page, ip)
        assert len(UnstableCamera.sessions) == cycle + 2
        assert page.evaluate("opt.log&&opt.peak&&!pending&&online")
        print(f"PASS {cycle+1} socket dropped, offline in {lost-start:.2f} s, "
              f"reconnected in {time.monotonic()-lost:.2f} s, no command replay", flush=True)
    # Exhausting the grace period must eventually close a completely silent connection.
    camera.silent = True
    assert camera.waiting.wait(5)
    begin = time.monotonic()
    try:
        expect(page.locator("#warning")).to_be_visible(timeout=6000)
        expect(page.locator("#rec")).to_be_hidden(timeout=6500)
        expect(page.locator("#badge")).not_to_contain_text("LIVE")
        assert not camera.moves and not camera.shutters
        assert len(UnstableCamera.sessions) == cycles + 1
        print(f"PASS silent peer closed after {time.monotonic()-begin:.2f} s without reconnect", flush=True)
    finally:
        camera.resume.set()
    assert not errors, errors


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bind", type=mock_sony.local_ipv4, required=True)
    parser.add_argument("--cycles", type=int, default=2)
    args = parser.parse_args()
    if not __debug__ or args.bind == "127.0.0.1" or args.cycles < 1:
        parser.error("Use a private adapter IPv4 and leave assertions enabled")
    os.environ.pop("DEBUG", None)
    os.environ.pop("PWDEBUG", None)
    mock_sony.Camera = UnstableCamera
    with Image.open(ROOT / "web/teton.jpg") as source, BytesIO() as data:
        source.crop((0,66,1280,786)).resize((1024,576)).save(data, format="JPEG", quality=78)
        jpeg = data.getvalue()
    try:
        with servers(args.bind, jpeg) as launch, sync_playwright() as pw:
            with pw.chromium.launch() as browser:
                check(browser.new_page(), launch, args.bind, args.cycles)
    except Exception as error:
        detail = re.sub(r"[a-fA-F0-9-]{36}", "<redacted>", str(error))
        raise SystemExit(f"FAIL {type(error).__name__} {detail[:600]}") from None
