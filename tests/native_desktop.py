"""Compare the packaged clean feed against the same app's WebGL fallback.
All children belong to this isolated benchmark. Never contacts a physical camera.
"""
import argparse
from io import BytesIO
import os
import time
import statistics
import psutil
from PIL import Image
from playwright.sync_api import sync_playwright
import desktop_smoke as host
import mock_sony


def cpu():
    total = 0
    for p in psutil.Process().children(recursive=True):
        try:
            t = p.cpu_times()
            total += t.user + t.system
        except psutil.NoSuchProcess:
            pass
    return total


def run(address, release):
    host.EXE = release / "LUMA Monitor/LUMA Monitor.exe"
    os.environ.pop("DEBUG", None)
    os.environ.pop("PWDEBUG", None)
    with Image.open(host.ROOT / "web/teton.jpg") as photo, BytesIO() as data:
        photo.crop((0, 66, 1280, 786)).resize((1024, 576)).save(data, "JPEG", quality=92)
        jpeg = data.getvalue()
    class Counted(mock_sony.Camera):
        sent = 0

        def call(self, op, key, payload, frame):
            if op == 0x1009 and key == 0xffffc002:
                Counted.sent += 1
                time.sleep(.008)
                return 0x2001, frame
            return super().call(op,key,payload,frame)

    mock_sony.Camera = Counted
    results = {"web": [], "rust": []}
    with host.servers(address, jpeg) as url, sync_playwright() as pw:
        browser = pw.chromium.launch(channel="chrome",headless=True,args=["--enable-gpu","--use-angle=d3d11"])
        page = browser.new_page(viewport={"width":1024,"height":576})
        def wait(expr,timeout=12000):
            deadline=time.monotonic()+timeout/1000
            while not page.evaluate(expr):
                if time.monotonic()>deadline:
                    raise AssertionError(expr)
                page.wait_for_timeout(50)
        page.goto(url)
        page.click("#source")
        page.fill("#ip", address)
        page.click("#wifi")
        wait("online && original.width===1024 && !!gpu")
        page.evaluate("""()=>{
            $('performance').value='high'; $('useLog').checked=true; refreshOptions();
            window.nativeStart=cleanWindow; window.webFrames=0;
            const display=feed;feed=(...args)=>{display(...args);webFrames++};
            const send=request;request=async cmd=>{
                const result=await send(cmd);
                if(cmd.startsWith('view:'))window.nativeResult=result;
                return result;
            };
        }""")
        print(page.evaluate("""()=>{const gl=gpu.gl,ext=gl.getExtension('WEBGL_debug_renderer_info');
            return ext?gl.getParameter(ext.UNMASKED_RENDERER_WEBGL):"unknown GPU";}"""),flush=True)
        for path in ("web","rust","rust","web","rust","web","web","rust"):
            page.evaluate("""native=>{
                window.nativeResult=null;
                cleanWindow=native?nativeStart:()=>{};
                setLock(true);
            }""", path == "rust")
            if path=="rust":
                wait("desktopView||nativeResult",timeout=5000)
                initial=Counted.sent
                until=time.monotonic()+8
                while Counted.sent-initial<8:
                    assert time.monotonic()<until,page.evaluate("nativeResult")
                    page.wait_for_timeout(25)
            page.wait_for_timeout(450)
            sent=Counted.sent
            frames=page.evaluate("webFrames")
            start=cpu()
            at=time.monotonic()
            page.wait_for_timeout(2200)
            elapsed=time.monotonic()-at
            cost=(cpu()-start)/elapsed
            throughput=(Counted.sent-sent)/elapsed
            count=page.evaluate("webFrames")-frames
            if path=="rust":
                wait("!!nativeResult", timeout=12000)
                result=page.evaluate("nativeResult")
                assert result.get("frames")==120 and not count, (result,count)
                wait("!desktopView && !locked")
            else:
                assert count>20, count
                page.evaluate("setLock(false)")
            wait("$('warning').hidden && online")
            print(path,round(cost,3),"cores, JPEG/s",round(throughput,2),"WebGL frames",count,flush=True)
            results[path].append(cost)
        page.evaluate("request('disconnect')")
        browser.close()
    print("median cores",{k:round(statistics.median(v),3) for k,v in results.items()})


if __name__=="__main__":
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bind",required=True,type=mock_sony.local_ipv4)
    parser.add_argument("--release",type=host.Path,required=True)
    opt=parser.parse_args()
    if not __debug__ or opt.bind=="127.0.0.1":
        parser.error("Use a private virtual adapter with Python assertions enabled")
    run(opt.bind,opt.release.resolve())
