"""Run headless LUMA probes on a connected ARM64 Android test device without installing an app."""

import argparse
import os
import secrets
import subprocess
import tempfile
from contextlib import ExitStack
from pathlib import Path
from zipfile import ZipFile

import native_frames

ROOT = Path(__file__).resolve().parents[1]
SDK = Path(os.environ["ANDROID_HOME"])
ABI = "aarch64-linux-android"


def compile_dex(work, sources, tests, packaged=False):
    tools = SDK / "build-tools/35.0.0"
    android = SDK / "platforms/android-35/android.jar"
    classes = work / "classes"
    classes.mkdir()
    subprocess.run(
        [
            "javac",
            "--release",
            "17",
            "-encoding",
            "UTF-8",
            "-cp",
            android,
            "-d",
            classes,
            *sources,
            *tests,
        ],
        cwd=ROOT,
        check=True,
    )
    jar = work / "core.jar"
    compiled = work / "classes.jar"
    entry = "dev/luma/monitor/PackagedCore.class" if packaged else "."
    subprocess.run(
        ["jar", "--create", "--file", compiled, "-C", classes, entry], check=True
    )
    subprocess.run(
        [
            tools / ("d8.bat" if os.name == "nt" else "d8"),
            "--min-api",
            "34",
            "--lib",
            android,
            "--output",
            jar,
            compiled,
        ],
        check=True,
    )
    return jar


def build(work, source, apk, packaged=False):
    tests = [
        "tests/dev/luma/monitor/WifiTest.java",
        "android/tests/WifiPreviewTest.java",
        "android/tests/PacketBenchmark.java",
        "tests/fixtures/PixelCoreBench.java",
    ]
    # Compile a photo probe against the API of the selected checkout. Early packet
    # benchmarks predate that probe and only exercise preview transport.
    photo = source / "windows/tests/PhotoTransferBenchmark.java"
    if photo.is_file():
        tests.append(str(photo.resolve()))
    sources = sorted((source / "shared").rglob("*.java"))
    if packaged:
        # Use the release DEX including R8 optimisation. Package ONLY the probe,
        # so a missing or renamed application class cannot fall back to our own.
        sources = [source / "shared/dev/luma/monitor/NativeCore.java"]
        tests = ["tests/fixtures/PackagedCore.java"]
    jar = compile_dex(work, sources, tests, packaged)
    if packaged:
        import shutil

        artifact = work / "monitor.apk"
        shutil.copyfile(apk, artifact)
        return [jar, artifact]
    if apk:
        library = work / "libluma_core.so"
        with ZipFile(apk) as data:
            library.write_bytes(data.read("lib/arm64-v8a/libluma_core.so"))
    else:
        library = ROOT / "build/native/jniLibs/arm64-v8a/libluma_core.so"
    if not library.is_file():
        raise FileNotFoundError("Run native/build.ps1 first")
    return [jar, library]


