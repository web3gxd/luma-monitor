"""Opt-in Pixel benchmark. Isolated test APK, bundled scene, no camera or microphone."""
import argparse
from contextlib import ExitStack
from io import BytesIO
import json
import os
from pathlib import Path
import re
import secrets
import shutil
import socketserver
from struct import pack
import subprocess
import tempfile
import threading
import time
import urllib.request

from PIL import Image

import mock_sony


ROOT = Path(__file__).resolve().parents[1]
PACKAGE = "dev.luma.monitor.pixelqa"
JAVA = Path("android/src/main/java/dev/luma/monitor")
ADB = Path(os.environ["ANDROID_HOME"]) / "platform-tools/adb" if os.environ.get("ANDROID_HOME") else "adb"


def build(work, usb, recovery, native=False, surface=False):
    # Keep CDP, the simulated USB endpoint and localhost out of shipping sources.
    for folder in ("android/src/main", "shared", "web", "native/gpu/examples/android"):
        shutil.copytree(ROOT / folder, work / folder)
    for name in ("build.gradle.kts", "settings.gradle.kts", "gradle.properties"):
        shutil.copyfile(ROOT / "android" / name, work / "android" / name)

    def replace(name, old, new):
        path = work / name
        text = path.read_text(encoding="utf-8")
        if text.count(old) != 1:
            raise RuntimeError(f"Check the test substitution in {name}")
        path.write_text(text.replace(old, new), encoding="utf-8")

    replace("android/build.gradle.kts", 'applicationId = "dev.luma.monitor"', f'applicationId = "{PACKAGE}"')
    manifest = "android/src/main/AndroidManifest.xml"
    replace(manifest, 'android:label="${appLabel}"', 'android:label="LUMA QA"')
    replace(manifest, 'android:name=".MainActivity"', 'android:name=".MainActivity" android:screenOrientation="landscape"')
    replace(manifest, '<uses-permission android:name="android.permission.RECORD_AUDIO" />', '')
    replace(JAVA / "MainActivity.java", '() -> AndroidUsb.open(getApplicationContext())',
            '() -> { throw new java.io.IOException("USB disabled during test"); }')
    replace(JAVA / "MainActivity.java", "web.loadUrl(LocalPage.HOME);",
            "WebView.setWebContentsDebuggingEnabled(true); web.loadUrl(LocalPage.HOME);")
    replace(JAVA / "AndroidBridge.java", "private boolean written;", """private boolean written;
        @JavascriptInterface public boolean rust() { return NativeCore.useTransport(); }
        @JavascriptInterface public double observedRate() {
            return activity.getWindowManager().getDefaultDisplay().getRefreshRate();
        }
        @JavascriptInterface public String allocated() {
            return android.os.Debug.getRuntimeStat("art.gc.bytes-allocated");
        }
        @JavascriptInterface public String collections() {
            return android.os.Debug.getRuntimeStat("art.gc.gc-count");
        }""")
    if surface:
        replace(JAVA / "VulkanPreview.java", "    private boolean running;", """
    private boolean running;
    final long[] draws=new long[4096];
    volatile int count;
    synchronized String takeTimes() {
        String result=java.util.Arrays.toString(java.util.Arrays.copyOf(draws,count));
        count=0;
        return result;
    }""")
        replace(JAVA / "VulkanPreview.java", "                        misses=0;", """
                        synchronized(this) {
                            if(count<draws.length)draws[count++]=System.nanoTime()/1000;
                        }
                        misses=0;""")
        replace(JAVA / "AndroidBridge.java", "    private boolean written;", """
    private boolean written;
    @JavascriptInterface public String drawTimes(){return renderer.takeTimes();}""")
    if recovery:
        replace(JAVA / "MainActivity.java", "private WebView web;", """private WebView web;
            void stopTestRenderer(int delay) {
                lifecycle.postDelayed(() -> {
                    if (web != null && web.getWebViewRenderProcess() != null)
                        web.getWebViewRenderProcess().terminate();
                }, delay);
            }""")
        replace(JAVA / "AndroidBridge.java", "private boolean written;", """private boolean written;
            @JavascriptInterface public void releaseQA(int delay) {
                ((MainActivity) activity).stopTestRenderer(delay);
            }""")
    shared = Path("shared/dev/luma/monitor")
    replace(shared / "Wifi.java", "ip.trim().isEmpty() ? discover() : privateAddress(ip.trim()), 15740",
            '"127.0.0.1", 15740')
    if usb:
        shutil.copyfile(ROOT / "tests/fixtures/UsbReplay.java", work / JAVA / "UsbReplay.java")
        replace(shared / "Monitor.java", "private int frameErrors;", "private int frameErrors; private UsbReplay replay;")
        replace(shared / "Monitor.java", "T jpeg = capture.read(device);", """
            if (replay == null) {
                byte[] sample = device.frame();
                if (sample == null) return null;
                replay = new UsbReplay(sample, BARE);
            }
            T jpeg = capture.read(replay);""".replace("BARE", str(usb == "jpeg").lower()))
    wrapper = ROOT / ("gradlew.bat" if os.name == "nt" else "gradlew")
    flags = []
    if surface:
        libs = Path("build/surface/jniLibs")
        shutil.copytree(ROOT / libs, work / libs)
        flags.append("-PlumaSurface=true")
    if native:
        libs = Path("build/native/jniLibs")
        shutil.copytree(ROOT / libs, work / libs)
        flags.append("-PlumaNative=true")
    subprocess.run([wrapper, "--max-workers=2", "-p", work / "android", *flags, "assembleRelease"],
                   cwd=ROOT, check=True)
    return work / "android/build/outputs/apk/release/android-release.apk"


