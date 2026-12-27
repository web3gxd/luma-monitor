"""Long Windows playback run on a private adapter using the local Sony fixture."""

import argparse
import json
import os
import re
import time
from collections import deque
from io import BytesIO
from pathlib import Path

import desktop_smoke
import mock_sony
from PIL import Image
from playwright.sync_api import sync_playwright
from reconnect_smoke import until


class Camera(mock_sony.Camera):
    sent = sessions = controls = polls = 0
    timings = deque(maxlen=4096)
    sizes = ()
    selected = 0

    def __init__(self):
        super().__init__()
        Camera.sessions += 1

    def call(self, op, key, payload, frame):
        if op == 0x1009 and key == 0xFFFFC002:
            arrived = time.time_ns() / 1e6
            time.sleep(0.032)
            self.timings.append((arrived, time.time_ns() / 1e6))
            Camera.sent += 1
            return 0x2001, self.sizes[self.selected]
        if op in (0x9205, 0x9207):
            Camera.controls += 1
        if op == 0x9209:
            Camera.polls += 1
        return super().call(op, key, payload, frame)


def fixture(size):
    with Image.open(desktop_smoke.ROOT / "web/teton.jpg") as image, BytesIO() as data:
        image.crop((0, 66, 1280, 786)).resize(size).save(data, "JPEG", quality=90)
        jpeg = data.getvalue()
        return mock_sony.pack("<IIII", 16, len(jpeg), 0, 0) + jpeg


def desktop_process():
    try:
        import psutil
    except ImportError:
        return None
    # jpackage on Windows launches a second process carrying the actual JVM.
    processes = [p for p in psutil.Process().children(recursive=True) if p.name() == desktop_smoke.EXE.name]
    return max(processes, key=lambda p: p.memory_info().rss, default=None)


