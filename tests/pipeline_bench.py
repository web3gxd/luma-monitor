"""Browser-side replay on a mobile viewport. Decodes one local JPEG anew for each input frame."""
import argparse
from functools import partial
from http.server import ThreadingHTTPServer
import json
from pathlib import Path
import threading
from playwright.sync_api import sync_playwright
from web_smoke import StaticWeb, WEB

PREPARE = """
async () => {
    const screen=makeCanvas(1024,576);
    screen.getContext('2d').drawImage(original,0,0,1024,576);
    window.jpeg=await new Promise(r=>screen.toBlob(r,'image/jpeg',.92));
    window.measurements={};
    const draw=feed,graph=displayMeters;
    feed=(img,w,h)=>{
        const start=performance.now();
        draw(img,w,h);
        measurements.frames.push(start);
        measurements.draw+=performance.now()-start;
    };
    displayMeters=data=>{
        const start=performance.now();
        graph(data);
        measurements.graph+=performance.now()-start;
        measurements.count++;
    };
    const normal=window.fetch;
    window.fetch=(url,options)=>{
        if(url==='/frame')return Promise.resolve(new Response(window.jpeg));
        return normal(url,options);
    };
}
"""
RUN = """
async ({name,ms}) => {
    const sleep = n=>new Promise(r=>setTimeout(r,n));
    window.measurements={frames:[],draw:0,graph:0,count:0};
    if($('performance'))$('performance').value=name;
    $('usePeak').checked=$('useLimits').checked=$('useLog').checked=true;
    $('plot').value='wave';
    refreshOptions();
    online=true;source='usb';version++;
    stream(version);
    await sleep(900);
    window.measurements={frames:[],draw:0,graph:0,count:0};
    const start=performance.now();
    await sleep(ms);
    const duration=performance.now()-start;
    online=false;
    version++;
    const {frames,draw,graph,count}=measurements;
    const gaps=frames.slice(1).map((t,i)=>t-frames[i]).sort((a,b)=>a-b);
    const result={name,seconds:duration/1000,frames:frames.length,fps:frames.length*1000/duration,
        gap95:gaps[Math.floor(.95*gaps.length)],submitMs:draw/frames.length,
        graphs:count,graphMsPerSecond:graph*1000/duration};
    if(gpu && gpu.gl.getError())throw Error('GL error');
    return result;
}
"""

def bench(pw,origin,profiles,duration):
    with pw.chromium.launch(channel="chromium",args=["--enable-gpu","--use-angle=d3d11"]) as browser:
        page=browser.new_page(viewport={"width":914,"height":412},is_mobile=True,has_touch=True)
        page.add_init_script("window.Android={awake(){},bright(){},cutouts(){return '[]'}}")
        page.goto(origin)
        page.wait_for_function("original.width>1")
        print(page.evaluate("()=>gpu?gpu.gl.getParameter(gpu.gl.getExtension('WEBGL_debug_renderer_info').UNMASKED_RENDERER_WEBGL):'CPU'"))
        page.evaluate(PREPARE)
        session=page.context.new_cdp_session(page)
        session.send("Performance.enable")
        def tasks():
            return next(m['value'] for m in session.send('Performance.getMetrics')['metrics'] if m['name']=='TaskDuration')
        for name in profiles:
            start=tasks()
            sample=page.evaluate(RUN,dict(name=name,ms=duration))
            sample['mainThreadPercentInclWarmup']=(tasks()-start)*100/(sample['seconds']+.9)
            assert sample['frames'] and sample['graphs'],sample
            print(json.dumps(sample),flush=True)


if __name__=="__main__":
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--web",type=Path,default=WEB)
    parser.add_argument("--profiles",nargs="+",default=["light","medium","high"])
    parser.add_argument("--ms",type=int,default=5500)
    args=parser.parse_args()
    with ThreadingHTTPServer(("127.0.0.1",0),partial(StaticWeb,directory=str(args.web))) as http:
        t=threading.Thread(target=http.serve_forever,daemon=True)
        t.start()
        try:
            with sync_playwright() as pw:
                bench(pw,"http://127.0.0.1:"+str(http.server_port),args.profiles,args.ms)
        finally:
            http.shutdown()
            t.join()
