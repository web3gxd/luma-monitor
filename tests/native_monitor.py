"""Opt-in native integration tests. Isolated QA builds, synthetic media, no user library."""
import argparse
from contextlib import ExitStack
import hashlib
import json
import os
from pathlib import Path
import secrets
import subprocess
import sys
import tempfile
import time

import native_rotation
from pixel_smoke import ADB, ROOT, Pixel, start_fixture, power, Fixture

PACKAGE = "dev.luma.monitor.nativeapp.qa"
APK = ROOT / "native/app/android/build/outputs/apk/debug/luma-native-debug.apk"
EXE = ROOT / "build/one-apk/qa/monitor-qa.exe"


def decode_results(data):
    results = []
    for line in data.splitlines():
        if line.startswith("ERROR"):
            raise RuntimeError(line)
        if line.startswith("{") and line.endswith("}"):
            results.append(json.loads(line))
    return results


def validate(work, events):
    assert events and events[0]["event"] == "start", "Renderer did not start"
    print("APP", events[0], flush=True)
    for result in events:
        if result["event"] == "state":
            print("STATE", result["name"], result["bounds"], result["source"],
                  result["page"], result["fps"], result["warning"], flush=True)
        if result["event"] in ("sample", "error"):
            print(result, flush=True)
    assert not [e for e in events if e["event"] == "error"], work
    return {e["name"]: e for e in events if e["event"] == "state"}


def desktop(work, config, exe, timeout):
    if b"probe.json" not in exe.read_bytes():
        raise RuntimeError("Use a Windows executable built with --features qa")
    (work / "probe.json").write_text(json.dumps(config), encoding="utf-8")
    env = dict(os.environ, LUMA_QA=str(work))
    with (work / "stderr.txt").open("w") as log:
        proc = subprocess.run([exe], cwd=work, stderr=log, env=env, timeout=timeout)
    if proc.returncode:
        raise RuntimeError((work / "stderr.txt").read_text(encoding="utf-8"))
    return decode_results((work / "trace.jsonl").read_text(encoding="utf-8"))