class Fixture(mock_sony.Camera):
    opened = closed = controls = 0

    def call(self, op, key, payload, frame):
        if op == 0x1002:
            Fixture.opened += 1
        if op == 0x1003:
            Fixture.closed += 1
        if op in (0x9205, 0x9207):
            Fixture.controls += 1
        if op == 0x1009 and key == 0xffffc002:
            time.sleep(.008)
            return 0x2001, frame
        return super().call(op, key, payload, frame)


def start_fixture(stack):
    with Image.open(ROOT / "web/teton.jpg") as photo, BytesIO() as data:
        photo.crop((0, 66, 1280, 786)).resize((1024, 576)).save(data, "JPEG", quality=92)
        jpeg = data.getvalue()
    mock_sony.Camera = Fixture
    server = stack.enter_context(socketserver.ThreadingTCPServer(("127.0.0.1", 0), mock_sony.Handler))
    server.daemon_threads = True
    server.frame = pack("<IIII", 16, len(jpeg), 0, 0) + jpeg
    threading.Thread(target=server.serve_forever, daemon=True).start()
    stack.callback(server.shutdown)
    return server.server_address[1]


def power(path):
    from perfetto.protos.perfetto.trace.perfetto_trace_pb2 import Trace
    trace = Trace.FromString(path.read_bytes())
    gpu, readings = set(), {}
    for packet in trace.packet:
        if not packet.HasField("power_rails"):
            continue
        for rail in packet.power_rails.rail_descriptor:
            if rail.subsys_name == "GPU":
                gpu.add(rail.index)
        for sample in packet.power_rails.energy_data:
            readings.setdefault(sample.index, []).append(sample)
    watts = {}
    for index, values in readings.items():
        a, b = values[0], values[-1]
        if b.timestamp_ms > a.timestamp_ms and b.energy >= a.energy:
            watts[index] = (b.energy-a.energy)/(b.timestamp_ms-a.timestamp_ms)
    return dict(gpu_mW=round(sum(watts[i] for i in gpu), 1) if gpu and gpu <= watts.keys() else None,
                all_rails_mW=round(sum(watts.values())) if watts else None)


