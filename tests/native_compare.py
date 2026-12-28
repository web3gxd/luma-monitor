"""Opt-in Windows A/B with the archived Preview 7 and 1.0 Native QA app.

The two programs receive the same PTP/IP JPEG with an 8 ms simulated transfer.
This is application CPU, private committed bytes and busiest WDDM engine within
the benchmark process trees. Never targets a real camera, foreground browser,
photo folder or installed Lightroom. No screen or keyboard access.
"""
import argparse
from collections import defaultdict
from contextlib import ExitStack
import ctypes as c
from io import BytesIO
import json
import os
from pathlib import Path
import re
import statistics
import subprocess
import tempfile
import time

from PIL import Image
from playwright.sync_api import sync_playwright
import psutil

import desktop_smoke as host
import mock_sony
from native_monitor import EXE, ROOT, decode_results
from pixel_smoke import Fixture, start_fixture

LEGACY = ROOT / "release" / "0.6.0-preview.7"
D = c.c_uint32
P = c.c_void_p


class CounterValue(c.Structure):
    _fields_ = [("status", D), ("value", c.c_double)]


class CounterItem(c.Structure):
    _fields_ = [("name", c.c_wchar_p), ("reading", CounterValue)]


class Wddm:
    """Collect GPU engine activity twice per pass, no polling of other apps."""

    def __init__(self):
        self.pdh = c.WinDLL("pdh")
        self.query = P()
        self.engine = P()
        self.active = False
        if not self.pdh.PdhOpenQueryW(None, 0, c.byref(self.query)):
            args = self.query, r"\GPU Engine(*)\Utilization Percentage", 0, c.byref(self.engine)
            if not self.pdh.PdhAddEnglishCounterW(*args):
                self.active = not self.pdh.PdhCollectQueryData(self.query)

    def finish(self, pids):
        try:
            if not self.active or self.pdh.PdhCollectQueryData(self.query):
                return None
            size, count = D(), D()
            get = self.pdh.PdhGetFormattedCounterArrayW
            args = self.engine, 0x200 | 0x8000, c.byref(size), c.byref(count)
            get(*args, None)
            if not size.value:
                return None
            buf = c.create_string_buffer(size.value)
            if get(*args, buf):
                return None
            entries = c.cast(buf, c.POINTER(CounterItem))
            engines = defaultdict(float)
            for i in range(count.value):
                e = entries[i]
                match = re.match(r"pid_(\d+)_(.*)", e.name or "")
                if match and int(match.group(1)) in pids and e.reading.status in (0, 1):
                    engines[match.group(2)] += e.reading.value
            return round(max(engines.values()), 3) if engines else None
        finally:
            if self.query:
                self.pdh.PdhCloseQuery(self.query)


def usage():
    result = {}
    for child in psutil.Process().children(recursive=True):
        try:
            if child.name().lower() in {"node.exe", "python.exe", "playwright.exe"}:
                continue
            stat = child.cpu_times()
            result[child.pid] = (stat.user + stat.system, child.memory_info().private)
        except psutil.NoSuchProcess:
            continue
    return result


def observe(seconds, wait):
    graphics = Wddm()
    before = usage()
    now = time.monotonic()
    wait(seconds)
    sec = time.monotonic() - now
    after = usage()
    pids = before.keys() & after.keys()
    cpu = sum(after[p][0] - before[p][0] for p in pids)
    ram = sum(after[p][1] for p in pids)
    gpu = graphics.finish(pids)
    assert pids and cpu > 0 and sec >= seconds * 0.96, (len(pids), cpu, sec)
    return dict(cores=round(cpu/sec, 4), private_mib=round(ram/2**20, 1),
                engine_pct=gpu, processes=len(pids), seconds=round(sec, 3))


def wait_native(proc, log, kind):
    end = time.monotonic() + 40
    while time.monotonic() < end:
        if log.is_file():
            for e in decode_results(log.read_text(encoding="utf-8")):
                if e["event"] == kind:
                    return e
                if e["event"] == "error":
                    raise RuntimeError(e["message"])
        if proc.poll() is not None:
            raise RuntimeError(f"Native exited before {kind}")
        time.sleep(0.01)
    raise TimeoutError(kind)


def native(args, backend, root):
    wd = Path(tempfile.mkdtemp(dir=root, prefix=backend+"-"))
    with ExitStack() as stack:
        port = start_fixture(stack)
        steps = [["wait","frame"],["set","Power",args.profile],["set","Log",1],["set","Peak",1],
                 ["set","First",0],["set","Second",0],["set","Scopes",1],["connect"],
                 ["wait","camera"],2100,["begin","run"], args.seconds*1000 + 500,
                 ["sample","run"],["state","done"]]
        cfg = {"port":port, "usb":False, "size":args.size, "steps":steps}
        (wd/"probe.json").write_text(json.dumps(cfg), encoding="utf-8")
        env = dict(os.environ, LUMA_QA=str(wd), LUMA_GPU=backend)
        proc = stack.enter_context(subprocess.Popen([str(args.exe)], cwd=wd, env=env))
        log = wd / "trace.jsonl"
        try:
            wait_native(proc, log, "begin")
            result = observe(args.seconds,time.sleep)
            proc.wait(timeout=12)
        finally:
            if proc.poll() is None:
                proc.terminate()
        trace = decode_results(log.read_text(encoding="utf-8"))
        sample = next(e for e in trace if e["event"]=="sample")
        end = next(e for e in trace if e["event"]=="state" and e["name"]=="done")
        assert trace[-1]["event"]=="end" and end["camera"] and not end["warning"]
        assert trace[0]["backend"].lower() == backend and sample["charts"]>0
        assert end["bounds"]==args.size and end["size"]==[1024,576]
        result.update(fps=round(sample["fps"],3), p95=round(sample["p95"],2), p99=round(sample["p99"],2),
                      charts=round(sample["charts"]/sample["seconds"],2), max_ms=round(sample["max"],2),
                      scale=end["scale"],renderer=trace[0]["adapter"])
        return result