class NativePhone(Pixel):
    def guard(self, home=False):
        if home:
            return super().guard(True)
        if PACKAGE not in self.shell("dumpsys window | grep mCurrentFocus"):
            raise RuntimeError("QA app lost focus")
        temp = int(self.shell("dumpsys battery | grep temperature:").split(":")[1]) / 10
        if temp > 38:
            raise RuntimeError("Battery temperature above 38 °C")
        return temp

    def pipe(self, *args, data=None):
        command="exec-in" if data is not None else "exec-out"
        out = subprocess.run([ADB, "-s", self.serial, command, "run-as", PACKAGE, *args],
                             input=data, capture_output=True, timeout=30)
        if out.returncode:
            raise RuntimeError(f"QA transfer failed during {args[0]} ({out.returncode})")
        return out.stdout

    def push(self, name, data):
        # exec-in can return before the remote process has actually closed.
        # Avoid PTYs and verify *all* bytes before starting a media test.
        expected = hashlib.sha256(data).hexdigest().encode()
        self.pipe("dd", "of=files/" + name, "bs=65536", data=data)
        for _ in range(20):
            if self.pipe("sha256sum", "files/" + name).startswith(expected):
                return
            time.sleep(.1)
        raise RuntimeError(f"Test transfer incomplete for {name}")

    def connect(self, stack, apk, port, resume_install=False):
        self.guard(home=True)
        if self.shell("pm list packages " + PACKAGE):
            if not resume_install:
                raise RuntimeError("Test package already exists. Leaving it unchanged.")
            # Recover a timed out install only for this exact, never-run APK.
            path = self.shell("pm path " + PACKAGE).removeprefix("package:")
            if not path.startswith("/data/app/") or not path.endswith("/base.apk") or "\n" in path:
                raise RuntimeError("Unexpected APK path")
            digest = self.adb("shell", "sha256sum", path).split()[0]
            if digest != hashlib.sha256(apk.read_bytes()).hexdigest() or "fresh" != self.shell(
                    f"run-as {PACKAGE} sh -c 'test ! -d files && echo fresh'"):
                raise RuntimeError("Only a matching, never-run QA installation may be resumed")
        elif "Success" not in self.adb("install", "--no-streaming", str(apk), timeout=360):
            raise RuntimeError("QA installation failed")
        stack.callback(self.adb, "uninstall", PACKAGE)
        self.pipe("mkdir", "-p", "files")
        # Use the same explicit device endpoint as the Preview 7 test.
        # Older adb hosts can drop the tcp:0 authorization after it is allocated.
        remote = "15740"
        self.adb("reverse", "--no-rebind", "tcp:" + remote, f"tcp:{port}")
        stack.callback(self.remove_reverse, remote, port)
        return int(remote)

    def remove_reverse(self, remote, port):
        pair = ["tcp:" + remote, f"tcp:{port}"]
        if any(line.split()[-2:] == pair for line in self.adb("reverse", "--list").splitlines()):
            self.adb("reverse", "--remove", pair[0])

    def consumption(self, work, seconds, name):
        key = "luma-native-" + secrets.token_hex(8)
        cfg = "/data/misc/perfetto-configs/" + key + ".cfg"
        trace = "/data/misc/perfetto-traces/" + key + ".pb"
        (work / "power.cfg").write_text("""
        buffers: { size_kb: 4096 fill_policy: RING_BUFFER }
        data_sources: { config {
            name: "android.power"
            android_power_config { battery_poll_ms: 500 collect_power_rails: true }
        } }
        duration_ms: """ + str(1000 * seconds), encoding="ascii")
        temp = self.guard()
        self.adb("push", str(work / "power.cfg"), cfg)
        try:
            t0, c0 = self.cpu()
            self.shell("perfetto --txt -c " + cfg + " -o " + trace, seconds + 20)
            t1, c1 = self.cpu()
            self.adb("pull", trace, str(work / (name + ".pb")))
        finally:
            self.shell("rm -f " + cfg + " " + trace)
        result = dict(name=name, cores=round((c1 - c0) / (t1 - t0), 4), temp=temp,
                      end_temp=self.guard(), **power(work / (name + ".pb")))
        print("POWER", result, flush=True)
        with (work / "power.jsonl").open("a", encoding="utf-8") as file:
            print(json.dumps(result), file=file)

    def launch_native(self):
        self.guard(home=True)
        self.shell("am start -W -f 0x10200000 -a android.intent.action.MAIN -c android.intent.category.LAUNCHER "
                   "-n " + PACKAGE + "/dev.luma.monitor.NativeActivity")

    def run_test(self, work, config, timeout, seconds):
        self.push("probe.json", json.dumps(config).encode("utf-8"))
        for fixture in ("test.cube", "clip.mp4", "teton.jpg", "live.webm", "opus.webm", *native_rotation.FILES):
            if (work / fixture).is_file():
                self.push(fixture, (work / fixture).read_bytes())
        self.launch_native()
        self.ticks = int(self.shell("getconf CLK_TCK"))
        pid = self.shell("pidof " + PACKAGE)
        if not pid:
            raise RuntimeError("Native QA process exited on launch")
        self.pids = [int(pid)]
        measured = set()
        end = time.time() + timeout
        while time.time() < end:
            data = self.pipe("cat", "files/trace.jsonl").decode("utf-8", errors="replace")
            (work / "trace.jsonl").write_text(data, encoding="utf-8")
            events = decode_results(data)
            for msg in events:
                if msg["event"] == "background" and msg["name"] not in measured:
                    measured.add(msg["name"])
                    # The app moved its own task to the back. Never leave a
                    # foreground app or return to QA while the phone is in use.
                    time.sleep(11.4 if msg["name"] == "long" else 3.2)
                    self.launch_native()
                    assert self.shell("pidof " + PACKAGE) == pid
                if msg["event"] == "begin" and msg["name"] not in measured and seconds:
                    measured.add(msg["name"])
                    self.consumption(work, seconds, msg["name"])
            if events and events[-1]["event"] in {"end", "error"}:
                break
            if len(events) >= 2 and events[-2]["event"] == "error":
                break
            if not self.shell("pidof " + PACKAGE):
                raise RuntimeError("QA process exited")
            time.sleep(.18)
        else:
            raise TimeoutError("QA timeout")
        for msg in events:
            if msg["event"] == "capture":
                name = msg["name"] + ".jpg"
                (work / name).write_bytes(self.pipe("cat", "files/" + name))
        if config.get("copies"):
            out = work / "exports"
            out.mkdir(exist_ok=True)
            files = self.pipe("ls", "-1", "files/exports").decode("utf-8", errors="replace")
            for name in files.splitlines():
                if name.startswith("LUMA-") and name.endswith((".jpg", ".mp4")) and Path(name).name == name:
                    (out / name).write_bytes(self.pipe("cat", "files/exports/" + name))
        return events