def run(page, url, args):
    errors = []
    page.on("pageerror", lambda e: errors.append(str(e)))
    page.on("crash", lambda _: errors.append("Chromium crashed"))
    page.goto(url)
    until(page, "original.width>1")
    page.click("#source")
    page.fill("#ip", args.bind)
    page.click("#wifi")
    page.locator("#local").wait_for(state="visible")
    until(page, "online && original.width===1024 && $('warning').hidden")
    page.evaluate("""() => {
        window.soak={frames:0,graphs:0,prev:0,maxGap:0,gaps:[]};
        let start=0,received=0;
        const push=feed, show=displayMeters, get=readLiveFrame;
        readLiveFrame=async codec=>{
            start=performance.now();
            const data=await get(codec);
            received=performance.now();
            return data;
        };
        feed=(image,w,h)=>{
            const decoded=performance.now();
            push(image,w,h);
            const end=performance.now();
            soak.frames++;
            if(soak.prev)soak.gaps.push(end-soak.prev);
            if(soak.prev&&start>=soak.prev&&end-soak.prev>soak.maxGap){
                soak.maxGap=end-soak.prev;
                soak.slowest={at:performance.timeOrigin+start,waiting:start-soak.prev,
                    request:received-start,decode:decoded-received,draw:end-decoded};
            }
            soak.prev=end;
        };
        displayMeters=data=>{soak.graphs++;show(data);};
        $('performance').value='medium';
        $('plot').value='wave';
        $('usePeak').checked=$('useLog').checked=true;
        refreshOptions();
    }""")
    session = page.context.new_cdp_session(page)
    started = time.monotonic()
    desktop = desktop_process()
    total = 0
    count = 0
    while True:
        left = args.seconds - (time.monotonic() - started)
        if left <= 0.5:
            break
        Camera.selected = (count // 3) % 2
        mode = ["wave", "hidden", "clean", "wave", "hidden", "wave"][count % 6]
        page.evaluate(
            """mode=>{
            setLock(mode==='clean');
            toggleSide(mode==='hidden');
            soak={frames:0,graphs:0,prev:0,maxGap:0,gaps:[]};
        }""",
            mode,
        )
        if desktop is not None:
            cpu = desktop.cpu_times()
        start = time.monotonic()
        page.wait_for_timeout(min(args.interval, left) * 1000)
        runtime = time.monotonic() - start
        sample = page.evaluate("""() => ({
            ...soak, width:original.width,online,live:$('warning').hidden,
            lastFrameAgeMs:Math.round(performance.now()-frameTime),
            warning:$('warning').hidden?'':$('warning').textContent.slice(0,120),
            gpu:!!gpu,glError:gpu?.gl.getError(),curve:opt.curve,
            assists:opt.peak&&opt.log,profile:opt.performance
        })""")
        counters = session.send("Memory.getDOMCounters")
        heap = session.send("Runtime.getHeapUsage")
        sample.pop("prev")
        gaps = sorted(sample.pop("gaps"))
        for percentile in (50, 95, 99):
            if gaps:
                sample[f"p{percentile}Gap"] = round(gaps[(len(gaps) * percentile - 1) // 100], 2)
        sample["over100ms"] = sum(gap > 100 for gap in gaps)
        if "slowest" in sample:
            stages = sample["slowest"]
            start_ms = stages.pop("at")
            received_ms = start_ms + stages["request"]
            # Subdivide only if a single camera call matches the browser request.
            matches = [(a, b) for a, b in list(Camera.timings) if a >= start_ms - 4 and b <= received_ms + 4]
            if len(matches) == 1:
                a, b = matches[0]
                stages["toCamera"] = max(0, a - start_ms)
                stages["camera"] = b - a
                stages["toBrowser"] = max(0, received_ms - b)
            sample["slowest"] = {key: round(value, 2) for key, value in stages.items()}
        sample.update(
            seconds=round(time.monotonic() - started, 2),
            mode=mode,
            fps=round(sample["frames"] / runtime, 2),
            maxGap=round(sample["maxGap"], 2),
            sent=Camera.sent,
            status=Camera.polls,
            heapMiB=round(heap["usedSize"] / 1048576, 2),
            nodes=counters["nodes"],
        )
        if desktop is not None:
            end_cpu = desktop.cpu_times()
            memory = desktop.memory_info()
            if hasattr(memory, "private"):
                sample["privateMiB"] = round(memory.private / 1048576, 2)
            elapsed_cpu = end_cpu.user + end_cpu.system - cpu.user - cpu.system
            sample.update(
                exeCpuMsPerFrame=round(elapsed_cpu * 1000 / max(1, sample["frames"]), 3),
                exeMiB=round(memory.rss / 1048576, 2),
                handles=desktop.num_handles(),
                threads=desktop.num_threads(),
            )
        print(json.dumps(sample), flush=True)
        assert not errors, errors
        assert sample["live"] and sample["online"] and sample["gpu"] and not sample["glError"], (
            sample["warning"], sample["lastFrameAgeMs"], sample["online"], sample["glError"])
        assert sample["curve"] == "resolve" and sample["assists"] and sample["profile"] == "medium"
        assert sample["frames"] > 0 and Camera.sessions == 1 and Camera.controls == 0
        if runtime > 2:
            assert sample["width"] == [1024, 1280][Camera.selected]
            assert (sample["graphs"] > 0) == (mode == "wave")
        total += sample["frames"]
        count += 1
    page.evaluate("demo().then(()=>true)")
    print(
        f"PASS {count} intervals, {total} frames submitted, {Camera.sent} sent, "
        f"{Camera.sessions} session, {Camera.controls} camera controls",
        flush=True,
    )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bind", type=mock_sony.local_ipv4, required=True)
    parser.add_argument("--seconds", type=int, default=900)
    parser.add_argument("--interval", type=int, default=60)
    parser.add_argument("--exe", type=Path, default=desktop_smoke.EXE)
    args = parser.parse_args()
    if not __debug__ or args.bind == "127.0.0.1" or args.interval < 3 or args.seconds < 10:
        parser.error("Use a private adapter IPv4, at least 10 seconds, and leave assertions enabled")
    desktop_smoke.EXE = args.exe.resolve(strict=True)
    os.environ.pop("DEBUG", None)
    os.environ.pop("PWDEBUG", None)
    Camera.sizes = tuple(fixture(size) for size in [(1024, 576), (1280, 720)])
    mock_sony.Camera = Camera
    try:
        with desktop_smoke.servers(args.bind, b"") as url, sync_playwright() as pw:
            with pw.chromium.launch(
                channel="chromium", args=["--enable-gpu", "--use-angle=d3d11"]
            ) as browser:
                run(browser.new_page(viewport={"width": 1280, "height": 853}), url, args)
    except Exception as error:
        detail = re.sub(r"[a-fA-F0-9-]{36}", "<redacted>", str(error))
        raise SystemExit(f"FAIL {type(error).__name__} {detail[:600]}") from None
