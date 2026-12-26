"""Time the monitor's CPU and WebGL effects on the same decoded 1024x576 frame.

Run with Python, Playwright and its full Chromium installation. The page has no
application logic, media permissions, camera transport or animation loop.
Times are mean wall ms/frame in a batch, not single-frame latency or camera FPS.
With --before, report the median of six batches in [before, current] order.
The WebGL timer measures GPU timeline duration, not power or utilisation.
"""
import argparse
import json
import os
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
import re
import sys
import threading

from playwright.sync_api import sync_playwright


ROOT = Path(__file__).resolve().parents[1]
WEB = ROOT / "web"


def shader_tags(web):
    html = (web / "index.html").read_text(encoding="utf-8")
    shaders = re.findall(r'<script id="(?:gradePass|viewPass)"[^>]*>.*?</script>', html, re.S)
    if len(shaders) != 2:
        raise RuntimeError("Missing monitor fragment shaders")
    return "\n".join(shaders)


def assets(before=None):
    bench = '<!doctype html><meta charset="UTF-8">' + shader_tags(WEB)
    bench += '<script src="/resolve.js"></script><script src="/image.js"></script><script src="/gpu.js"></script>'
    files = {
        "/resolve.js": ("text/javascript", (WEB / "resolve.js").read_bytes()),
        "/image.js": ("text/javascript", (WEB / "image.js").read_bytes()),
        "/gpu.js": ("text/javascript", (WEB / "gpu.js").read_bytes()),
        "/teton.jpg": ("image/jpeg", (WEB / "teton.jpg").read_bytes()),
    }
    if before:
        # Both WebGL implementations run on the same adapter, page and input canvas.
        old = (before / "gpu.js").read_text(encoding="utf-8")
        tags = shader_tags(before)
        for name in ("gradePass", "viewPass"):
            tags = tags.replace(name, "old_" + name)
            old = old.replace(name, "old_" + name)
        bench += tags + '<script src="/before.js"></script>'
        files["/before.js"] = ("text/javascript", old.replace("monitorGpu(", "beforeGpu(").encode())
    files["/"] = ("text/html", bench.encode())
    return files


class Handler(BaseHTTPRequestHandler):
    def do_GET(self):
        resource = self.server.assets.get(self.path)
        if resource is None:
            self.send_error(404)
            return
        mime, data = resource
        self.send_response(200)
        self.send_header("Content-Type", mime)
        self.send_header("Content-Length", str(len(data)))
        self.send_header("Permissions-Policy", "camera=(), microphone=()")
        self.send_header("Content-Security-Policy", "default-src 'self'; connect-src 'none'")
        self.end_headers()
        self.wfile.write(data)

    def log_message(self, *args):
        pass


