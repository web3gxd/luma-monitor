"""Windows smoke test (Playwright, Pillow). Run with --bind <local RFC 1918 IPv4 on a virtual adapter>."""
import argparse
from contextlib import contextmanager
import os
from pathlib import Path
import re
import socketserver
from struct import pack
import subprocess
import threading

from playwright.sync_api import expect, sync_playwright

import mock_sony
from web_smoke import displayed_image


ROOT = Path(__file__).resolve().parents[1]
EXE = Path(os.environ.get("LUMA_RELEASE", ROOT / "release")) / "LUMA Monitor/LUMA Monitor.exe"


class Fixture(socketserver.ThreadingTCPServer):
    daemon_threads = True

    def verify_request(self, request, client_address):
        return client_address[0] == self.server_address[0]


@contextmanager
def servers(ip, jpeg):
    with Fixture((ip, mock_sony.PORT), mock_sony.Handler) as camera:
        camera.frame = pack("<IIII", 16, len(jpeg), 0, 0) + jpeg
        worker = threading.Thread(target=camera.serve_forever, daemon=True)
        worker.start()
        try:
            cmd = [str(EXE), "--test-server"]
            with subprocess.Popen(cmd, cwd=EXE.parent, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True,
                                  creationflags=subprocess.CREATE_NO_WINDOW) as desktop:
                timeout = threading.Timer(30, desktop.terminate)
                timeout.start()
                try:
                    launch = desktop.stdout.readline().strip()
                    timeout.cancel()
                    if not re.fullmatch(r"http://127\.0\.0\.1:\d+/#[-0-9a-f]{36}", launch):
                        raise RuntimeError("Windows launcher did not start. Check release contents.")
                    yield launch
                finally:
                    timeout.cancel()
                    if desktop.poll() is None:
                        desktop.terminate()
                    desktop.wait(timeout=10)
        finally:
            camera.shutdown()
            worker.join()


