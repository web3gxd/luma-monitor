"""Isolated test package. No exported activities, permissions or physical display changes."""

import argparse
import base64
import json
import os
import re
import shutil
import subprocess
import tempfile
from pathlib import Path
from zipfile import ZipFile

import native_frames

ROOT = Path(__file__).resolve().parents[1]
EXAMPLE = ROOT / "native/gpu/examples/android"
QA = ROOT / "tests/surface"
PACKAGE = "dev.luma.monitor.surfaceqa"


def build(work, compact=False):
    library = native_frames.surface_library(compact)
    project = work / "android"
    main = project / "src/main"
    assets = main / "assets"
    java = main / "java"
    libs = main / "jniLibs/arm64-v8a"
    for folder in (java, libs, assets):
        folder.mkdir(parents=True, exist_ok=True)
    for name in ("settings.gradle.kts", "gradle.properties"):
        shutil.copyfile(ROOT / "android" / name, project / name)
    shutil.copyfile(QA / "build.gradle.kts", project / "build.gradle.kts")
    shutil.copyfile(QA / "AndroidManifest.xml", main / "AndroidManifest.xml")
    shutil.copyfile(EXAMPLE / "NativeDisplay.java", java / "NativeDisplay.java")
    shutil.copyfile(QA / "DisplayTrial.java", java / "DisplayTrial.java")
    shutil.copyfile(library, libs / library.name)
    native_frames.prepare(work)
    for file in ("frame.jpg", "resolve.rgb"):
        shutil.copyfile(work / file, assets / file)
    original = (ROOT / "web/index.html").read_text(encoding="utf-8")
    shaders = re.findall(r'<script id="(?:grade|view)Pass".*?</script>', original, re.S)
    assert len(shaders) == 2
    scripts = "".join(
        "<script>" + (ROOT / "web" / file).read_text(encoding="utf-8") + "</script>"
        for file in ("resolve.js", "image.js", "gpu.js")
    )
    html = (QA / "trial.html").read_text(encoding="utf-8")
    html = html.replace("<!--SHADERS-->", "".join(shaders)).replace("<!--SCRIPTS-->", scripts)
    encoded = base64.b64encode((work / "frame.jpg").read_bytes()).decode("ascii")
    (assets / "trial.html").write_text(html.replace("SCENE_BYTES", encoded), encoding="utf-8")
    wrapper = ROOT / ("gradlew.bat" if os.name == "nt" else "gradlew")
    subprocess.run(
        [os.getenv("QA_GRADLE", str(wrapper)), "-p", project, "--max-workers=1", "assembleDebug"],
        check=True, cwd=ROOT,
    )
    apk = project / "build/outputs/apk/debug/android-debug.apk"
    with ZipFile(apk) as packaged:
        if packaged.read("lib/arm64-v8a/" + library.name) != library.read_bytes():
            raise RuntimeError("The APK does not contain the requested Surface build")
    binary = "aapt.exe" if os.name == "nt" else "aapt"
    tool = Path(os.environ["ANDROID_HOME"]) / "build-tools/35.0.0" / binary
    text = subprocess.check_output([tool, "dump", "badging", apk], text=True, encoding="utf-8")
    if (
        not text.startswith("package: name='" + PACKAGE + "'")
        or "uses-permission:" in text
        or "launchable-activity:" in text
    ):
        raise RuntimeError("Unexpected QA application, permissions or launcher")
    return apk


