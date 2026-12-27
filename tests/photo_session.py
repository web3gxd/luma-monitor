"""Repeated transfers, collision handling and XMP after a restart. No physical camera."""

import argparse
import hashlib
import os
import statistics
import tempfile
import time
import xml.etree.ElementTree as ET
from io import BytesIO
from pathlib import Path
from struct import pack
from typing import ClassVar

import desktop_smoke
import mock_sony
from endurance import desktop_process
from photo_smoke import StudioCamera
from PIL import Image
from playwright.sync_api import expect, sync_playwright
from reconnect_smoke import until


class SessionCamera(StudioCamera):
    hashes: ClassVar[list[list[bytes]]] = []
    raw_payload = jpeg_payload = b""

    def capture(self):
        i = len(self.hashes)
        # Unique tag in the JPEG comment and synthetic RAW. Identical camera names.
        raw = b"II*\0" + pack("<I", i) + self.raw_payload
        jpeg = b"\xff\xd8\xff\xfe" + pack(">HI", 6, i) + self.jpeg_payload
        self.hashes.append([hashlib.sha256(blob).digest() for blob in (raw, jpeg)])
        pair = [("DSC01234.ARW", raw), ("DSC01234.JPG", jpeg)]
        return pair if i % 2 == 0 else pair[::-1]


def name(i):
    return "DSC01234" + (f"_{i}" if i else "")


def verify_folder(root, shots):
    assert len(SessionCamera.hashes) == StudioCamera.shutter_count == shots
    assert len(list(root.iterdir())) == shots * 3
    for i, hashes in enumerate(SessionCamera.hashes):
        for ext, digest in zip((".ARW", ".JPG"), hashes, strict=True):
            path = root / (name(i) + ext)
            with path.open("rb") as stream:
                assert hashlib.file_digest(stream, "sha256").digest() == digest, path.name
        meta = ET.parse(root / (name(i) + ".xmp")).getroot()[0][0].attrib
        assert meta["{http://ns.adobe.com/xap/1.0/}Rating"] == str(1 + i % 5), name(i)
        assert meta["{http://ns.adobe.com/xmp/1.0/DynamicMedia/}pick"] == ("-1" if i % 2 else "1"), name(i)


def shoot(page, url, host, shots):
    page.goto(url)
    page.click("#source")
    page.fill("#ip", host)
    page.click("#wifi")
    expect(page.locator("#source")).to_contain_text("ZV-E10")
    page.click("#photoMode")
    expect(page.locator("#pTake")).to_be_enabled()
    page.select_option("#pDelay", "-1")
    until(page, "!!document.fullscreenElement")
    page.click("#pFull")
    until(page, "!document.fullscreenElement")
    page.keyboard.press("f")
    until(page, "!!document.fullscreenElement")
    proc = desktop_process()
    times = []
    ready = []
    for i in range(shots):
        # Playwright's expect() backs off between checks. Timestamp the decoded
        # image at replacement in the page, independently of the test runner.
        page.evaluate("""expected => {
            window.lumaReady = null;
            const surface = document.getElementById('pSurface');
            document.getElementById('pTake').addEventListener('click', () => {
                const start = performance.now();
                const observer = new MutationObserver(() => {
                    const image = document.getElementById('pImage');
                    if (!image?.complete || image.naturalWidth !== 6000 || image.naturalHeight !== 4000 ||
                        !document.getElementById('pCaption').textContent.includes(expected)) return;
                    observer.disconnect();
                    window.lumaReady = performance.now() - start;
                });
                observer.observe(surface, {childList:true});
            }, {once:true, capture:true});
        }""", name(i) + ".JPG")
        start = time.monotonic()
        page.click("#pTake")
        expect(page.locator("#pCaption")).to_contain_text(name(i) + ".JPG", timeout=15000)
        shown = time.monotonic() - start
        page.wait_for_function("window.lumaReady !== null", timeout=2500)
        ready.append(page.evaluate("window.lumaReady"))
        expect(page.locator("#pPick")).to_be_enabled(timeout=10000)
        expect(page.locator("#pCaption")).to_contain_text("ARW + JPEG")
        elapsed = time.monotonic() - start
        page.keyboard.press("x" if i % 2 else "p")
        page.keyboard.press(str(1 + i % 5))
        expect(page.locator("#pApply")).to_have_text(f"Записать XMP · {i + 1}")
        usage = ""
        if proc:
            usage = f"rss={proc.memory_info().rss / 1048576:.1f}MiB handles={proc.num_handles()}"
        print(i, "JPEG" if i % 2 else "RAW", f"shown={shown:.3f}s paired={elapsed:.3f}s",
              f"decoded={ready[-1]:.1f}ms", usage, flush=True)
        times.append(shown)
    page.keyboard.press("Control+s")
    expect(page.locator("#pApply")).to_have_text("XMP", timeout=15000)
    expect(page.locator("#pApply")).to_be_disabled()
    assert StudioCamera.shutter_count == shots
    page.click("#pBack")
    expect(page.locator("#studio")).to_be_hidden()
    until(page, "!document.fullscreenElement")
    print(f"PASS {shots} shots, median to review {statistics.median(times):.3f}s, max {max(times):.3f}s")
    print(f"PASS click to decoded 24 MP image in DOM, median {statistics.median(ready):.1f}ms, max {max(ready):.1f}ms")


