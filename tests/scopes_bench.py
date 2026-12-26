"""CPU-only Chromium scope benchmark. --before accepts an optional baseline image.js."""
import argparse
from base64 import b64decode, b64encode
from pathlib import Path
import statistics

from playwright.sync_api import sync_playwright


ROOT = Path(__file__).resolve().parents[1]
WEB = ROOT / "web"
BENCH = ROOT / ".lab/bench"

# Include a one-pixel read after each chart to flush software rasterization.
# The input is sampled once, so JPEG decode, camera I/O and UI rendering are excluded.
BENCHMARK = """async jpeg => {
    const photo = await createImageBitmap(new Blob([Uint8Array.from(atob(jpeg), c => c.charCodeAt(0))]));
    const image = makeCanvas(256,144).getContext('2d',{willReadFrequently:true});
    image.imageSmoothingEnabled = false;
    image.drawImage(photo,0,0,256,144);
    photo.close();
    const pixels = image.getImageData(0,0,256,144).data;
    const data = histogram(pixels);
    const ref = Array.from({length:4},()=>new Uint32Array(256));
    for (let i=0;i<pixels.length;i+=4) {
        for(let c=0;c<3;c++) ref[c][pixels[i+c]]++;
        ref[3][y8(pixels[i],pixels[i+1],pixels[i+2])]++;
    }
    if(ref.some((h,c)=>h.some((n,i)=>data.hist[c][i]!==n))) throw Error('Wrong histogram bins');
    function times(fn) {
        function run(n) {
            const start = performance.now();
            for(let i=0;i<n;i++) fn();
            return (performance.now()-start)/n;
        }
        run(3);
        const n = Math.min(256, Math.max(1, Math.round(12 / run(3))));
        return Array.from({length:11},()=>run(n));
    }
    const result = {bins:{times:times(()=>histogram(pixels))}};
    const blank = new Uint8Array(256*144*4);
    const red = new Uint8Array(blank.length);
    for(let i=0;i<red.length;i+=4)red[i]=255;
    for(const mode of ['rgb','hist','wave','parade','vector']) {
        const canvas = makeCanvas(520,mode==='rgb'||mode==='hist'?210:222);
        const ctx = canvas.getContext('2d',{willReadFrequently:true});
        function draw() {
            scope(canvas,mode,data);
            ctx.getImageData(0,0,1,1);
        }
        result[mode] = {times:times(draw),png:canvas.toDataURL().split(',')[1]};
        scope(canvas,mode,histogram(blank));
        if(canvas.toDataURL().endsWith(result[mode].png)) throw Error('Static chart: '+mode);
        // Check the coordinates independently of the scene and exercise cached grids across mode changes.
        const bright = (x,y,c) => {
            if(ctx.getImageData(x,y,1,1).data[c] < 160) throw Error('Missing '+mode+' trace at '+[x,y]);
        };
        if(mode==='vector') bright(260,111,1);
        scope(canvas,mode,histogram(red));
        if(mode==='parade') {
            bright(80,7,0);bright(240,215,1);bright(400,215,2);
        }
        if(mode==='wave') bright(120,171,1);  // Rec.709 red has Y=54/255.
        scope(canvas,mode==='wave'?'rgb':'wave',histogram(blank));
        scope(canvas,mode,histogram(pixels));
        if(!canvas.toDataURL().endsWith(result[mode].png)) throw Error('Trace did not reset: '+mode);
    }
    return result;
}"""


def measure(browser, source, tag, save_png):
    page = browser.new_page()
    try:
        page.add_script_tag(content=source.read_text(encoding="utf-8"))
        raw = page.evaluate(BENCHMARK, b64encode((WEB / "teton.jpg").read_bytes()).decode())
        if save_png:
            BENCH.mkdir(exist_ok=True, parents=True)
            for name, result in raw.items():
                if "png" in result:
                    (BENCH / f"{tag}-{name}.png").write_bytes(b64decode(result["png"]))
        return {key: statistics.median(result["times"]) for key, result in raw.items()}
    finally:
        page.close()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--before", type=Path)
    parser.add_argument("--save-png", action="store_true")
    args = parser.parse_args()
    with sync_playwright() as pw:
        browser = pw.chromium.launch(headless=True, args=["--disable-gpu", "--disable-accelerated-2d-canvas"])
        try:
            print(f"Chromium {browser.version} CPU-only Canvas2D, 256x144 sample, median ms/update", flush=True)
            old = measure(browser, args.before, "before", args.save_png) if args.before else {}
            new = measure(browser, WEB / "image.js", "after", args.save_png)
            for key, ms in new.items():
                prefix = f"{old[key]:8.3f} -> " if old else ""
                gain = f" ({old[key] / ms:5.1f}x)" if old else ""
                print(f"{key:7} {prefix}{ms:8.3f}{gain}")
        finally:
            browser.close()
