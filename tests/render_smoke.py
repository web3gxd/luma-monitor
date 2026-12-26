"""Reproduce renderer races with a controlled signal and real WebGL fences."""
from playwright.sync_api import sync_playwright

from web_smoke import static_site


PROBE = r"""async () => {
    const report={};
    const frame=makeCanvas(256,144), ctx=frame.getContext('2d');
    const fill=(r,g=r,b=r)=>{
        ctx.fillStyle='rgb('+[r,g,b]+')';
        ctx.fillRect(0,0,256,144);
        feed(frame,256,144);
    };
    const pixel=()=>{
        if(!gpu)return [...screenCtx.getImageData(80,80,1,1).data].slice(0,3);
        const gl=gpu.gl, p=new Uint8Array(4);
        gl.readPixels(80,80,1,1,gl.RGBA,gl.UNSIGNED_BYTE,p);
        if(gl.getError())throw Error('OpenGL read failed');
        return [...p].slice(0,3);
    };
    const sleep=ms=>new Promise(r=>setTimeout(r,ms));
    const next=()=>new Promise(requestAnimationFrame);
    const pct=id=>$(id).textContent.endsWith('100.0%');
    const badge=()=>[$('lowPct').textContent,$('highPct').textContent];
    opt.log=opt.limits=opt.peak=opt.zebra=opt.false=opt.lut=false;
    opt.white=98;opt.black=2;opt.showWhite=opt.showBlack=true;
    source='usb';resetView();
    fill(0);
    lastMeter=performance.now();
    fill(255);
    $('freeze').click();
    report.freeze=pct('highPct')||badge();
    $('freeze').click();
    source='image';resetView();
    fill(255);repaint(true);
    lastMeter=performance.now();
    fill(0);
    report.still=pct('lowPct')||badge();
    opt.limits=true;
    fill(249,250,250);repaint(true);
    const white=pixel();
    report.clip=(pct('highPct')&&white[0]===255&&white[1]<=19)||[white,badge()];
    opt.limits=false;
    lut=parseCube('LUT_3D_SIZE 2\n'+'2 -1 0.5\n'.repeat(8));
    opt.lut=true;opt.amount=50;
    fill(0);repaint(true);
    const mapped=pixel();
    report.extendedLut=(mapped[0]>=254&&mapped[1]===0&&Math.abs(mapped[2]-64)<=1)||mapped;
    opt.lut=false;lut=null;
    opt.false=true;
    for(let i=0;i<256;i++){
        ctx.fillStyle='rgb('+[i,i,i]+')';
        ctx.fillRect(i,0,1,144);
    }
    feed(frame,256,144);
    const line=new Uint8Array(256*4);
    if(gpu)gpu.gl.readPixels(0,1,256,1,gpu.gl.RGBA,gpu.gl.UNSIGNED_BYTE,line);
    else line.set(screenCtx.getImageData(0,1,256,1).data);
    const wrong=[];
    for(let i=0;i<256;i++){
        if(falsePalette[i].some((v,k)=>Math.abs(line[4*i+k]-v)>1))wrong.push(i);
    }
    report.falseColor=wrong.length===0||wrong.slice(0,12);
    opt.false=false;
    const codes=resolveBytes(), table=resolveTable();
    const wrongNode=table.findIndex((v,i)=>!Number.isFinite(v)||
        Math.round(255*Math.max(0,Math.min(1,v)))!==codes[i]);
    report.resolveNodes=table.length===35937*3 && (wrongNode<0 || ['mismatch',wrongNode]);
    opt.log=true;opt.curve='resolve';
    // Independent green patch in the numeric Resolve export maps to [0,244.58,154.05].
    fill(83,205,143);
    const green=pixel();
    report.resolveEdge=(green[0]<=2&&Math.abs(green[1]-245)<=2&&Math.abs(green[2]-154)<=2)||green;
    // A user LUT with negative domain must see clipped RGB, including on the GPU.
    lut=parseCube('LUT_3D_SIZE 2\nDOMAIN_MIN -0.5 0 0\nDOMAIN_MAX 0.5 1 1\n'+'0 0 0\n1 0 0\n'.repeat(4));
    opt.lut=true;opt.amount=100;
    fill(80,175,183);
    const combined=pixel();
    report.resolveClip=Math.abs(combined[0]-128)<=1||combined;
    opt.log=opt.lut=false;lut=null;
    if(!gpu)return report;
    await next();
    source='usb';resetView();
    fill(0);repaint(true);
    const gl=gpu.gl, wait=gl.clientWaitSync.bind(gl);
    gl.clientWaitSync=()=>gl.TIMEOUT_EXPIRED;
    lastMeter=-1e6;fill(255);
    await next();
    lastMeter=-1e6;fill(255);
    gl.clientWaitSync=wait;
    for(let i=0;i<30&&!pct('highPct');i++)await next();
    report.slowScope=pct('highPct')||badge();
    const ext=gl.getExtension('WEBGL_lose_context');
    if(!ext)throw Error('Cannot simulate context loss');
    source='image';
    ext.loseContext();
    for(let i=0;i<50&&gpu;i++)await sleep(20);
    report.fallback=!gpu&&pixel()[0]===255;
    ext.restoreContext();
    for(let i=0;i<100&&!gpu;i++)await sleep(20);
    if(gpu){fill(90);report.restore=Math.abs(pixel()[0]-90)<=1;}
    else report.restore=false;
    return report;
}"""


def verify(pw, origin):
    failed = []
    for mode, flag in (("CPU", "--disable-webgl"), ("GPU", "--use-angle=swiftshader")):
        with pw.chromium.launch(args=[flag]) as browser:
            page = browser.new_page(viewport={"width": 1360, "height": 840})
            page.on("pageerror", lambda e: failed.append(str(e)))
            page.goto(origin)
            page.wait_for_function("original.width>1")
            assert page.evaluate("!!gpu") == (mode == "GPU")
            results = page.evaluate(PROBE)
            for name, result in results.items():
                print("PASS" if result is True else "FAIL", mode, name, result, flush=True)
                if result is not True:
                    failed.append((mode, name, result))
    assert not failed, failed


if __name__ == "__main__":
    with static_site() as origin, sync_playwright() as pw:
        verify(pw, origin)