def prepare(work,scenario,seconds=12):
    if scenario == "rotation":
        native_rotation.prepare(work)
    if scenario == "webm":
        # Exact Preview 7 handler, offline. The audio track contains generated silence.
        subprocess.run([sys.executable, "-B", ROOT/"native/media/qa/preview7.py",
                        work/"live.webm", work/"opus.webm"], check=True, timeout=60)
    if scenario in ("media","conversions","resume"):
        # No camera, no microphone, no music or personal library.
        rate, length = (60, seconds + 9) if scenario == "conversions" else (30, 12)
        subprocess.run(["ffmpeg","-v","error","-f","lavfi","-i",f"testsrc2=size=1024x576:rate={rate}",
                        "-t",str(length),"-an","-c:v","libx264","-preset","ultrafast","-threads","2","-pix_fmt","yuv420p",
                        "-movflags","+faststart","-n",work/"clip.mp4"],check=True,timeout=60)
    if scenario == "tools":
        (work / "teton.jpg").write_bytes((ROOT/"web/teton.jpg").read_bytes())
        identity = "".join(f"{r} {g} {b}\n" for b in range(2) for g in range(2) for r in range(2))
        (work / "test.cube").write_text("LUT_3D_SIZE 2\n" + identity,encoding="ascii")


def local(mobile, action):
    return ([["click","Open(Tools(Frame))"]] if mobile else []) + [["click",action]]


def test_tools(mobile):
    return [
        ["wait","frame"],["state","demo"],["open","image","teton.jpg"],["wait","still"],
        ["set","Log",1],["set","Clip",1],["set","False",1],["set","Peak",1],
        ["set","Safe",1],["set","SafeSize",84],["set","Crop",1],["set","Grid",1],
        ["set","Scopes",0],["key",73],["wait","pixel"],["pointer","down",180,115],
        ["pointer","up",180,115],300,["state","first"],["pointer","down",275,220],
        ["pointer","up",275,220],300,["state","second"],["key",73],["set","Scopes",1],
        ["open","cube","test.cube"],["wait","cube"],["open","ref","teton.jpg"],["wait","ref"],
        ["set","Chroma",1],["state","color"],["key",88],["state","compare"],["capture","split"],
        ["key",88],["key",9],["capture","clean"],["state","clean"],["key",9],["click","Still"],
        ["wait","saved"],["state","done"]
    ]


def record_steps(steps,mobile):
    steps += local(mobile,"Record") + [["wait","recording"],500,["state","rec"],["capture","record"],900]
    if not mobile:
        steps += [["key",122],["key",27],["state","escaped"],["hide"],700,["show"],["wait","camera"]]
    steps += local(mobile,"StopPreview") + [["wait","saved"],["state","stopped"]]
    if mobile:
        steps += [["back"]]
    steps += local(mobile,"Still") + [["wait","saved:2"],["state","done"]]
    return steps


