"""Sony's separate HTTP preview must go idle whenever its consumer is paused."""
import argparse
from http.server import BaseHTTPRequestHandler
import os
from pathlib import Path
import re
from struct import pack
import tempfile
import threading
import time

from playwright.sync_api import expect, sync_playwright

from desktop_smoke import Fixture, ROOT, servers
import mock_sony
from reconnect_smoke import until


class Camera(mock_sony.Camera):
    sessions = moves = object_frames = 0
    hold_status = False
    stalled = threading.Event()
    release = threading.Event()

    def call(self, op, key, payload, frame):
        if op == 0x1002:
            Camera.sessions += 1
        if op == 0x9207:
            Camera.moves += 1
        if op == 0x1009:
            Camera.object_frames += 1
        code, data = super().call(op, key, payload, frame)
        if op == 0x9209:
            if Camera.hold_status:
                Camera.stalled.set()
                Camera.release.wait(3.5)
            url = f"http://{args.bind}:60152/liveviewstream"
            prop = pack("<HHBBB", 0xD278, 0xffff, 0, 1, 0) + mock_sony.string(url) + b"\x00"
            data = pack("<Q", len(mock_sony.PROPS)+1) + data[8:] + prop
        return code, data


class Preview(BaseHTTPRequestHandler):
    opened = active = frames = 0
    ready = threading.Event()

    def log_message(self, *_):
        pass

    def do_GET(self):
        if self.path != "/liveviewstream":
            return self.send_error(404)
        self.send_response(200)
        self.send_header("Content-Type", "application/octet-stream")
        self.end_headers()
        self.connection.settimeout(3)
        Preview.opened += 1
        Preview.active += 1
        try:
            Preview.ready.wait(2)
            while True:
                self.wfile.write(self.server.frame)
                Preview.frames += 1
                time.sleep(.035)
        except OSError:
            pass
        finally:
            Preview.active -= 1


def check(page, url):
    errors = []
    page.on("pageerror", lambda e: errors.append(str(e)))
    Preview.ready.set()
    page.goto(url)
    until(page, "original.width>1")
    page.click("#source")
    page.fill("#ip", args.bind)
    page.click("#wifi")
    expect(page.locator("#badge")).to_contain_text("LIVE")
    until(page, "online&&original.height===853")
    for mode in ("freeze", "hidden", "review"):
        if mode == "freeze":
            page.click("#freeze")
            until(page, "frozen")
        elif mode == "hidden":
            page.evaluate("Object.defineProperty(document,'hidden',{value:true,configurable:true});visibility()")
            until(page, "sleeping")
        else:
            page.click("#photoMode")
            page.locator(".roll button").first.click()
            until(page, "studio.review")
        page.wait_for_timeout(600)
        before = Preview.frames
        page.wait_for_timeout(4100 if mode == "freeze" else 1100)
        delta = Preview.frames-before
        print(mode, "frames during pause:", delta, "HTTP connections:", Preview.active, flush=True)
        assert delta == 0 and Preview.active == 0, mode
        opened = Preview.opened
        Preview.ready.clear()
        try:
            if mode == "freeze":
                page.click("#freeze")
            elif mode == "hidden":
                page.evaluate("delete document.hidden;visibility()")
            else:
                page.keyboard.press("l")
            assert page.evaluate("""() => $('warning').hidden && $('still').disabled &&
                !$('badge').textContent.includes('LIVE') &&
                (!studio || !$('pCaption').firstElementChild.textContent.includes('LIVE'))"""), mode
        finally:
            Preview.ready.set()
        until(page, "online&&!frozen&&!sleeping&&!studio?.review&&performance.now()-frameTime<300")
        until(page, "!$('still').disabled&&$('badge').textContent.includes('LIVE')")
        until(page, "performance.now()-frameTime<300&&$('warning').hidden")
        page.wait_for_timeout(400)
        assert Preview.frames > before and Preview.active == 1 and Preview.opened == opened+1
        assert Camera.sessions == 1 and not Camera.moves and not Camera.object_frames
    page.click("#pBack")
    # The HTTP reader must not wait behind a stalled status or shutter command.
    Camera.hold_status = True
    page.evaluate("clearTimeout(pollTimer); void poll(version)")
    assert Camera.stalled.wait(3), "Could not hold camera status"
    try:
        page.wait_for_timeout(150)
        page.evaluate("Object.defineProperty(document,'hidden',{value:true,configurable:true});visibility()")
        page.wait_for_timeout(650)
        before = Preview.frames
        page.wait_for_timeout(800)
        print("blocked PTP, frames in background:", Preview.frames-before, flush=True)
        assert Preview.active == 0 and Preview.frames == before, "HTTP runs behind blocked status"
    finally:
        Camera.release.set()
    page.evaluate("delete document.hidden;visibility()")
    until(page, "online&&!sleeping&&!$('still').disabled&&performance.now()-frameTime<300")
    assert Preview.active == 1 and Camera.sessions == 1 and not Camera.moves
    page.click("#source")
    page.click("#disconnect")
    until(page, "!online")
    page.wait_for_timeout(500)
    assert Preview.active == 0 and not errors, errors
    print("PASS one PTP session, HTTP released on all three pauses and disconnect")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bind", type=mock_sony.local_ipv4, required=True)
    args = parser.parse_args()
    if not __debug__ or args.bind == "127.0.0.1":
        parser.error("Use a private adapter IPv4 and leave assertions enabled")
    mock_sony.Camera = Camera
    jpeg = (ROOT / "web/teton.jpg").read_bytes()
    try:
        with tempfile.TemporaryDirectory(prefix="LUMA-HTTP-") as directory, Fixture((args.bind, 60152), Preview) as http:
            os.environ["LUMA_TEST_FOLDER"] = directory
            (Path(directory) / "Photo.JPG").write_bytes(jpeg)
            http.frame = pack("<IIII", 16, len(jpeg), 0, 0) + jpeg
            threading.Thread(target=http.serve_forever, daemon=True).start()
            try:
                with servers(args.bind, jpeg) as launch, sync_playwright() as pw:
                    with pw.chromium.launch() as browser:
                        check(browser.new_page(), launch)
            finally:
                http.shutdown()
    except Exception as error:
        detail = re.sub(r"[a-fA-F0-9-]{36}", "<redacted>", str(error))
        raise SystemExit(f"FAIL {type(error).__name__} {detail[:600]}") from None
