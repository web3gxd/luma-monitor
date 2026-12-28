"""Exercise the actual Preview 7 handler in an isolated offline Chromium page."""
import io
from pathlib import Path
import subprocess
import sys

from PIL import Image
from playwright.sync_api import sync_playwright

ROOT = Path(__file__).resolve().parents[3]
ORIGIN = "http://127.0.0.1:19876/"
FILES = {
    "index.html": "text/html",
    "app.js": "text/javascript",
    "image.js": "text/javascript",
    "resolve.js": "text/javascript",
    "gpu.js": "text/javascript",
    "app.css": "text/css",
    "mark.svg": "image/svg+xml",
}


def fixture(route):
    name = route.request.url.removeprefix(ORIGIN).split("?")[0] or "index.html"
    if name == "teton.jpg":
        image = io.BytesIO()
        Image.new("RGB", (1280, 852), (205, 40, 10)).save(image, "JPEG")
        route.fulfill(body=image.getvalue(), content_type="image/jpeg")
    elif name in FILES:
        content = subprocess.check_output(["git", "show", f"6676e74:web/{name}"], cwd=ROOT)
        route.fulfill(body=content, content_type=FILES[name])
    else:
        route.fulfill(status=404, body="")


CAPTURE = """async opus => {
    let ctx;
    if (opus) {
        ctx = new AudioContext({sampleRate: 48000});
        const zero = new ConstantSourceNode(ctx, {offset: 0});
        const sink = ctx.createMediaStreamDestination();
        zero.connect(sink);
        zero.start();
        await ctx.resume();
        // Never call a physical media device or connect to a speaker.
        Object.defineProperty(navigator, 'mediaDevices', {
            value: {getUserMedia: async () => sink.stream}, configurable:true
        });
        wantMic = true;
    }
    original.width = 1280;
    original.height = 720;
    budget = {...budget, fps: 30};
    function draw(i) {
        const red = "rgb(205,40,10)", blue = "rgb(15,50,222)";
        raw.fillStyle = i < 45 ? red : blue;
        raw.fillRect(0,0,1280,360);
        raw.fillStyle = i < 45 ? blue : red;
        raw.fillRect(0,360,1280,360);
        raw.fillStyle = "white";
        raw.fillRect(i*4,0,8,720);
    }
    draw(0);
    const init = performance.now();
    await $('local').onclick();
    if (!recorder || recorder.stream.getAudioTracks().length !== Number(opus)) throw Error("Invalid tracks");
    const start = performance.now();
    const done = new Promise(ok => recorder.addEventListener("stop", () => ok(performance.now()), {once:true}));
    for (let i=0; i<90; i++) {
        await new Promise(ok => setTimeout(ok, Math.max(0, start+i*1000/30-performance.now())));
        draw(i);
    }
    await new Promise(ok => setTimeout(ok, Math.max(0,start+3000-performance.now())));
    const stop = performance.now();
    await $('local').onclick();
    const result = {start_ms:start-init, stop_ms:(await done)-stop};
    if (ctx) await ctx.close();
    return result;
}"""


def capture(page, path, opus=False):
    if path.exists():
        raise FileExistsError(path)
    with page.expect_download(timeout=12000) as clip:
        result = page.evaluate(CAPTURE, opus)
    clip.value.save_as(path)
    with path.open("rb") as data:
        if data.read(4) != bytes.fromhex("1a45dfa3"):
            raise RuntimeError("Browser did not choose WebM")
    return {**result, "bytes": path.stat().st_size}


def prepare(browser):
    page = browser.new_page(accept_downloads=True)
    page.route("**/*", fixture)
    page.goto(ORIGIN)
    page.wait_for_function("original.width > 1", timeout=10000)
    return page


if __name__ == "__main__":
    with sync_playwright() as pw:
        with pw.chromium.launch(headless=True, args=["--disable-webgl", "--autoplay-policy=no-user-gesture-required"]) as chrome:
            print("Preview 7", capture(prepare(chrome), Path(sys.argv[1])))
            if len(sys.argv) > 2:
                print("Preview 7 + synthetic Opus", capture(prepare(chrome), Path(sys.argv[2]), opus=True))