def check(page, launch, ip, jpeg):
    errors = []
    page.on("pageerror", lambda error: errors.append(error.name))
    page.set_default_timeout(12000)
    base = launch.partition("#")[0]
    for path in ("api?cmd=status", "frame"):
        assert page.request.get(base + path).status == 403
    print("PASS unauthenticated /api and /frame rejected (403)", flush=True)

    page.goto(launch)
    expect(page.locator("#pixels")).to_have_text(re.compile(r"\d{3,}×\d{3,}"))
    assert page.url == base, "Session URL fragment retained"
    screen = page.locator("#screen")
    expect(screen).to_be_visible()
    picture = displayed_image(page)
    colors = {picture.getpixel((x, picture.height // 3)) for x in range(0, picture.width, 3)}
    assert len(colors) > 32, "Demo did not reach the compositor"
    print("PASS demo canvas rendered", flush=True)

    page.click("#source")
    page.fill("#ip", ip)
    with page.expect_response(lambda r: r.url == base + "frame" and r.status == 200, timeout=25000):
        page.click("#wifi")
        expect(page.locator("#source")).to_contain_text("ZV-E10", timeout=10000)
    # Chromium can discard the body of a consumed blob. Read a separate frame for byte comparison.
    live = page.request.get(base + "frame", headers={"X-Luma": launch.partition("#")[2]})
    assert live.status == 200 and live.body() == jpeg, "GetObject JPEG mismatch"
    expect(page.locator("#badge")).to_contain_text("LIVE")
    expect(page.locator("#battery")).to_contain_text("84%")
    expect(page.locator("#local")).to_be_enabled(timeout=10000)
    expect(page.locator("#warning")).to_be_hidden()
    print(f"PASS Wi-Fi PTP/IP, live JPEG {len(jpeg)} bytes, battery 84%", flush=True)

    page.click("#camera")
    iso = page.locator("#setting-iso")
    expect(iso).to_have_value("400")
    iso.select_option("800")
    expect(iso).to_have_attribute("data-key", re.compile(r'"value":800[,}]'))
    page.click("#close")
    page.click("#rec")
    expect(page.locator("#film")).to_be_visible()
    expect(page.locator("#film")).to_contain_text("REC SONY")
    page.click("#rec")
    expect(page.locator("#film")).to_be_hidden()
    expect(page.locator("#rec")).to_be_enabled()
    print("PASS ISO 400 -> 800 confirmed by poll, Sony REC start/stop", flush=True)

    assert page.evaluate("""() => {
        $('safeSize').value='80';
        $('crop').checked=$('safe').checked=true;
        refreshOptions();
        return sourcePoint(0,0).every(v=>Math.abs(v-.1)<1e-6);
    }""")
    page.click("#power")
    page.click("#measure")
    page.click("#side")
    page.evaluate("sampleRun.meters=0")
    for _ in range(50):
        if page.evaluate("sampleRun.frames>=10"):
            break
        page.wait_for_timeout(100)
    else:
        raise AssertionError("Profiler did not receive ten frames")
    page.evaluate("endMeasurement()")
    assert "Графики 0 раз" in page.text_content("#metrics")
    assert "fps" in page.text_content("#metrics")
    page.click("#side")
    print("PASS viewfinder crop, profiler, zero hidden graphs",flush=True)

    with page.expect_download() as save:
        page.click("#still")
    still = save.value.path().read_bytes()
    from PIL import Image, ImageChops, ImageStat
    from io import BytesIO
    diff = ImageChops.difference(Image.open(BytesIO(still)), Image.open(BytesIO(jpeg)))
    assert max(ImageStat.Stat(diff).mean)<5
    assert still.startswith(b"\xff\xd8") and still.endswith(b"\xff\xd9") and len(still) > 1024
    print(f"PASS preview JPEG download {len(still)} bytes", flush=True)

    page.click("#local")
    expect(page.locator("#local span")).to_have_text(re.compile(r"00:00:0[2-9]"))
    with page.expect_download() as clip:
        page.click("#local")
    data = clip.value.path().read_bytes()
    assert len(data) > 1024 and (data.startswith(b"\x1aE\xdf\xa3") or data[4:8] == b"ftyp")
    print(f"PASS silent preview recording {len(data)} bytes", flush=True)

    page.click("#source")
    expect(page.locator("#savedCameras")).to_contain_text(ip)
    with page.expect_response(base + "api?cmd=disconnect") as response:
        page.click("#disconnect")
    assert response.value.json() == {"online": False}
    expect(page.locator("#rec")).to_be_hidden()
    expect(page.locator("#badge")).to_have_text("ДЕМО")
    print("PASS disconnect and return to demo", flush=True)

    page.click("#media")
    page.locator("#takes button").first.click()
    expect(page.locator("#player")).to_be_visible()
    expect(page.locator("#elapsed")).to_have_text(re.compile(r"00:00:0[1-9]"))
    assert page.locator("#video").evaluate("v => v.currentTime > .1 && v.videoWidth > 100 && v.videoHeight > 100 && !v.error")
    assert not errors, f"Browser errors: {errors}"
    print("PASS playback and no uncaught browser errors", flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bind", type=mock_sony.local_ipv4, required=True)
    args = parser.parse_args()
    if args.bind == "127.0.0.1" or not __debug__:
        parser.error("Use a private adapter IPv4 and leave Python assertions enabled")
    image = (ROOT / "web/teton.jpg").read_bytes()
    os.environ.pop("DEBUG", None)  # Playwright traces would include the temporary launch URL.
    os.environ.pop("PWDEBUG", None)
    try:
        with servers(args.bind, image) as url, sync_playwright() as pw:
            browser = pw.chromium.launch(headless=True, args=["--use-fake-device-for-media-stream"])
            try:
                page = browser.new_page(viewport={"width": 1360, "height": 840}, accept_downloads=True)
                page.context.grant_permissions([])
                check(page, url, args.bind, image)
            finally:
                browser.close()
    except Exception as error:
        detail = re.sub(r"[a-fA-F0-9-]{36}", "<redacted>", str(error))
        raise SystemExit(f"FAIL {type(error).__name__}: {detail[:600]}") from None