def measure(client, adb, shell, command, work, mode, frames):
    """Sample processes belonging only to this QA package and device power rails."""
    import secrets
    import time
    from pixel_smoke import power

    ticks = int(shell("getconf", "CLK_TCK"))
    duration = (frames // 30 - 4) * 1000
    key = "luma-" + secrets.token_hex(12)
    config = "/data/misc/perfetto-configs/" + key + ".cfg"
    trace = "/data/misc/perfetto-traces/" + key + ".pb"
    cfg = work / "power.cfg"
    cfg.write_text("""
        buffers: { size_kb: 4096 fill_policy: RING_BUFFER }
        data_sources: { config {
            name: "android.power"
            android_power_config { battery_poll_ms: 500 collect_power_rails: true }
        } }
        duration_ms: """ + str(duration), encoding="ascii",
    )

    def pids():
        rows = shell(f"ps -A | grep -F {PACKAGE}").splitlines()
        values = sorted(int(r.split()[1]) for r in rows if PACKAGE in r.split()[-1])
        if len(values) < (2 if mode.startswith("web") else 1):
            raise RuntimeError("Missing WebView or app process")
        return values

    def usage(ids):
        output = shell("cat", "/proc/uptime", *(f"/proc/{pid}/stat" for pid in ids)).splitlines()
        total = sum(sum(map(int, x.rsplit(")", 1)[1].split()[11:13])) for x in output[1:])
        if len(output) != len(ids) + 1:
            raise RuntimeError("Lost a QA process")
        return float(output[0].split()[0]), total

    log = work / "display.log"
    adb("push", str(cfg), config)
    try:
        with log.open("wb") as stream:
            proc = subprocess.Popen([*client, *command], stdout=stream, stderr=subprocess.STDOUT)
            try:
                for _ in range(250):
                    if "phase=ready" in log.read_text(errors="replace"):
                        break
                    if proc.poll() is not None:
                        raise RuntimeError(log.read_text(errors="replace")[-400:])
                    time.sleep(.1)
                else:
                    raise RuntimeError("Display warmup timed out")
                ids = pids()
                t0, c0 = usage(ids)
                shell("perfetto", "--txt", "-c", config, "-o", trace)
                t1, c1 = usage(ids)
                if ids != pids() or t1 - t0 < duration / 1000 - .5:
                    raise RuntimeError("Incomplete process sample")
                proc.wait(timeout=15)
            finally:
                if proc.poll() is None:
                    proc.kill()
                    proc.wait(timeout=5)
        report = log.read_text(errors="replace")
        adb("pull", trace, str(work / "power.pb"))
        return report, dict(
            cores=round((c1 - c0) / ticks / (t1 - t0), 4),
            processes=len(ids), duration=round(t1 - t0, 3),
            **power(work / "power.pb"),
        )
    finally:
        shell("rm", "-f", config, trace)


def replay(serial, apk, work, modes, frames):
    client = [Path(os.environ["ANDROID_HOME"]) / "platform-tools/adb", "-s", serial]

    def adb(*args, timeout=100):
        return subprocess.check_output(
            [*client, *args], text=True, timeout=timeout, encoding="utf-8", errors="replace"
        ).strip()

    def shell(*words):
        return adb("shell", *words)

    def guard():
        if not re.search(r"mWakefulness=(Asleep|Dozing)\b", shell("dumpsys", "power")):
            raise RuntimeError("Display active. Pausing the private replay.")
        value = int(re.search(r"\btemperature:\s*(-?\d+)", shell("dumpsys", "battery"))[1]) / 10
        if value >= 39:
            raise RuntimeError("Let the test device cool before another run")
        return value

    guard()
    if shell("getprop", "ro.product.cpu.abi") != "arm64-v8a" or int(
        shell("getprop", "ro.build.version.sdk")
    ) < 34:
        raise RuntimeError("Expected Android 14+ ARM64")
    if "package:" + PACKAGE in shell("pm", "list", "packages", "-u", PACKAGE).splitlines():
        raise RuntimeError("An existing Surface QA package is present")
    if "Success" not in adb("install", "--no-streaming", "-t", str(apk)):
        raise RuntimeError("Isolated installation failed")
    try:
        for index, mode in enumerate(modes):
            before = guard()
            command = [
                "shell", "am", "instrument", "-w", "-r", "-e", "mode", mode,
                "-e", "frames", str(frames), PACKAGE + "/dev.luma.monitor.DisplayTrial",
            ]
            if frames >= 300:
                report, metrics = measure(client, adb, shell, command, work, mode, frames)
            else:
                report, metrics = adb(*command), {}
            match = re.search(
                rf"report={mode} submitted=(\d+) arrivals=(\d+) elapsed=(\d+) start=(\d+) "
                r"p95=(\d+) p99=(\d+) over50=(\d+) charts=(\d+)", report
            )
            if "INSTRUMENTATION_CODE: -1" not in report or not match:
                raise RuntimeError("Display trial incomplete: " + report[-450:])
            submitted, arrivals, elapsed, _, p95, p99, over, charts = map(int, match.groups())
            print(json.dumps(dict(
                mode=mode, index=index, submitted=submitted, arrivals=arrivals, elapsed_ms=elapsed,
                submitted_fps=round(1000 * submitted / elapsed, 3),
                received_fps=round(1000 * arrivals / elapsed, 3),
                p95_ms=p95 / 1000, p99_ms=p99 / 1000, over50=over, charts=charts,
                begin_C=before, end_C=guard(), **metrics,
            )), flush=True)
    finally:
        if "Success" not in adb("uninstall", PACKAGE):
            raise RuntimeError("Unable to remove temporary Surface QA package")
        print("Removed isolated Surface QA package", flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--serial", required=True)
    parser.add_argument(
        "--mode", nargs="+", choices=["native", "web", "native-wave", "web-wave"],
        default=["native", "web"],
    )
    parser.add_argument("--frames", type=int, default=60, help="300+ records power through Perfetto")
    parser.add_argument("--compact", action="store_true", help="Test the smaller Surface bridge")
    args = parser.parse_args()
    if not __debug__ or not 30 <= args.frames <= 1020 or args.frames % 30:
        parser.error("Use assertions and whole 30-frame intervals up to 1020")
    with tempfile.TemporaryDirectory(dir=ROOT / "build") as directory:
        work = Path(directory)
        replay(args.serial, build(work, args.compact), work, args.mode, args.frames)