def power_test(adb, client, work, folder, mode, frames, sync_each, queued):
    """Measure only a paced offscreen replay, outside setup, calibration and cleanup."""
    import json
    import re
    import time

    from native_stream import validate_pacing
    from pixel_smoke import power

    def temperature():
        raw = adb("shell", "dumpsys", "battery")
        value = int(re.search(r"\btemperature:\s*(-?\d+)", raw)[1]) / 10
        if value >= 39:
            raise RuntimeError("Let the test device cool before another run")
        return value

    def usage(pid):
        raw = adb("shell", "cat", "/proc/uptime", f"/proc/{pid}/stat")
        return float(raw.split()[0]), sum(
            map(int, raw.rsplit(")", 1)[1].split()[11:13])
        )

    before = temperature()
    ticks = int(adb("shell", "getconf", "CLK_TCK"))
    key = "luma-" + secrets.token_hex(12)
    config = "/data/misc/perfetto-configs/" + key + ".cfg"
    trace = "/data/misc/perfetto-traces/" + key + ".pb"
    sample_ms = (frames // 30 - 4) * 1000
    (work / "power.cfg").write_text(
        """
        buffers: { size_kb: 4096 fill_policy: RING_BUFFER }
        data_sources: { config {
            name: "android.power"
            android_power_config { battery_poll_ms: 500 collect_power_rails: true }
        } }
        duration_ms: """
        + str(sample_ms),
        encoding="ascii",
    )
    log = work / "run.log"
    command = [
        *client,
        "shell", "timeout", "-k", "3", str(frames // 30 + 22),
        folder + "/luma-render",
        "vulkan",
        folder,
        str(frames),
        ("sync-" if sync_each else "queued-" if queued else "") + mode,
    ]
    try:
        adb("push", str(work / "power.cfg"), config)
        with log.open("wb") as stream:
            proc = subprocess.Popen(command, stdout=stream, stderr=subprocess.STDOUT)
            try:
                end = time.monotonic() + 12
                while proc.poll() is None and time.monotonic() < end:
                    match = re.search(rb"ready=\w+ pid=(\d+)", log.read_bytes())
                    if match:
                        break
                    time.sleep(0.1)
                else:
                    raise RuntimeError(
                        "Replay did not start: " + log.read_text(errors="replace")[-400:]
                    )
                pid = int(match[1])
                t0, c0 = usage(pid)
                adb("shell", "perfetto", "--txt", "-c", config, "-o", trace)
                t1, c1 = usage(pid)
                proc.wait(timeout=12)
            finally:
                # The shell command has its own device-side timeout. Bound the
                # lifetime of this ADB client too if Perfetto or a probe fails.
                if proc.poll() is None:
                    proc.kill()
                    proc.wait(timeout=5)
        report = log.read_text(errors="replace")
        print(report.strip(), flush=True)
        if (
            proc.returncode
            or f"replay_frames={frames} " not in report
            or (
                mode.startswith("direct")
                and "mapped=true verified=2 bytes=2359296 mismatch=0" not in report
            )
            or (
                mode.split(":")[0].removeprefix("usb-") in ("present", "fit")
                and f"presented={frames}\n" not in report
            )
            or (mode.startswith("usb") and f"usb_replay_frames={frames} " not in report)
            or t1 - t0 < sample_ms / 1000 - 0.5
        ):
            raise RuntimeError("Incomplete replay")
        timing = validate_pacing(report, frames, sync_each, mode not in ("clean", "peak"), queued)
        adb("pull", trace, str(work / "power.pb"))
        print(
            json.dumps(
                dict(
                    profile=("ptp-" + mode.split(":")[0]) if ":" in mode and not mode.startswith("ptp:") else mode.split(":")[0],
                    cores=round((c1 - c0) / ticks / (t1 - t0), 4),
                    battery_begin_C=before,
                    battery_end_C=temperature(),
                    **timing,
                    **power(work / "power.pb"),
                )
            ),
            flush=True,
        )
    finally:
        adb("shell", "rm", "-f", config, trace)


def run(args, work):
    client = [SDK / "platform-tools/adb", "-s", args.serial]

    def adb(*cmd):
        return subprocess.check_output(
            [*client, *cmd],
            text=True,
            timeout=100,
        ).strip()

    if adb("shell", "getprop ro.product.cpu.abi") != "arm64-v8a":
        raise RuntimeError("Expected an ARM64 Android device")
    if int(adb("shell", "getprop ro.build.version.sdk")) < 34:
        raise RuntimeError("The test DEX uses Android 14 APIs")
    if args.display:
        native_frames.prepare(work)
        bridge = native_frames.surface_library(args.compact)
        jar = compile_dex(work, ["native/gpu/examples/android/NativeDisplay.java"],
                          ["tests/fixtures/DisplayTest.java"])
        files = [jar, bridge, work / "resolve.rgb", work / "frame.jpg", work / "frame.rgba"]
    elif args.gpu:
        native_frames.prepare(work)
        executable = ROOT / "native/gpu/target" / ABI / "release/luma-render"
        files = [
            executable,
            *(
                work / name
                for name in ("resolve.rgb", "frame.jpg", "frame.rgba", "chart.rgba")
            ),
        ]
    else:
        files = build(work, args.source, args.apk, args.packaged)
    directory = "/data/local/tmp/luma-test-" + secrets.token_hex(12)
    with ExitStack() as cleanup:
        adb("shell", "mkdir", directory)
        cleanup.callback(adb, "shell", "rmdir", directory)
        for file in files:
            dest = directory + "/" + file.name
            cleanup.callback(adb, "shell", "rm", "-f", dest)
            adb("push", str(file), dest)
            adb("shell", "chmod", "500" if file.name == "luma-render" else "400", dest)
        if args.display:
            report = adb(
                "shell", f"CLASSPATH={directory}/core.jar",
                "timeout", "-k", "3", "80", "app_process", f"-Djava.library.path={directory}",
                "/system/bin", "dev.luma.monitor.DisplayTest", directory,
            )
            print(report)
            assert "PASS Java Surface" in report
        elif args.packaged:
            apk = directory + "/monitor.apk"
            report = adb(
                "shell", f"CLASSPATH={directory}/core.jar:{apk}",
                "timeout", "-k", "3", "35", "app_process", f"-Djava.library.path={apk}!/lib/arm64-v8a",
                "/system/bin", "dev.luma.monitor.PackagedCore",
            )
            print(report)
            assert "PASS packaged ABI 2" in report
        elif args.power:
            mode = args.power
            if mode == "ptp" or mode.startswith("ptp-"):
                from native_stream import fixture

                stream = cleanup.enter_context(fixture(work, args.iterations, adb))
                mode = stream.replace("ptp:", mode.removeprefix("ptp-") + ":", 1)
            power_test(adb, client, work, directory, mode, args.iterations, args.sync_each, args.queued)
        elif args.surface:
            report = adb("shell", "timeout", "-k", "3", "60", directory + "/luma-render", "vulkan", directory, "0", "surface")
            print(report)
            assert "PASS 10 presented frames" in report and report.count("sample=consumer") == 10
            assert "PASS native player JPEG" in report
        elif args.gpu:
            result = directory + "/graded.rgba"
            cleanup.callback(adb, "shell", "rm", "-f", result)
            print(
                adb(
                    "shell", "timeout", "-k", "3", "90",
                    directory + "/luma-render",
                    "vulkan",
                    directory,
                    str(args.iterations),
                )
            )
            if args.check:
                adb("pull", result, str(work / "graded.rgba"))
                native_frames.check(work, args.check)
        else:
            runtime = (
                "shell",
                f"CLASSPATH={directory}/core.jar",
                f"LD_LIBRARY_PATH={directory}",
                "timeout", "-k", "3", "85", "app_process",
                f"-Djava.library.path={directory}",
            )
            report = adb(*runtime, "/system/bin", "dev.luma.monitor.PixelCoreBench")
            print(report)
            assert "PASS JNI" in report
            if (args.source / "windows/tests/PhotoTransferBenchmark.java").is_file():
                report = adb(
                    *runtime, "-Dluma.requireNative=true", "/system/bin",
                    "dev.luma.monitor.PhotoTransferBenchmark", "24", "3",
                )
                print(report)
                assert "bytes=25165824 " in report and "native=true" in report
            else:
                print("Skipped photo probe, unavailable in this checkout")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--serial", required=True)
    parser.add_argument(
        "--apk", type=Path, help="Test the JNI payload from this locally built APK"
    )
    parser.add_argument(
        "--packaged", action="store_true", help="Load release DEX and ARM64 library directly from --apk"
    )
    parser.add_argument(
        "--source",
        type=Path,
        default=ROOT,
        help="Alternate local checkout for packet A/B",
    )
    parser.add_argument(
        "--gpu", action="store_true", help="Run the independent Vulkan probe instead"
    )
    parser.add_argument(
        "--surface", action="store_true", help="Verify actual RGBA output through a private NDK BufferQueue"
    )
    parser.add_argument(
        "--display", action="store_true", help="Exercise the separate Vulkan bridge with Android Surface objects"
    )
    parser.add_argument("--compact", action="store_true", help="Test the smaller Surface bridge with --display")
    parser.add_argument("--iterations", type=int, default=48)
    cadence = parser.add_mutually_exclusive_group()
    cadence.add_argument("--queued", action="store_true", help="Use two nonblocking live uploads during --power")
    cadence.add_argument("--sync-each", action="store_true", help="Wait for each frame in --power")
    parser.add_argument(
        "--power",
        choices=("clean", "peak", "wave", "copy", "direct", "present", "fit",
                 "ptp", "ptp-direct", "ptp-present", "ptp-fit",
                 "usb", "usb-present", "usb-fit"),
        help="Measure the offscreen pipeline at 30 fps. Use 300 to 1020 frames.",
    )
    parser.add_argument(
        "--check",
        type=Path,
        help="Local Resolve export to compare against the device results",
    )
    options = parser.parse_args()
    if options.compact and not options.display:
        parser.error("--compact requires --display")
    if options.display and (options.gpu or options.apk or options.check or options.surface or options.power):
        parser.error("--display runs separately from the APK and the standalone native probe")
    if options.packaged and (not options.apk or options.gpu or options.check):
        parser.error("--packaged requires a local --apk without --gpu or --check")
    if options.surface and (not options.gpu or options.power or options.check):
        parser.error("--surface requires --gpu without --power or --check")
    if (options.sync_each or options.queued) and not options.power:
        parser.error("--sync-each and --queued require --power")
    if options.queued and options.power in ("copy", "direct", "ptp-direct"):
        parser.error("--queued uses the staging texture path")
    if options.power and (
        not options.gpu
        or options.check
        or not 300 <= options.iterations <= 1020
        or options.iterations % 30
    ):
        parser.error(
            "--power needs --gpu, a whole 10 to 34 seconds at 30 fps and no chart export"
        )
    if not __debug__ or not 0 <= options.iterations <= 1024:
        parser.error("Use assertions and 0 to 1024 iterations")
    with tempfile.TemporaryDirectory(dir=ROOT / "build") as directory:
        run(options, Path(directory))