def webm_steps(mobile):
    commands = [["wait","frame"]]
    count = 0
    for name in ("live.webm", "opus.webm"):
        commands += [["open_fd",name] if mobile else ["open","movie",name],
                     ["wait","movie"],["click","Play"]]
        for sec in (2.3, 0.4, 1.0, 2.5):
            count += 1
            commands += [["seek",sec/3],["wait",f"at:{sec}"],["state",f"paused{count}"],
                         ["click","Still"],["wait",f"saved:{min(count,6)}"]]
        commands += [["click","Play"],["wait","movie"],["wait","stopped"],["state",name],
                     ["click","Play"],["wait","movie"],400,["state","rewind"+name],["click","Play"]]
    return commands + [["state","done"]]


def verify_webm(work, states):
    from PIL import Image
    red, blue = (205,40,10), (15,50,222)
    colors = [blue,red,red,blue]
    files = sorted((work / "exports").glob("LUMA-*.jpg"))
    assert len(files) == 8, files
    for index, (path, expected) in enumerate(zip(files, colors*2), 1):
        state = states[f"paused{index}"]
        assert not state["plays"] and abs(state["duration"] - 3.0) < .18, state
        with Image.open(path) as image:
            assert image.size == (1280,720), image.size
            pixel = image.convert("RGB").getpixel((810,180))
            assert all(abs(a-b)<40 for a,b in zip(pixel,expected)), (path,pixel,expected)
    for name in ("live.webm", "opus.webm"):
        assert not states[name]["plays"] and states[name]["position"] > 2.7, states[name]
        r = states["rewind"+name]
        assert r["plays"] and 0 < r["position"] < 2.0, r


def media_steps(mobile):
    steps = [["wait","frame"],["state","demo"],["set","Power",2],["open","movie","clip.mp4"],
             ["wait","movie"],["state","playing"],["click","Play"],["seek",0.5],["wait","at:6"],
             ["state","at6"],["capture","at6"],["seek",0.125],["wait","at:1.5"],["state","at1"],
             ["capture","at1"],["click","Play"],["wait","movie"]]
    steps += local(mobile,"Record") + [["wait","recording"],["begin","media"],1700]
    if not mobile:
        steps += [["key",122],["key",27],["state","escaped"],["hide"],700,["show"]]
    steps += [420,["sample","media"],["state","resume"],["click","Play"],["wait","saved"],
              ["state","paused"],["click","Open(Media)"],["click","Take(0)"],["wait","movie"],
              ["state","again"],["wait","stopped",15000],["state","done"]]
    return steps