BENCHMARK = """
async curve => {
    const w=1024, h=576, warmup=16, batch=96;
    const opt={log:true,curve,peak:true,peakColor:1,sensitivity:61,
        limits:true,showWhite:true,white:98,showBlack:true,black:2};
    const img = new Image();
    img.src='/teton.jpg';
    await img.decode();
    const input=makeCanvas(w,h);
    input.getContext('2d',{alpha:false,willReadFrequently:true}).drawImage(img,0,0,w,h);
    const effect=makeCanvas(w,h).getContext('2d',{willReadFrequently:true});
    const gpu=monitorGpu(makeCanvas(w,h));
    if (!gpu) throw Error('WebGL 2 unavailable');
    const gl=gpu.gl;
    const debug=gl.getExtension('WEBGL_debug_renderer_info');
    const renderer=gl.getParameter(debug?debug.UNMASKED_RENDERER_WEBGL:gl.RENDERER);
    const cpuDraw=()=>processImage(effect,input,opt,null,null);
    const gpuDraw=()=>gpu.render(input,opt,null,null,1,.5,.5,true);
    function checkGl() {
        const code=gl.getError();
        if (gl.isContextLost() || code!==gl.NO_ERROR) throw Error('WebGL error '+code);
    }
    // Read the default framebuffer within the same JS task because the app uses
    // preserveDrawingBuffer=false. This full readback is outside timed batches.
    cpuDraw();
    gpuDraw();
    const cpu=effect.getImageData(0,0,w,h).data;
    const pixels=new Uint8Array(cpu.length);
    gl.readPixels(0,0,w,h,gl.RGBA,gl.UNSIGNED_BYTE,pixels);
    checkGl();
    let total=0, mismatch=0, peak=0, black=0, white=0;
    for (let y=0;y<h;y++) for (let x=0;x<w;x++) {
        const i=4*(y*w+x), j=4*((h-1-y)*w+x);
        let maxDiff=0;
        for(let c=0;c<3;c++) {
            const diff=Math.abs(cpu[i+c]-pixels[j+c]);
            total+=diff;
            maxDiff=Math.max(maxDiff,diff);
        }
        if(maxDiff>2)mismatch++;
        if(pixels[j]===86 && pixels[j+1]===255 && pixels[j+2]===86)peak++;
        if(pixels[j]===20 && pixels[j+1]===79 && pixels[j+2]===255)black++;
        if(pixels[j]===255 && pixels[j+1]===18 && Math.abs(pixels[j+2]-26)<=1)white++;
    }
    if (!peak || mismatch>w*h*.05) throw Error('CPU/WebGL mismatch '+mismatch+' px; green='+peak);
    async function gpuDone() {
        const fence=gl.fenceSync(gl.SYNC_GPU_COMMANDS_COMPLETE,0);
        if(!fence)throw Error('GPU fence unavailable');
        gl.flush();
        const limit=performance.now()+15000;
        try {
            while(true) {
                const status=gl.clientWaitSync(fence,0,0);
                if(status===gl.ALREADY_SIGNALED || status===gl.CONDITION_SATISFIED)return;
                if(status!==gl.TIMEOUT_EXPIRED || performance.now()>limit)throw Error('GPU fence timeout/error');
                await new Promise(resolve=>setTimeout(resolve,1));
            }
        } finally {gl.deleteSync(fence);}
    }
    async function run(draw,n) {
        const start=performance.now();
        for(let i=0;i<n;i++)draw();
        if(draw===gpuDraw)await gpuDone();
        const ms=(performance.now()-start)/n;
        checkGl();
        return +ms.toFixed(3);
    }
    await run(cpuDraw,warmup);
    await run(gpuDraw,warmup);
    const runs=[
        {cpu:await run(cpuDraw,batch),webgl:await run(gpuDraw,batch)},
        {webgl:await run(gpuDraw,batch),cpu:await run(cpuDraw,batch)}
    ];
    // The sample image may have no highlights above 98%. Test both warnings
    // independently on a black/white chart after all timing is complete.
    const chart=input.getContext('2d');
    chart.fillStyle='black'; chart.fillRect(0,0,w/2,h);
    chart.fillStyle='white'; chart.fillRect(w/2,0,w/2,h);
    gpuDraw();
    const clipping=new Uint8Array(8);
    gl.readPixels(w/2-1,0,2,1,gl.RGBA,gl.UNSIGNED_BYTE,clipping);
    checkGl();
    const expected=[20,79,255,255,255,18,26,255];
    if(clipping.some((x,i)=>Math.abs(x-expected[i])>1))throw Error('Clipping markers: '+clipping);
    return {renderer,w,h,opt,warmup,batch,ms_per_frame:runs,
        validation:{rgb_mae_8bit:+(total/(w*h*3)).toFixed(4),
            pixels_over_2_codes:mismatch,webgl_markers:{peak,black,white},chart_rgba:[...clipping]}};
}
"""


