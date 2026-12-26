"""Playwright + Pillow. Check real monitor pixels and scopes in WebGL2 and Canvas 2D."""
from base64 import b64decode
from functools import partial
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from io import BytesIO
from pathlib import Path
import re
import threading

from PIL import Image
from playwright.sync_api import expect, sync_playwright


WEB = Path(__file__).resolve().parents[1] / "web"
STEPS = [0, 8, 35, 72, 132, 180, 245, 255]


class StaticWeb(SimpleHTTPRequestHandler):
    def log_message(self, *args):
        pass


def displayed_image(page):
    # WebGL uses preserveDrawingBuffer=false. Read the compositor after the page presents the frame.
    return Image.open(BytesIO(page.locator("#screen").screenshot()))


def open_ramp(page):
    encoded = page.evaluate("""values => {
        const c = document.createElement('canvas'), ctx = c.getContext('2d');
        c.width = 256; c.height = 144;
        values.forEach((v, i) => {
            ctx.fillStyle = 'rgb(' + [v, v, v] + ')';
            ctx.fillRect(i * 32, 0, 32, 144);
        });
        return c.toDataURL().split(',')[1];
    }""", STEPS)
    page.click("#media")
    with page.expect_file_chooser() as picker:
        page.click("#browse")
    picker.value.set_files({"name": "steps.png", "mimeType": "image/png", "buffer": b64decode(encoded)})
    expect(page.locator("#pixels")).to_have_text("256×144")
    page.click("#inspect")
    view = page.locator("#view")
    box = view.bounding_box()
    view.click(position={"x": box["width"] * 6.5 / 8, "y": box["height"] * 0.6})


def check_patch(image, column, expected):
    pixel = image.getpixel((int((column + 0.5) * image.width / 8), image.height // 3))[:3]
    assert all(abs(x - y) <= 2 for x, y in zip(pixel, expected)), (column, pixel, expected)


def meters(page):
    return page.evaluate("""() => {
        const get = id => document.getElementById(id);
        return [get('lowPct').textContent, get('highPct').textContent, get('reading').textContent,
                get('chart1').toDataURL(), get('chart2').toDataURL()];
    }""")


def check_meters(state, pct, value):
    low, high, inspector, rgb, _ = state
    assert all(s.endswith(pct) for s in (low, high)), (low, high, pct)
    assert f"RGB {value} {value} {value}" in inspector, inspector
    # The upper chart is a 2D RGB histogram, so we can sample the chart's exact column.
    hist = Image.open(BytesIO(b64decode(rgb.partition(",")[2])))
    x = round(value * hist.width / 255)
    assert max(max(hist.getpixel((i, hist.height // 3))[:3]) for i in range(x-1, x+2)) > 120, value


def check(page, base, mode):
    errors = []
    page.on("pageerror", lambda e: errors.append(str(e)))
    page.goto(base)
    expect(page.locator("#pixels")).to_have_text(re.compile(r"\d{3,}×\d{3,}"))
    expect(page.locator("#processing")).to_contain_text(mode)
    open_ramp(page)
    before = meters(page)
    check_meters(before, "12.5%", 245)
    source = displayed_image(page)
    for i, v in enumerate(STEPS):
        check_patch(source, i, (v, v, v))

    page.click("#log")
    expect(page.locator("#processing")).to_contain_text("S-LOG2")
    graded = meters(page)
    check_meters(graded, "25.0%", 251)
    assert all(a != b for a, b in zip(before[3:], graded[3:])), "Scope did not follow S-Log2"
    look = displayed_image(page)
    check_patch(look, 1, (4, 4, 4))
    check_patch(look, 4, (148, 148, 148))
    check_patch(look, 6, (251, 251, 251))

    page.click("#peak")
    focused = displayed_image(page)
    edge = focused.width // 2
    band = [focused.getpixel((x, focused.height // 3))[:3] for x in range(edge-8, edge+2)]
    assert any(g > 220 and r < 130 and b < 130 for r, g, b in band), f"Missing green peaking: {band}"
    assert meters(page) == graded, "Peaking changed scopes or inspector"
    page.click("#limits")
    limits = displayed_image(page)
    check_patch(limits, 1, (20, 79, 255))
    check_patch(limits, 6, (255, 18, 26))
    assert meters(page) == graded, "Highlight/shadow marks changed scopes or inspector"
    page.click("#limits")
    page.click("#peak")
    page.click("#false")
    false = displayed_image(page)
    check_patch(false, 1, (124, 40, 175))
    check_patch(false, 6, (220, 37, 52))
    assert meters(page) == graded, "False color changed scopes or inspector"
    assert not errors, errors
    print(f"PASS {mode}: S-Log2, RGB histogram, waveform, inspector 245 -> 251, clipping 12.5% -> 25%, "
          "green peaking, red/blue limits, false color, overlay isolation", flush=True)


if __name__ == "__main__":
    if not __debug__:
        raise SystemExit("Enable Python assertions")
    with ThreadingHTTPServer(("127.0.0.1", 0), partial(StaticWeb, directory=str(WEB))) as http:
        thread = threading.Thread(target=http.serve_forever, daemon=True)
        thread.start()
        try:
            with sync_playwright() as pw:
                for mode, flag in (("GPU", "--use-angle=swiftshader"), ("CPU", "--disable-webgl")):
                    browser = pw.chromium.launch(headless=True, args=[flag, "--use-fake-device-for-media-stream"])
                    try:
                        page = browser.new_page(viewport={"width": 1360, "height": 840})
                        check(page, f"http://127.0.0.1:{http.server_port}/", mode)
                    finally:
                        browser.close()
        finally:
            http.shutdown()
            thread.join()