def verify_media(scenario,work,s,mobile):
    from PIL import Image,ImageChops
    exported = work / "exports"
    def buttons(state):
        return {row[0] for row in s[state]["controls"]}
    if scenario in ("tools","record"):
        with Image.open(next(exported.glob("*.jpg"))) as im:
            assert im.size == ((1280,853) if scenario == "tools" else (1024,576)),im.size
            im.load()
    if scenario == "tools":
        assert s["first"]["pixel"][:3] != s["second"]["pixel"][:3]
        assert s["color"]["overlay"] and s["color"]["cube"] and s["color"]["graded"] == 3
        assert s["clean"]["clean"] and s["clean"]["graded"] == 3 and not s["done"]["clean"]
        assert s["done"]["takes"] == 1
        return
    if not mobile:
        assert s["escaped"]["recording"] and not s["escaped"]["full"]
    if scenario == "record":
        assert s["rec"]["recording"] and not s["stopped"]["recording"]
        assert s["done"]["takes"] == 2
    else:
        assert not s["at6"]["plays"] and not s["at1"]["plays"]
        assert abs(s["at6"]["position"]-6)<.25 and abs(s["at1"]["position"]-1.5)<.25
        with Image.open(work / "at6.jpg") as a, Image.open(work / "at1.jpg") as b:
            # The middle of the synthetic picture changes independently of the timeline.
            dim = (a.width//4,a.height//4,a.width*2//3,a.height*3//4)
            assert ImageChops.difference(a.crop(dim),b.crop(dim)).getbbox()
        assert s["resume"]["recording"] and not s["paused"]["recording"]
        assert "Record" not in buttons("paused")
        assert s["again"]["plays"] and not s["done"]["plays"]
        assert abs(s["done"]["position"]-s["done"]["duration"])<.25
    files=list(exported.glob("*.mp4"))
    assert len(files)==1
    info=json.loads(subprocess.check_output(["ffprobe","-v","error","-show_streams","-of","json",files[0]],timeout=20))
    assert len(info["streams"])==1
    video=info["streams"][0]
    assert video["codec_name"]=="h264" and (video["width"],video["height"])==(1024,576)
    assert float(video["duration"])>1.0 and int(video["nb_frames"])>5
    print("SILENT MP4",video["duration"],"s",video["nb_frames"],"frames",flush=True)
    packets=json.loads(subprocess.check_output(["ffprobe","-v","error","-show_entries","packet=dts,pts",
                                                    "-of","json",files[0]],timeout=20))["packets"]
    assert len(packets)==int(video["nb_frames"])
    for stamp in ("dts","pts"):
        assert all(int(b[stamp])>int(a[stamp]) for a,b in zip(packets,packets[1:])),stamp
    # Retain the variable frame timestamps in the verification sink.
    result=subprocess.run(["ffmpeg","-v","error","-xerror","-threads","2","-i",files[0],
                           "-fps_mode","passthrough","-enc_time_base","1:1000000","-f","null","-"],
                          check=True,timeout=40,capture_output=True)
    assert not result.stderr,result.stderr


def scenario(args):
    steps = [["wait","frame"],["state","demo"]]
    if args.scenario == "conversions":
        fps = (18, 25, 30)[args.profile]
        modes = (0, fps, fps, 0)
        steps += [["set","Power",args.profile],["set","Log",1],["set","Peak",1],["set","First",3],
                  ["set","Scopes",1],["open_fd","clip.mp4"] if args.serial else ["open","movie","clip.mp4"],
                  ["wait","movie"]]
        for i in range(4):
            cap = modes[i]
            name = f"pass-{i}-{cap}"
            steps += [["conversion",cap],["seek",0],2300,["begin",name],
                      args.seconds*1000 + (1600 if args.serial else 0),["sample",name]]
        return steps + [["key",179],350,["state","done"]]
    if args.scenario == "webm":
        return webm_steps(bool(args.serial))
    if args.scenario == "rotation":
        return native_rotation.steps(bool(args.serial))
    if args.scenario == "media":
        return media_steps(bool(args.serial))
    if args.scenario == "tools":
        return test_tools(bool(args.serial))
    if args.scenario == "demo":
        return steps + [["capture","demo"],["click","Open(Tools(Frame))" if args.serial else "Open(Tools(Light))"],["capture","frame"],
                        ["back"],["click","Open(Sources)"],["capture","sources"],["back"],["state","done"]]
    steps += [["set","Power",args.profile],["set","Log",1],["set","Peak",1],["set","First",3],
              ["set","Scopes",1],["connect"],["wait","camera"],["state","camera"]]
    if args.scenario == "resume":
        if not args.serial:
            raise ValueError("resume requires a physical test phone")
        steps += local(True,"Record") + [["wait","recording"],1450,["background","camera"],
                   ["wait","detached"],["wait","saved"],["begin","paused"],1550,["sample","hidden"],["wait","detached",500],
                   ["wait","visible",13500],["wait","camera"],700,["state","restored"],["capture","returned"],
                   ["open_fd","clip.mp4"],["wait","movie"],430,["state","before"],
                   ["background","movie"],["wait","detached"],["state","away"],
                   ["wait","visible",13500],["wait","movie"],550,["state","after"],
                   ["connect"],["wait","camera"],["background","long"],["wait","detached"],
                   ["wait","visible",18000],["wait","disconnected"],["state","expired"],
                   ["connect"],["wait","camera"],["state","done"]]
        return steps
    if args.scenario == "record":
        return record_steps(steps,bool(args.serial))
    if args.scenario in ("bench","clean","inspect","idle"):
        if args.scenario == "inspect":
            steps += [["set","Scopes",0],["key",73],["wait","pixel"]]
        if args.scenario == "idle":
            steps += [["hide"]]
        if args.scenario == "clean":
            steps += [["key",9]]
        steps.append(2900)
        for i in range(args.runs):
            if args.jpeg_abba:
                steps += [["scratch", int(i%4 in (1, 2))], 900]
            name = "measure-" + str(i+1)
            steps += [["begin", name], args.seconds * 1000 + (1600 if args.serial else 0), ["sample",name]]
        if args.scenario == "idle":
            steps += [["state","hidden"],["show"]]
            if not args.serial or args.seconds*args.runs < 6:
                steps += [["wait","camera"]]
        return steps + [["state","done"]]
    steps += [["click","RecSony"],["wait","rec"],["capture","recording"],["state","recording"]]
    if args.serial:
        steps += [["tap_graph"]]
        for i in range(2):
            steps += [["click","Cycle(Layout)"],300,["capture","layout"+str(i+2)],["state","layout"+str(i+2)]]
        steps += [["tap_graph"],["click","Cycle(Layout)"],["pointer","down",200,110],["pointer","move",200,205],
                  ["pointer","up",200,205],["state","clean"],["capture","clean"],
                  ["pointer","down",200,205],["pointer","up",200,110]]
    else:
        steps += [["key",9],["state","clean"],["key",9]]
    steps += [["click","StopSony"],1000,["state","stop"],["click","Open(Tools(Frame))" if args.serial else "Open(Tools(Light))"],
              ["capture","tools"],["back"],["hide"],600,["show"],["wait","camera"],["state","done"]]
    return steps


def main():
    if hasattr(sys.stdout, "reconfigure"):
        sys.stdout.reconfigure(encoding="utf-8")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--serial")
    parser.add_argument("--resume-install",action="store_true",help="Resume a timed out, unused QA install")
    cases=["demo","layout","bench","clean","inspect","idle","tools","media","record","rotation","conversions","resume","webm"]
    parser.add_argument("--matrix",nargs="+",choices=cases+["reverse","portrait"],help="Run several QA scenarios from a single installation")
    parser.add_argument("--apk", type=Path, default=APK)
    parser.add_argument("--exe", type=Path, default=EXE)
    parser.add_argument("--scenario", choices=cases, default="layout")
    parser.add_argument("--ptp", action="store_true")
    parser.add_argument("--jpeg-abba", action="store_true", help="Android JPEG direct vs reusable CPU scratch, ABBA")
    parser.add_argument("--profile", type=int, choices=range(3), default=2)
    parser.add_argument("--orientation", type=int, choices=range(3), default=0)
    parser.add_argument("--size", type=int, nargs=2, default=[2880,1920])
    parser.add_argument("--seconds", type=int, default=15)
    parser.add_argument("--runs", type=int, default=1)
    args = parser.parse_args()
    if not __debug__ or not 1 <= args.seconds <= 120 or not 1 <= args.runs <= 16:
        parser.error("Use assertions, 1..120 seconds and 1..16 runs")
    if args.jpeg_abba:
        if not args.serial or args.scenario != "bench":
            parser.error("--jpeg-abba requires --serial and --scenario bench")
        if args.runs == 1:
            args.runs = 4
        if args.runs % 4:
            parser.error("Run ABBA groups of 4")
    (ROOT / "build").mkdir(exist_ok=True)
    with ExitStack() as stack:
        port = start_fixture(stack)
        phone = NativePhone(args.serial) if args.serial else None
        if phone:
            port = phone.connect(stack, args.apk, port, args.resume_install)
        for i, name in enumerate(args.matrix or [args.scenario]):
            if i and phone:
                # The package was installed and validated by this invocation.
                # It is separate from all real builds and contains only fixtures.
                phone.guard(home=True)
                if "Success" not in phone.shell("pm clear " + PACKAGE):
                    raise RuntimeError("Failed to reset this test's private sandbox")
                phone.pipe("mkdir","-p","files")
            flags = argparse.Namespace(**vars(args))
            if name in {"reverse","portrait"}:
                flags.orientation = 1 if name=="portrait" else 2
                name = "layout"
            flags.scenario = name
            run(flags,phone,port)


def run(args,phone,port):
    Fixture.controls=0
    work = Path(tempfile.mkdtemp(prefix="one-" + args.scenario + "-",dir=ROOT / "build"))
    print(work, flush=True)
    if args.scenario in {"media", "tools","rotation","conversions","resume","webm"}:
        prepare(work, args.scenario,args.seconds)
    config = dict(port=port, usb=not args.ptp, steps=scenario(args), orientation=args.orientation,size=args.size)
    config["copies"] = args.scenario in {"record", "media", "tools", "rotation", "resume","webm"}
    timeout = 40 + (args.seconds+5)*(4 if args.scenario=="conversions" else args.runs)
    if phone:
        events = phone.run_test(work, config, timeout, args.seconds if args.scenario in ("bench","clean","inspect","idle","conversions") else 0)
    else:
        events = desktop(work,config,args.exe.resolve(),timeout)
    states = validate(work,events)
    assert "done" in states and events[-1]["event"] == "end"
    if args.scenario in {"record", "media", "tools"}:
        verify_media(args.scenario,work,states,bool(args.serial))
    if args.scenario == "resume":
        assert states["restored"]["camera"] and not states["restored"]["recording"]
        assert not states["expired"]["camera"] and states["done"]["camera"]
        assert not states["away"]["plays"] and states["after"]["plays"]
        jump = states["after"]["position"]-states["before"]["position"]
        assert 0 < jump < 2.3, jump
        assert len(list((work/"exports").glob("*.mp4"))) == 1
        check = next(e for e in events if e["event"]=="sample" and e["name"]=="hidden")
        assert check["frames"]==check["charts"]==check["presents"]==0 and check["seconds"]>=1.5, check
    elif args.scenario == "conversions":
        assert not states["done"]["plays"]
        samples = [e for e in events if e["event"] == "sample"]
        assert len(samples)==4
        for e in samples:
            assert e["frames"]>0
            if e["name"].endswith("-0"):
                assert not e["skipped"],e
            else:
                assert e["skipped"] > 0.6 * e["converted"] > 0,e
    elif args.scenario == "webm":
        verify_webm(work,states)
    elif args.scenario == "rotation":
        native_rotation.verify(work,states)
    elif args.scenario == "idle":
        for event in events:
            if event["event"] == "sample":
                assert event["frames"] == event["charts"] == event["presents"] == 0
        if not args.serial:
            assert states["hidden"]["camera"] and states["done"]["camera"] and not states["done"]["waiting"]
        elif args.seconds*args.runs >= 8:
            assert not states["hidden"]["camera"]
        elif args.seconds*args.runs < 6:
            assert states["done"]["camera"] and not states["done"]["waiting"]
    elif args.scenario not in {"demo","tools","media"}:
        assert states["done"]["camera"] and not states["done"]["waiting"]
        assert states["done"]["size"] == [1024,576]
    if args.scenario == "layout":
        assert states["clean"]["clean"] and not states["done"]["clean"]
        assert states["recording"]["rec"] and not states["stop"]["rec"]
        assert Fixture.controls == 2, Fixture.controls
    print("PASS",args.scenario,flush=True)

if __name__ == "__main__":
    main()