COMPARE = """
async bitmap => {
    const w=1024,h=576;
    const img=new Image();
    img.src='/teton.jpg';
    await img.decode();
    const input=makeCanvas(w,h);
    const raw=input.getContext('2d',{alpha:false});
    raw.drawImage(img,0,0,w,h);
    const source=bitmap?await createImageBitmap(img,{resizeWidth:w,resizeHeight:h}):input;
    const before=beforeGpu(makeCanvas(w,h)),after=monitorGpu(makeCanvas(w,h));
    const base={curve:'soft',sensitivity:61,peakColor:1,showWhite:true,white:98,showBlack:true,black:2,
        keyLevel:20,opacity:50,amount:75,threshold:95};
    const tests=[
        ['plain',{}],
        ['soft',{log:true}],
        ['soft_limits',{log:true,limits:true}],
        ['peaking',{peak:true,limits:true}],
        ['all',{log:true,peak:true,limits:true}]
    ];
    function render(gpu,opt) {
        gpu.render(source,opt,null,null,1,.5,.5,true);
    }
    async function run(gpu,opt,n) {
        const gl=gpu.gl;
        const timer=gl.getExtension('EXT_disjoint_timer_query_webgl2');
        const query=timer && gl.createQuery();
        if(query)gl.beginQuery(timer.TIME_ELAPSED_EXT,query);
        const start=performance.now();
        for(let i=0;i<n;i++)render(gpu,opt);
        if(query)gl.endQuery(timer.TIME_ELAPSED_EXT);
        const fence=gl.fenceSync(gl.SYNC_GPU_COMMANDS_COMPLETE,0);
        gl.flush();
        while(true) {
            const s=gl.clientWaitSync(fence,0,0);
            if(s===gl.ALREADY_SIGNALED || s===gl.CONDITION_SATISFIED)break;
            if(s!==gl.TIMEOUT_EXPIRED || performance.now()-start>20000)throw Error('GPU timeout');
            await new Promise(resolve=>setTimeout(resolve,1));
        }
        gl.deleteSync(fence);
        const elapsed=performance.now()-start;
        let gpuMs=null;
        if(query) {
            if(gl.getQueryParameter(query,gl.QUERY_RESULT_AVAILABLE) && !gl.getParameter(timer.GPU_DISJOINT_EXT))
                gpuMs=+(gl.getQueryParameter(query,gl.QUERY_RESULT)/n/1e6).toFixed(4);
            gl.deleteQuery(query);
        }
        if(gl.getError()!==gl.NO_ERROR)throw Error('WebGL error');
        return {wall:+(elapsed/n).toFixed(4),gpu:gpuMs};
    }
    const gl=after.gl;
    const info=gl.getExtension('WEBGL_debug_renderer_info');
    const report={renderer:gl.getParameter(info?info.UNMASKED_RENDERER_WEBGL:gl.RENDERER),
        w,h,source:bitmap?'ImageBitmap':'canvas',batch:128,ms_per_frame:{}};
    for (const [name,settings] of tests) {
        const opt={...base,...settings};
        const times={before:[],after:[]};
        await run(before,opt,24);
        await run(after,opt,24);
        for(const first of [true,false,true,false,true,false]) {
            const order=first?['before','after']:['after','before'];
            for(const phase of order)
                times[phase].push(await run(phase==='before'?before:after,opt,report.batch));
        }
        function summarize(key) {
            return [times.before,times.after].map(runs=>{
                const s=runs.map(r=>r[key]).sort((a,b)=>a-b);
                return s.includes(null)?null:+((s[2]+s[3])/2).toFixed(4);
            });
        }
        report.ms_per_frame[name]={wall:summarize('wall'),gpu:summarize('gpu')};
    }
    // Same pixels, including the unzoomed look passed to scopes and inspector.
    const ref=makeCanvas(w,h);
    ref.getContext('2d').fillRect(0,0,w,h);
    const lut=parseCube('LUT_3D_SIZE 2\\n1 1 1\\n0 1 1\\n1 0 1\\n0 0 1\\n1 1 0\\n0 1 0\\n1 0 0\\n0 0 0');
    let draws=0;
    const draw=gl.drawArrays.bind(gl);
    gl.drawArrays=(...args)=>{draws++;draw(...args);};
    report.validation={};
    for (const [name,settings] of [...tests,
        ['flip',{flip:true,log:true,curve:'linear'}],
        ['crop',{flip:true,zoom:2,x:.4,y:.3}],
        ['lut',{lut:true}],
        ['lut_log',{lut:true,log:true}],
        ['overlay',{log:true,lut:true,overlay:true,zoom:3,x:.35,y:.54}],
        ['key',{key:true}],
        ['false_zebra',{false:true,zebra:true,limits:true}],
        ['resize',{log:true,peak:true}]]) {
        const opt={...base,...settings};
        const fresh=name==='resize';
        if(fresh) {
            input.width=640;input.height=360;
            raw.drawImage(img,0,0,640,360);
        }
        async function snapshot(gpu) {
            const gl=gpu.gl;
            if(fresh) {gl.canvas.width=640;gl.canvas.height=360;}
            draws=0;
            gpu.render(fresh?input:source,opt,opt.overlay||opt.key?ref:null,opt.lut?lut:null,
                opt.zoom||1,opt.x||.5,opt.y||.5,name!=='overlay');
            const frameDraws=draws;
            const image=new Uint8Array(input.width*input.height*4);
            gl.readPixels(0,0,input.width,input.height,gl.RGBA,gl.UNSIGNED_BYTE,image);
            const inspect=[...gpu.inspect(.17,.61)];
            const sample=gpu.meter().pixels.slice();
            if(gl.getError()!==gl.NO_ERROR)throw Error('WebGL '+name);
            if(gpu===after) {
                const pending=new Promise(resolve=>gpu.meter(resolve));
                const limit=new Promise((_,fail)=>setTimeout(()=>fail(Error('PBO timeout')),3000));
                const asyncPixels=(await Promise.race([pending,limit])).pixels;
                if(sample.some((x,i)=>x!==asyncPixels[i]))throw Error('PBO mismatch '+name);
            }
            return {image,inspect,sample,frameDraws};
        }
        const old=await snapshot(before),current=await snapshot(after);
        for(const p of ['image','inspect','sample']) {
            let count=0,max=0;
            old[p].forEach((value,i)=>{
                const diff=Math.abs(value-current[p][i]);
                if(diff)count++;
                max=Math.max(max,diff);
            });
            if(max>1)throw Error(name+' '+p+' differs at '+count+' components by up to '+max);
            if(count)report.validation[name+'_'+p+'_one_code']=count;
        }
        report.validation[name]=current.frameDraws;
    }
    if(bitmap)source.close();
    return report;
}
"""