def reopen(page, url, shots):
    page.goto(url)
    page.click("#photoMode")
    expect(page.locator("#pCaption")).to_contain_text(name(shots - 1) + ".JPG", timeout=15000)
    for i in range(shots - 1, -1, -1):
        if i < shots - 1:
            page.keyboard.press("ArrowLeft")
        expect(page.locator("#pCaption")).to_contain_text(name(i) + ".JPG", timeout=15000)
        expect(page.locator("#pReject" if i % 2 else "#pPick")).to_have_attribute("aria-pressed", "true")
        expect(page.locator("#pStars .on")).to_have_count(1 + i % 5)
    until(page, "[...document.querySelectorAll('.roll img')].every(i=>i.complete&&i.naturalWidth)")
    page.click("#pBack")
    expect(page.locator("#studio")).to_be_hidden()
    print("PASS reopen in a new EXE and browser context, previous frames, flags, stars and thumbnails")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bind", type=mock_sony.local_ipv4, required=True)
    parser.add_argument("--exe", type=Path, default=desktop_smoke.EXE)
    parser.add_argument("--shots", type=int, default=12)
    parser.add_argument("--raw-mib", type=int, default=8)
    args = parser.parse_args()
    if not __debug__ or not 2 <= args.shots <= 50 or not 1 <= args.raw_mib <= 64:
        parser.error("Use assertions, 2–50 shots, 1–64 MiB synthetic RAW")
    desktop_smoke.EXE = args.exe.resolve(strict=True)
    base = (desktop_smoke.ROOT / "web/teton.jpg").read_bytes()
    with Image.open(BytesIO(base)) as image, BytesIO() as data:
        image.resize((6000, 4000)).save(data, "JPEG", quality=94)
        SessionCamera.jpeg_payload = data.getvalue()[2:]
    SessionCamera.raw_payload = bytes(args.raw_mib * 1024 * 1024 - 8)
    mock_sony.Camera = SessionCamera
    errors = []
    with tempfile.TemporaryDirectory(prefix="LUMA-session-") as folder, sync_playwright() as pw:
        os.environ["LUMA_TEST_FOLDER"] = folder
        with pw.chromium.launch(channel="chromium", args=["--enable-gpu", "--use-angle=d3d11"]) as browser:
            for review in (False, True):
                with desktop_smoke.servers(args.bind, base) as url:
                    page = browser.new_page(viewport={"width": 1280, "height": 853}, device_scale_factor=2.25)
                    page.on("pageerror", lambda e: errors.append(e.name))
                    if review:
                        reopen(page, url, args.shots)
                    else:
                        shoot(page, url, args.bind, args.shots)
                    page.close()
                verify_folder(Path(folder), args.shots)
                assert not errors, errors
    print("PASS all original hashes, pair order, duplicate numbers, sidecars and shutter count")


if __name__ == "__main__":
    main()