class Pixel:
    def __init__(self, serial):
        self.serial = serial

    def adb(self, *args, timeout=40):
        result = subprocess.run([ADB, "-s", self.serial, *args], capture_output=True, timeout=timeout)
        if result.returncode:
            raise RuntimeError(f"ADB failed during {args[0]} ({result.returncode})")
        return result.stdout.decode().strip()

    def shell(self, cmd, timeout=40):
        return self.adb("shell", cmd, timeout=timeout)

    def guard(self, home=False):
        focus = self.shell("dumpsys window | grep mCurrentFocus")
        allowed = ("nexuslauncher", "launcher3") if home else (PACKAGE,)
        if not any(name in focus for name in allowed):
            raise RuntimeError("Not at launcher" if home else "Test app lost focus")
        temperature = int(self.shell("dumpsys battery | grep temperature:").split(":")[1]) / 10
        if temperature > 38:
            raise RuntimeError("Battery temperature above 38 °C")
        return temperature

    def attach(self, apk, port, stack):
        self.guard(home=True)
        if self.shell("pm list packages " + PACKAGE):
            raise RuntimeError("QA package already exists, leaving it untouched")
        if "Success" not in self.adb("install", "--no-streaming", str(apk)):
            raise RuntimeError("QA install failed")
        stack.callback(self.remove)
        self.adb("reverse", "--no-rebind", "tcp:15740", f"tcp:{port}")
        stack.callback(self.adb, "reverse", "--remove", "tcp:15740")
        self.guard(home=True)
        self.launch()
        pid = int(self.shell("pidof " + PACKAGE))
        local = int(self.adb("forward", "tcp:0", f"localabstract:webview_devtools_remote_{pid}"))
        stack.callback(self.adb, "forward", "--remove", f"tcp:{local}")
        self.local = local
        self.open_page(stack)
        self.ticks = int(self.shell("getconf CLK_TCK"))
        self.pids = [int(line.split()[1]) for line in self.shell("ps -A | grep " + PACKAGE).splitlines()]
        assert pid in self.pids and len(self.pids) >= 2, "WebView process not identified"
        self.js("connect('wifi').then(()=>true)")
        time.sleep(2)
        assert self.js("online&&original.width===1024&&!!previewPort&&!!gpu&&opt.curve==='resolve'")
        self.js("""(()=>{
            const push=feed,graphs=displayMeters,request=fetch,message=JpegPreview.onmessage;
            window.times=[];window.shown=0;window.binary=0;window.fetched=0;
            JpegPreview.onmessage=e=>{if(e.data.byteLength)binary++;message(e);};
            window.fetch=(url,options)=>{if(url==='/frame')fetched++;return request(url,options);};
            feed=(...args)=>{push(...args);times.push(performance.now());};
            displayMeters=data=>{shown++;graphs(data);};
            $('useLog').checked=$('usePeak').checked=true;
            $('plot').value='wave';refreshOptions();toggleSide(false);
            return true;
        })()""")

    def launch(self):
        self.shell("am start -W -f 0x10200000 -a android.intent.action.MAIN -c android.intent.category.LAUNCHER "
                   "-n " + PACKAGE + "/dev.luma.monitor.MainActivity")
        time.sleep(2)
        self.guard()

    def open_page(self, stack):
        with urllib.request.urlopen(f"http://127.0.0.1:{self.local}/json", timeout=5) as response:
            tabs = json.load(response)
        debug = next(t["webSocketDebuggerUrl"] for t in tabs if t["url"] == "https://app.local/index.html")
        import websocket
        self.socket = websocket.create_connection(debug, suppress_origin=True, timeout=15)
        stack.callback(self.socket.close)

    def recovery(self, mode, stack):
        self.guard()
        pid = self.shell("pidof " + PACKAGE)
        assert int(self.shell("getprop ro.build.version.sdk")) >= 29
        assert self.js("online&&!!gpu&&opt.peak&&opt.log")
        assert Fixture.opened == 1 and Fixture.controls == 0
        # The QA build owns exactly one WebView. Only its renderer is terminated.
        if mode == "background":
            self.js("Android.releaseQA(2400);true")
            self.shell("input keyevent KEYCODE_HOME")
            time.sleep(4)
            self.guard(home=True)
            assert Fixture.closed == 1, "The session survived renderer loss"
            self.launch()
        else:
            self.js("Android.releaseQA(300);true")
            time.sleep(3)
            self.guard()
        assert self.shell("pidof " + PACKAGE) == pid
        self.open_page(stack)
        assert self.js("!online&&source==='demo'&&!!gpu&&opt.peak&&opt.log&&!!previewPort")
        assert (Fixture.opened, Fixture.closed, Fixture.controls) == (1, 1, 0)
        self.js("connect('wifi').then(()=>true)")
        time.sleep(2)
        assert self.js("online&&original.width===1024&&performance.now()-frameTime<400&&!gpu.gl.getError()")
        assert (Fixture.opened, Fixture.closed, Fixture.controls) == (2, 1, 0)
        print("PASS", mode, "renderer recovery, settings, manual reconnect and no control replay", flush=True)
        self.guard()
        self.js("Android.releaseQA(300);true")
        time.sleep(3)
        self.guard(home=True)
        assert (Fixture.opened, Fixture.closed, Fixture.controls) == (2, 2, 0)
        print("PASS second renderer loss stopped without a restart loop", flush=True)

    def present_times(self, mode, scopes):
        # SurfaceFlinger reports window updates, including UI changes, not a sensor timestamp.
        layers = self.shell("dumpsys SurfaceFlinger --list | grep 'VRI-" + PACKAGE + "/'")
        layer = re.search(r"VRI-dev\.luma\.monitor\.pixelqa/dev\.luma\.monitor\.MainActivity#\d+", layers)
        if not layer:
            raise RuntimeError("Pixel window layer unavailable")
        raw = self.shell("dumpsys SurfaceFlinger --latency '" + layer[0] + "'")
        timestamps = [int(row.split()[1]) for row in raw.splitlines()[1:] if len(row.split()) == 3]
        valid = [t for t in timestamps if 0 < t < 2**62]
        gaps = [(b-a)/1e6 for a,b in zip(valid, valid[1:]) if b > a]
        if len(gaps) < 20:
            raise RuntimeError("Insufficient SurfaceFlinger presentation timestamps")
        print("PRESENT", mode, scopes, json.dumps(dict(
            intervals=len(gaps), within_1ms=sum(abs(t-1000/30) <= 1 for t in gaps),
            max_ms=round(max(gaps), 2), fps=round(1000*len(gaps)/sum(gaps), 2))), flush=True)

    def cadence(self, seconds, work):
        self.js("window.applyRate=syncPreviewRate;window.readFrame=readLiveFrame;true")
        for mode in ("stock", "auto", "auto", "stock", "slow"):
            self.guard()
            self.js("""syncPreviewRate=applyRate;readLiveFrame=readFrame;
                       $('performance').value='high';refreshOptions();true""")
            if mode == "stock":
                self.js("syncPreviewRate=()=>{};Android.previewRate(false);rateHint=false;true")
            elif mode == "slow":
                self.js("""readLiveFrame=async use=>{
                    const f=await readFrame(use);await new Promise(r=>setTimeout(r,20));return f;
                };true""")
            time.sleep(3)
            self.js("toggleSide(true);true")
            print("BEGIN", mode, self.js("[fps,rateHint,Android.observedRate()]"), flush=True)
            for _ in range(3):
                time.sleep(4.5)
                self.guard()
                self.present_times(mode, "hidden")
            self.js("toggleSide(false);true")
            time.sleep(1)
            self.sample("high", True, seconds, work, resume=True)
            self.present_times(mode, "wave")
            if mode == "auto":
                self.js("$('phoneMenu').click();true")
                time.sleep(.7)
                assert self.js("dialog.open&&!rateHint")
                self.js("dialog.close();true")
                time.sleep(.9)
                self.js("$('freeze').click();true")
                time.sleep(.7)
                assert self.js("frozen&&!rateHint")
                self.js("$('freeze').click();true")
                time.sleep(2)
            else:
                assert self.js("!rateHint")
        self.js("readLiveFrame=readFrame;syncPreviewRate=applyRate;demo().then(()=>true)")
        assert self.js("!online&&!rateHint")
        print("PASS menu, freeze, reduced throughput and disconnect release the display request", flush=True)

    def verify_surface(self):
        self.guard()
        def step(action, condition):
            self.js(action+";true")
            for _ in range(45):
                time.sleep(.1)
                if self.js("online&&$('warning').hidden&&("+condition+")"):
                    return
            raise AssertionError(action)

        # Simulate the tally only. Never send a camera command.
        import math
        self.js("""window.realStatus=displayStatus;
            displayStatus=s=>realStatus({...s,rec:1});displayStatus(status);
            $('arrangement').value="panel";refreshOptions();true""")
        time.sleep(.5)
        stroke=self.js("""(()=>{const s=getComputedStyle(view,'::after');
            return [Android.corners(),s.borderRadius,s.inset,getComputedStyle(view).outlineStyle,
                devicePixelRatio,view.getBoundingClientRect().toJSON()]})()""")
        print("REC corners",stroke,flush=True)
        assert stroke[2:4] == ["2px","none"]
        radii,dpr,box=json.loads(stroke[0]),stroke[4],stroke[5]
        self.guard()
        raw=subprocess.check_output([ADB,"-s",self.serial,"exec-out","screencap","-p"],timeout=10)
        self.guard()
        with Image.open(BytesIO(raw)) as image:
            # Follow the middle of the red stroke along both physical left corners.
            for index,edge in ((0,0),(3,image.height-1)):
                radius=radii[index]
                if radius<10*dpr or box["left"]>1 or box["top"]>1:
                    continue
                middle=radius-3.5*dpr
                hits=0
                for degree in range(0,91,3):
                    a=math.radians(degree)
                    x=round(radius-middle*math.cos(a))
                    y=abs(edge-round(radius-middle*math.sin(a)))
                    r,g,b=image.getpixel((x,y))[:3]
                    hits+=r>200 and max(g,b)<145
                assert hits>=30,(index,hits)
                print("PASS REC arc",index,hits,"/ 31",flush=True)
        self.js("displayStatus=realStatus;view.classList.remove('recording');true")
        step("$('zoom').click()", "presenting&&viewZoom()===2")
        step("zoom=1;$('safe').checked=$('crop').checked=true;refreshOptions()", "presenting&&viewZoom()>1&&viewZoom()<2")
        step("setLock(true);shown=0","locked&&presenting")
        time.sleep(.6)
        assert self.js("shown===0")
        step("setLock(false);$('crop').checked=false;refreshOptions()", "presenting&&shown>0")
        for plot in ("hist","rgb","vector","parade","wave"):
            step(f"$('plot').value='{plot}';refreshOptions();shown=0","presenting&&shown>0")
        step("importLook('LUT_3D_SIZE 2\\n'+'1 0 0\\n'.repeat(8));$('useLut').checked=true;$('amount').value=100;refreshOptions();shown=0",
             "nativeLut&&presenting&&shown>1")
        step("$('useLut').checked=false;refreshOptions();shown=0", "presenting&&shown>0")
        step("$('freeze').click()", "frozen&&!presenting&&!acceptPreview")
        step("$('freeze').click()", "!frozen&&presenting")
        step("$('compare').click()", "!!compare&&!presenting")
        step("$('compare').click()", "!compare&&presenting")
        step("$('inspect').click()", "inspector&&!presenting")
        step("$('inspect').click()", "!inspector&&presenting")
        print("PASS Vulkan zoom, crop, clean, all scopes, freeze, compare, inspector and return",flush=True)

    def compare_surface(self, work, profile, seconds):
        # Same APK, USB fixture, camera session, overlay and display. Change only the frame path.
        from PIL import ImageChops, ImageStat
        self.js("window.useNative=previewRequest;true")
        pictures={}
        for native in (False,True,True,False,True,False,False,True):
            self.guard()
            which = "rust" if native else "web"
            self.js("previewRequest="+("useNative" if native else "(()=> 'frame')")+";true")
            time.sleep(1)
            assert self.js("presenting") is native, which
            if which not in pictures:
                self.guard()
                raw=subprocess.check_output([ADB,"-s",self.serial,"exec-out","screencap","-p"],timeout=10)
                self.guard()
                with Image.open(BytesIO(raw)) as image:
                    w,h=image.size
                    pictures[which]=image.crop((w//4,h//4,w*2//3,h*2//3)).convert("RGB")
                if len(pictures)==2:
                    delta=ImageStat.Stat(ImageChops.difference(pictures["web"],pictures["rust"]))
                    print("Preview screen RGB absolute difference",delta.mean,flush=True)
                    assert max(delta.mean)<10 and max(ImageStat.Stat(pictures["rust"]).stddev)>10
            print("PATH",which,flush=True)
            self.sample(profile,True,seconds,work)
            assert self.js("presenting") is native, which
        self.js("previewRequest=useNative;true")

    def check_damaged_frame(self):
        self.guard()
        result = self.js("""(async()=>{
                const receiver=JpegPreview.onmessage;
                let damaged=0;
                binary=fetched=0;times=[];
                JpegPreview.onmessage=e=>{
                    if(e.data.byteLength&&!damaged){
                        damaged++;
                        e={data:new Uint8Array([255,216,255,224,1,0,255,217,8,0,0,0]).buffer};
                    }
                    receiver(e);
                };
                try {
                    await new Promise(r=>setTimeout(r,2000));
                    return [damaged, binary, fetched, times.length, online, $('warning').hidden];
                } finally {JpegPreview.onmessage=receiver;}
            })()""")
        damaged, binary, fetched, frames, online, visible = result
        assert damaged == 1 and binary > 5 and not fetched and frames > 5 and online and visible, result
        print(f"PASS one damaged JPEG, {frames} frames in 2 s, no fetch fallback", flush=True)

    def check_color(self, export):
        from resolve_accuracy import compare, pixels, probe, reference

        self.guard()
        expected, digest = reference(export)
        result = self.js(probe())
        assert result["gpu"] and result["table"] == digest, "Check the supplied Resolve export"
        print("PASS Pixel WebGL, 35937 RGB8 nodes", flush=True)
        compare(pixels(result), expected)

    def remove(self):
        if "Success" not in self.adb("uninstall", PACKAGE):
            raise RuntimeError("Could not remove temporary test package")
        print("PASS temporary package removed", flush=True)

    def js(self, expression):
        self.socket.send(json.dumps(dict(id=1, method="Runtime.evaluate",
                                         params=dict(expression=expression, returnByValue=True, awaitPromise=True))))
        while True:
            response = json.loads(self.socket.recv())
            if response.get("id") == 1:
                result = response["result"]
                if "exceptionDetails" in result:
                    raise RuntimeError(result["exceptionDetails"]["text"])
                return result["result"].get("value")

    def cpu(self):
        paths = " ".join(f"/proc/{pid}/stat" for pid in self.pids)
        lines = self.shell("cat /proc/uptime " + paths).splitlines()
        ticks = sum(sum(map(int, x.rsplit(")", 1)[1].split()[11:13])) for x in lines[1:])
        return float(lines[0].split()[0]), ticks/self.ticks

    def sample(self, profile, direct, seconds, work, resume=False):
        temperature = self.guard()
        if not resume:
            self.js("$('freeze').click();true")
            time.sleep(.3)
            assert self.js("frozen&&!acceptPreview")
            self.js("previewPort=" + ("JpegPreview" if direct else "null") +
                    ";$('performance').value=" + json.dumps(profile) + ";refreshOptions();$('freeze').click();true")
            time.sleep(2)
        assert self.js("$('performance').value") == profile
        key = "luma-" + secrets.token_hex(8)
        config = "/data/misc/perfetto-configs/" + key + ".cfg"
        trace = "/data/misc/perfetto-traces/" + key + ".pb"
        (work / "power.cfg").write_text("""
            buffers: { size_kb: 4096 fill_policy: RING_BUFFER }
            data_sources: { config {
                name: "android.power"
                android_power_config { battery_poll_ms: 500 collect_power_rails: true }
            } }
            duration_ms: """ + str(1000 * seconds), encoding="ascii")
        self.adb("push", str(work / "power.cfg"), config)
        try:
            allocated, gc = self.js("if(presenting)Android.drawTimes();times=[];binary=fetched=shown=0;[+Android.allocated(),+Android.collections()]")
            t0, c0 = self.cpu()
            self.shell("perfetto --txt -c " + config + " -o " + trace, seconds+20)
            t1, c1 = self.cpu()
            times, graphs, binary, fetched, after, end_gc = self.js(
                "[times,shown,binary,fetched,+Android.allocated(),+Android.collections()]")
            native_times=self.js("presenting?JSON.parse(Android.drawTimes()):null")
            self.adb("pull", trace, str(work / "power.pb"))
        finally:
            self.shell("rm -f " + config + " " + trace)
        after_temperature = self.guard()
        assert self.js("online&&opt.peak&&opt.log&&!gpu.gl.getError()&&$('warning').hidden")
        assert self.js("!!previewPort") == direct and len(times) > 2 and graphs > 0
        # A decoder failure can silently force fetch even if the native port still exists.
        delivered, unexpected = (binary, fetched) if direct else (fetched, binary)
        assert unexpected == 0 and abs(delivered-len(times)) <= 2, (binary, fetched, len(times))
        if native_times is not None:
            assert len(native_times)>=len(times)-2
            # Use actual draw completions, never extrapolate from grouped acknowledgements.
            times=[t/1000 for t in native_times]
        gaps = sorted(y-x for x, y in zip(times, times[1:]))
        print(json.dumps(dict(profile=profile, route="binary" if direct else "fetch", frames=len(times), graphs=graphs,
                              fps=round(1000*len(gaps)/(times[-1]-times[0]), 2), p95_ms=round(gaps[int(.95*len(gaps))], 2),
                              p99_ms=round(gaps[int(.99*len(gaps))], 2), max_ms=round(max(gaps), 2),
                              over100ms=sum(value > 100 for value in gaps),
                              battery_begin_C=temperature, battery_end_C=after_temperature,
                              hint_30=self.js("rateHint"), window_hz=round(self.js("Android.observedRate()"),1),
                              cores=round((c1-c0)/(t1-t0), 3), java_bytes_per_frame=round((after-allocated)/len(times)),
                              java_gc=end_gc-gc, received=delivered, **power(work/"power.pb"))), flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compare-surface", action="store_true", help="ABBA+BAAB with on-device display check")
    parser.add_argument("--surface", action="store_true", help="Require integrated Vulkan display")
    parser.add_argument("--native", action="store_true", help="Include the prebuilt ARM64 core and require JNI")
    parser.add_argument("--serial", required=True, help="Explicit ADB target. Leave the test phone on its launcher.")
    parser.add_argument("--usb-replay", nargs="?", const="sony", choices=("sony", "jpeg"),
                        help="Replay USB packets with the Sony envelope (default) or bare JPEG")
    parser.add_argument("--cadence", action="store_true", help="High, Pixel window A/B with SurfaceFlinger")
    parser.add_argument("--compare", action="store_true", help="Measure the old route too, then repeat in reverse order")
    parser.add_argument("--profiles", nargs="+", choices=("light", "medium", "high"), default=["medium"])
    parser.add_argument("--recovery", choices=("foreground", "background"),
                        help="After sampling, terminate only the QA WebView to exercise recovery (Android 10+)")
    parser.add_argument("--resolve", type=Path, help="Local 16-bit export to check against WebGL output")
    parser.add_argument("--seconds", type=int, default=15)
    parser.add_argument("--sustain", type=int, default=1, choices=range(1, 16), metavar="N",
                        help="Measure N consecutive intervals without stopping the stream between samples")
    args = parser.parse_args()
    if not __debug__ or not 5 <= args.seconds <= 60:
        parser.error("Leave assertions enabled and select a 5–60 second sample")
    if args.recovery and args.resolve:
        parser.error("Use separate runs for renderer termination and color verification")
    if args.cadence and (args.compare or args.recovery or args.resolve or args.sustain != 1):
        parser.error("Use a separate run for --cadence")
    if args.compare_surface and not args.surface:
        parser.error("--compare-surface requires --surface")
    if args.surface and (not args.native or args.compare or args.cadence):
        parser.error("--surface requires --native and a single path")
    phone = Pixel(args.serial)
    phone.guard(home=True)
    (ROOT / "build").mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory(dir=ROOT/"build", prefix="pixel-") as directory, ExitStack() as cleanup:
        work = Path(directory)
        apk = build(work, args.usb_replay, args.recovery, args.native, args.surface)
        phone.attach(apk, start_fixture(cleanup), cleanup)
        assert phone.js("Android.rust()") is args.native, "Unexpected PTP/IP backend"
        if args.cadence:
            phone.cadence(args.seconds, work)
            raise SystemExit(0)
        runs = [(profile, True) for profile in args.profiles]
        if args.compare:
            runs = [(profile, route) for profile in args.profiles for route in (True, False)]
            runs += runs[::-1]
        print(f"Simulated USB packets ({args.usb_replay})" if args.usb_replay else "Simulated PTP/IP over ADB", flush=True)
        for profile, direct in runs:
            if args.compare_surface:
                phone.compare_surface(work,profile,args.seconds)
                continue
            for i in range(args.sustain):
                phone.sample(profile, direct, args.seconds, work, resume=i > 0)
        if args.surface:
            assert phone.js("presenting&&document.documentElement.classList.contains('vulkan')"), "Vulkan fallback"
            print("PASS integrated Vulkan")
            phone.verify_surface()
        phone.check_damaged_frame()
        if args.recovery:
            phone.recovery(args.recovery, cleanup)
        else:
            phone.js("demo().then(()=>true)")
            if args.resolve:
                phone.check_color(args.resolve)