def measure(playwright, origin, args):
    flags = ["--enable-gpu"]
    if sys.platform == "win32":
        flags.append("--use-angle=d3d11")
    with playwright.chromium.launch(channel="chromium", headless=True, args=flags) as browser:
        page = browser.new_page(permissions=[])
        page.goto(origin)
        result = page.evaluate(COMPARE, args.bitmap) if args.before else page.evaluate(BENCHMARK, args.curve)
        gpu = browser.new_browser_cdp_session().send("SystemInfo.getInfo")["gpu"]
        result.update(
            chromium=browser.version,
            webgl2=gpu["featureStatus"].get("webgl2"),
            adapters=[(item.get("deviceString"), item.get("driverVersion")) for item in gpu["devices"]],
        )
        return result


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--before", type=Path, help="Local snapshot containing gpu.js and index.html to compare")
    parser.add_argument("--bitmap", action="store_true", help="Compare direct ImageBitmap uploads instead of canvas")
    parser.add_argument("--curve", choices=("soft","linear","resolve"), default="resolve",
                        help="Profile for the standalone CPU/GPU check (default: resolve)")
    args = parser.parse_args()
    if args.bitmap and not args.before:
        parser.error("--bitmap requires --before")
    temp = ROOT / ".lab/bench"
    temp.mkdir(parents=True, exist_ok=True)
    os.environ.update(TEMP=str(temp), TMP=str(temp), TMPDIR=str(temp))
    with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
        server.assets = assets(args.before)
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            with sync_playwright() as pw:
                report = measure(pw, f"http://127.0.0.1:{server.server_port}/", args)
                print(json.dumps(report, indent=2))
        finally:
            server.shutdown()
            thread.join()