def preview(args):
    with Image.open(ROOT/"web/teton.jpg") as photo, BytesIO() as data:
        photo.crop((0,66,1280,786)).resize((1024,576)).save(data,"JPEG",quality=92)
        jpeg=data.getvalue()
    host.EXE = args.preview/"LUMA Monitor/LUMA Monitor.exe"
    mock_sony.Camera = Fixture
    scale = min(args.scale,args.size[0]/865,args.size[1]/544)
    with host.servers(args.bind,jpeg) as url, sync_playwright() as pw:
        browser = pw.chromium.launch(channel="chrome",headless=True,args=["--enable-gpu","--use-angle=d3d11"])
        page = browser.new_page(viewport={"width":round(args.size[0]/scale),
                                         "height":round(args.size[1]/scale)}, device_scale_factor=scale)
        page.goto(url)
        page.click("#source")
        page.fill("#ip",args.bind)
        page.click("#wifi")
        end = time.monotonic()+12
        while not page.evaluate("online && original.width===1024 && !!gpu"):
            if time.monotonic()>end:
                raise TimeoutError("Preview 7 did not display simulated camera")
            page.wait_for_timeout(50)
        renderer=page.evaluate("""profile=>{
            $('performance').value=profile;
            $('useLog').checked=true; $('usePeak').checked=true; $('sensitivity').value=61;
            $('curve').value='resolve'; $('plot').value='rgb'; $('plot2').value='wave';
            refreshOptions();
            if($('chart2').offsetWidth===0)toggleSide(true);
            const gl=gpu.gl,ext=gl.getExtension('WEBGL_debug_renderer_info');
            const originalFeed=feed, graphs=displayMeters;
            window.bench={times:[],charts:0};
            feed=(...a)=>{originalFeed(...a);bench.times.push(performance.now())};
            displayMeters=(...a)=>{graphs(...a);bench.charts++};
            return ext?gl.getParameter(ext.UNMASKED_RENDERER_WEBGL):"unknown";
        }""",("light","medium","high")[args.profile])
        page.wait_for_timeout(2100)
        page.evaluate("()=>{bench={times:[],charts:0};bench.start=performance.now()}")
        result=observe(args.seconds,lambda sec:page.wait_for_timeout(sec*1000))
        data=page.evaluate("""()=>({...bench,sec:(performance.now()-bench.start)/1000,
             ok:online&&$('warning').hidden&&$('chart2').offsetWidth>0&&opt.usePeak&&opt.useLog})""")
        page.evaluate("request('disconnect')")
        browser.close()
        assert data["ok"] and data["charts"]>0 and len(data["times"])>10
        assert "swiftshader" not in renderer.lower(), renderer
        gaps=sorted(b-a for a,b in zip(data["times"],data["times"][1:]))
        result.update(fps=round(len(data["times"])/data["sec"],3), p95=round(gaps[len(gaps)*95//100],2),
                      p99=round(gaps[len(gaps)*99//100],2), max_ms=round(gaps[-1],2),
                      charts=round(data["charts"]/data["sec"],2),renderer=renderer,scale=scale)
        return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bind",required=True,type=mock_sony.local_ipv4)
    parser.add_argument("--exe",type=Path, default=EXE)
    parser.add_argument("--preview",type=Path, default=LEGACY)
    parser.add_argument("--size",type=int,nargs=2,default=[2880,1920])
    parser.add_argument("--scale",type=float,default=2.25)
    parser.add_argument("--profile",type=int,choices=(0,1,2),default=2)
    parser.add_argument("--seconds",type=int,default=10)
    parser.add_argument("--passes",type=int,default=4)
    parser.add_argument("--paths",nargs="+",choices=["p7","dx12","vulkan"],default=["p7","dx12","vulkan"])
    args=parser.parse_args()
    args.exe=args.exe.resolve()
    args.preview=args.preview.resolve()
    if (not __debug__ or not 1<=args.passes<=16 or not 2<=args.seconds<=90 or
            min(args.size)<544 or args.scale<=0 or args.bind=="127.0.0.1"):
        parser.error("Use a virtual private adapter and 1..16 passes of 2..90 s")
    if b"probe.json" not in args.exe.read_bytes():
        parser.error("Use an isolated native QA build")
    for k in ("DEBUG","PWDEBUG"):
        os.environ.pop(k,None)
    root=Path(tempfile.mkdtemp(dir=ROOT/"build",prefix="one-compare-"))
    print(root,flush=True)
    stats=defaultdict(list)
    for i in range(args.passes):
        for name in (args.paths if i%2==0 else args.paths[::-1]):
            record=preview(args) if name=="p7" else native(args,name,root)
            print(name,record,flush=True)
            stats[name].append(record)
            (root/"result.json").write_text(json.dumps(stats,indent=2),encoding="utf-8")
    for name,runs in stats.items():
        print("median",name,{k:round(statistics.median(r[k] for r in runs),3)
                 for k in runs[0] if all(isinstance(r[k],(int,float)) for r in runs)})


if __name__=="__main__":
    main()
