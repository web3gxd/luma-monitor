"""Stress keyboard review with genuine full-resolution JPEGs, no camera or actual photo folder."""

import argparse
import os
import statistics
import tempfile
from io import BytesIO
from pathlib import Path
from struct import pack

import desktop_smoke
from PIL import Image
from playwright.sync_api import expect, sync_playwright
from reconnect_smoke import until


def fixtures(path, count):
    with Image.open(desktop_smoke.ROOT / "web/teton.jpg") as picture, BytesIO() as data:
        picture.resize((6000, 4000)).save(data, "JPEG", quality=94)
        jpeg = data.getvalue()
    for i in range(count):
        raw = path / f"S{i:03}.ARW"
        full = raw.with_suffix(".JPG")
        raw.write_bytes(b"II*\x00" + pack("<I", i))
        full.write_bytes(pack(">HHHI", 0xFFD8, 0xFFFE, 6, i) + jpeg[2:])
        os.utime(full, (1700000000 + i, 1700000000 + i))
    return jpeg


OBSERVER = """()=>{
    const s = window.lumaBurst={fails:[],count:0,active:0,peak:0,queries:0,sets:0,ms:[],last:0};
    const decode=Image.prototype.decode,send=window.fetch;
    window.fetch=function(url,...args){
        if(String(url).includes('/photos?image:'))s.queries++;
        return send.call(this,url,...args);
    };
    Image.prototype.decode=async function(){
        const start=performance.now();
        s.peak=Math.max(s.peak,++s.active);
        s.count++;
        try{return await decode.call(this);}
        catch(e){s.fails.push([e.message,this.naturalWidth]);throw e;}
        finally{s.active--;s.ms.push(performance.now()-start);}
    };
    const observer=new MutationObserver(()=>{
        const img=document.getElementById('pImage');
        if(img?.complete&&img.naturalWidth===6000) {
            s.sets++;s.last=performance.now();
            s.name=document.getElementById('pCaption').textContent;
        }
    });
    observer.observe(document.getElementById('pSurface'),{childList:true});
    s.observer=observer;
    s.restore=()=>{Image.prototype.decode=decode;window.fetch=send;};
}"""


def check(page, url, steps, delay, repetitions):
    errors = []
    page.on("pageerror", lambda e: errors.append(e.name))
    page.goto(url)
    page.click("#photoMode")
    caption = page.locator("#pCaption")
    expect(caption).to_contain_text(f"S{steps:03}.JPG", timeout=12000)
    until(
        page,
        "[...document.querySelectorAll('.roll img')].every(i=>i.complete&&i.naturalWidth)",
    )
    for turn in range(repetitions):
        direction = "ArrowLeft" if turn % 2 == 0 else "ArrowRight"
        name = "S000.JPG" if turn % 2 == 0 else f"S{steps:03}.JPG"
        page.evaluate(OBSERVER)
        page.evaluate(
            """async ([direction,n,delay])=>{
            lumaBurst.begin=performance.now();
            for(let i=0;i<n;i++){
                if(i)await new Promise(r=>setTimeout(r,delay));
                lumaBurst.sent=performance.now();
                document.body.dispatchEvent(new KeyboardEvent('keydown',{
                    bubbles:true,cancelable:true,code:direction,repeat:!!i
                }));
            }
        }""",
            [direction, steps, delay],
        )
        try:
            until(page, f"lumaBurst.name?.includes('{name}')&&lumaBurst.active===0")
        except AssertionError:
            print(
                errors,
                page.evaluate(
                    "()=>[lumaBurst.fails,$('pCaption').textContent,$('pIndex').textContent,$('pNotice').textContent]"
                ),
                flush=True,
            )
            raise
        data = page.evaluate("""()=>{
            const s=lumaBurst;s.observer.disconnect();s.restore();
            return [s.queries,s.count,s.peak,s.sets,s.last-s.sent,s.last-s.begin,s.ms,s.fails];
        }""")
        q, d, peak, sets, last, total, ms, fails = data
        assert peak == 1 and not fails, (peak, fails)
        print(
            f"turn={turn} steps={steps} requests={q} decodes={d} peak={peak} visible={sets} final_ms={last:.1f} full_ms={total:.1f} median_decode_ms={statistics.median(ms):.1f}",
            flush=True,
        )
        expect(caption).to_contain_text(name)
        until(
            page,
            "[...document.querySelectorAll('.roll img')].every(i=>i.complete&&i.naturalWidth)",
        )
        assert not errors, errors
        expect(page.locator("#pNotice")).to_be_hidden()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--exe", type=Path, default=desktop_smoke.EXE)
    parser.add_argument("--steps", type=int, default=18)
    parser.add_argument("--interval", type=int, default=35)
    parser.add_argument("--repeats", type=int, default=2)
    args = parser.parse_args()
    if (
        not __debug__
        or not 2 <= args.steps <= 100
        or not 5 <= args.interval <= 1000
        or not 1 <= args.repeats <= 8
    ):
        parser.error(
            "Use assertions, 2–100 steps, a 5–1000 ms interval and 1–8 repetitions"
        )
    desktop_smoke.EXE = args.exe.resolve(strict=True)
    with (
        tempfile.TemporaryDirectory(prefix="LUMA-strip-") as directory,
        sync_playwright() as pw,
    ):
        folder = Path(directory)
        os.environ["LUMA_TEST_FOLDER"] = directory
        base = fixtures(folder, args.steps + 1)
        with (
            desktop_smoke.servers("127.0.0.1", base) as url,
            pw.chromium.launch(
                channel="chromium", args=["--enable-gpu", "--use-angle=d3d11"]
            ) as browser,
        ):
            page = browser.new_page(
                viewport={"width": 1280, "height": 853}, device_scale_factor=2.25
            )
            check(page, url, args.steps, args.interval, args.repeats)
        assert not list(folder.glob("*.xmp"))
