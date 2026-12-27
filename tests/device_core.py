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


def build(work, source, apk):
    tools = SDK / "build-tools/35.0.0"
    android = SDK / "platforms/android-35/android.jar"
    classes = work / "classes"
    classes.mkdir()
    tests = [
        "tests/dev/luma/monitor/WifiTest.java",
        "android/tests/WifiPreviewTest.java",
        "android/tests/PacketBenchmark.java",
        "windows/tests/PhotoTransferBenchmark.java",
        "tests/fixtures/PixelCoreBench.java",
    ]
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
            *sorted((source / "shared").rglob("*.java")),
            *tests,
        ],
        cwd=ROOT,
        check=True,
    )
    jar = work / "core.jar"
    compiled = work / "classes.jar"
    subprocess.run(
        ["jar", "--create", "--file", compiled, "-C", classes, "."], check=True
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
    if apk:
        library = work / "libluma_core.so"
        with ZipFile(apk) as data:
            library.write_bytes(data.read("lib/arm64-v8a/libluma_core.so"))
    else:
        library = ROOT / "build/native/jniLibs/arm64-v8a/libluma_core.so"
    if not library.is_file():
        raise FileNotFoundError("Run native/build.ps1 first")
    return [jar, library]


def run(args, work):
    def adb(*cmd):
        return subprocess.check_output(
            [SDK / "platform-tools/adb", "-s", args.serial, *cmd],
            text=True,
            timeout=100,
        ).strip()

    if adb("shell", "getprop ro.product.cpu.abi") != "arm64-v8a":
        raise RuntimeError("Expected an ARM64 Android device")
    if int(adb("shell", "getprop ro.build.version.sdk")) < 34:
        raise RuntimeError("The test DEX uses Android 14 APIs")
    if args.gpu:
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
        files = build(work, args.source, args.apk)
    directory = "/data/local/tmp/luma-test-" + secrets.token_hex(12)
    with ExitStack() as cleanup:
        adb("shell", "mkdir", directory)
        cleanup.callback(adb, "shell", "rmdir", directory)
        for file in files:
            dest = directory + "/" + file.name
            cleanup.callback(adb, "shell", "rm", "-f", dest)
            adb("push", str(file), dest)
            adb("shell", "chmod", "500" if file.name == "luma-render" else "400", dest)
        if args.gpu:
            result = directory + "/graded.rgba"
            cleanup.callback(adb, "shell", "rm", "-f", result)
            print(
                adb(
                    "shell",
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
            report = adb(
                "shell",
                f"CLASSPATH={directory}/core.jar",
                f"LD_LIBRARY_PATH={directory}",
                "app_process",
                f"-Djava.library.path={directory}",
                "/system/bin",
                "dev.luma.monitor.PixelCoreBench",
            )
            print(report)
            assert "PASS JNI" in report


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--serial", required=True)
    parser.add_argument(
        "--apk", type=Path, help="Test the JNI payload from this locally built APK"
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
    parser.add_argument("--iterations", type=int, default=48)
    parser.add_argument(
        "--check",
        type=Path,
        help="Local Resolve export to compare against the device results",
    )
    options = parser.parse_args()
    if not __debug__ or not 0 <= options.iterations <= 1024:
        parser.error("Use assertions and 0 to 1024 iterations")
    with tempfile.TemporaryDirectory(dir=ROOT / "build") as directory:
        run(options, Path(directory))
