"""Same simulated Sony, separate processes. Compares camera APIs only, without decode/render."""
import argparse
import json
import os
from pathlib import Path
import socketserver
from statistics import median
from struct import pack
import subprocess
import sys
import threading

import psutil

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / "tests"))
import mock_sony

APP = ROOT / "release/0.6.0-preview.7/LUMA Monitor/app"
CRATE = ROOT / "native/sony"
BUILD = ROOT / "build/sony-compare"
RAW = b"II*\x00" + b"\x5a" * ((24 << 20) - 4)
JPG = (ROOT / "web/teton.jpg").read_bytes()
FRAME = pack("<IIII", 16, 98304, 0, 0) + b"\xff\xd8\xff" + bytes(98304 - 5) + b"\xff\xd9"
mock_sony.PROPS[0xD215] = (4, 0x8000, ())
mock_sony.PROPS[0xD222] = (4, 17, ())


class Camera(mock_sony.Camera):
    def __init__(self):
        super().__init__()
        self.pending = []

    def call(self, op, key, payload, frame):
        if op == 0x1009 and key == 0xFFFFC002:
            return 0x2001, frame  # Remove mock_sony's artificial 40 ms frame delay for both clients.
        if op == 0x9207 and key == 0xD2C2 and payload == b"\x02\x00":
            self.pending.extend([("DSC01234.ARW", RAW), ("DSC01234.JPG", JPG)])
        self.values[0xD215] = 0x8000 + len(self.pending)
        if key == 0xFFFFC001 and self.pending:
            name, data = self.pending[0]
            if op == 0x1008:
                return 0x2001, bytes(8) + pack("<I", len(data)) + bytes(40) + mock_sony.string(name)
            if op == 0x1009:
                return 0x2001, self.pending.pop(0)[1]
        return super().call(op, key, payload, frame)


def clients():
    BUILD.mkdir(parents=True, exist_ok=True)
    for mode in ("usb", "bare"):
        payload = JPG
        if mode == "usb":
            payload = pack("<IIII", 128, len(JPG), 128 + len(JPG), 256) + bytes(112) + JPG + bytes(256)
        wire = pack("<IHHI", 12 + len(payload), 2, 0x1009, 0) + payload + pack("<IHHI", 12, 3, 0x2001, 0)
        (BUILD / (mode + ".bin")).write_bytes(wire)
    jar = APP / "monitor.jar"
    if not jar.is_file() or not (APP / "luma_core.dll").is_file():
        raise FileNotFoundError("Restore the Preview 7 package for A/B measurement")
    subprocess.run(["javac", "--release", "17", "-encoding", "UTF-8", "-d", BUILD,
                    "-cp", jar, CRATE / "tests/Preview7.java",
                    ROOT / "android/src/main/java/dev/luma/monitor/UsbPtp.java"], cwd=ROOT, check=True)
    java = ["java", f"-Djava.library.path={APP}", "-cp", os.pathsep.join(map(str, (BUILD, jar))),
            "dev.luma.monitor.Preview7"]
    cargo = subprocess.run(["cargo", "test", "--manifest-path", CRATE / "Cargo.toml", "--locked",
                            "--release", "--lib", "--no-run", "--message-format=json"],
                           cwd=ROOT, check=True, stdout=subprocess.PIPE, text=True)
    executable, = [item["executable"] for item in map(json.loads, cargo.stdout.splitlines())
                   if item.get("executable") and item["target"]["name"] == "luma_sony"]
    return {"preview7": java, "native": [executable, "--exact", "benchmark::compare_preview7",
                                          "--ignored", "--nocapture"]}


def measure(command, port):
    result = {}
    env = dict(os.environ, LUMA_SONY_PORT=str(port))
    with subprocess.Popen(command, cwd=ROOT, env=env, text=True, stdin=subprocess.PIPE,
                          stdout=subprocess.PIPE) as client:
        monitor = psutil.Process(client.pid)
        timer = threading.Timer(45, client.kill)
        timer.start()
        try:
            for line in client.stdout:
                if line.startswith("TIME "):
                    _, name, p50, p95 = line.split()
                    result[name + "_us"] = round(int(p50) / 1000, 1)
                    if int(p95):
                        result[name + "_p95_us"] = round(int(p95) / 1000, 1)
                if line.startswith("SYNC "):
                    _, phase = line.split()
                    times = monitor.cpu_times()
                    cpu = times.user + times.system
                    info = monitor.memory_info()
                    if phase == "ready":
                        start = cpu
                    elif phase == "preview":
                        result["preview_cpu_ms"] = round((cpu - start) * 1000, 1)
                        result["preview_rss_mib"] = round(info.rss / 2**20, 1)
                    elif phase == "done":
                        result["peak_rss_mib"] = round(info.peak_wset / 2**20, 1)
                    client.stdin.write("go\n")
                    client.stdin.flush()
            if client.wait() or not {"peak_rss_mib", "usb_us", "bare_us"}.issubset(result):
                raise RuntimeError(f"Comparison failed for {command[0]}")
        finally:
            timer.cancel()
    return result


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--rounds", type=int, default=5, choices=range(1, 21))
    args = parser.parse_args()
    binaries = clients()
    runs = {k: [] for k in binaries}
    mock_sony.Camera = Camera
    with socketserver.ThreadingTCPServer(("127.0.0.1", 0), mock_sony.Handler) as server:
        server.daemon_threads = True
        server.frame = FRAME
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            for turn in range(args.rounds):
                for name in (binaries if turn % 2 == 0 else reversed(binaries)):
                    result = measure(binaries[name], server.server_address[1])
                    runs[name].append(result)
                    print(turn + 1, name, result, flush=True)
        finally:
            server.shutdown()
            thread.join()
    (BUILD / "runs.json").write_text(json.dumps(runs, indent=2), encoding="utf-8")
    for name, rows in runs.items():
        print("median", name, {key: median(r[key] for r in rows) for key in rows[0]})
