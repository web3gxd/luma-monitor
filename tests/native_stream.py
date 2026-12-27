"""Replay PTP/IP through the actual Rust transport and renderer. Local fixture only."""

import argparse
import socketserver
import subprocess
import tempfile
import threading
from contextlib import contextmanager
from pathlib import Path
from struct import pack
from unittest.mock import patch

import mock_sony
import native_frames

ROOT = Path(__file__).resolve().parents[1]


@contextmanager
def fixture(folder, frames, adb=None, *, stale=False):
    """Expose one synthetic camera on an ephemeral loopback port, never the LAN."""
    jpeg = (folder / "frame.jpg").read_bytes()
    assert jpeg[:2] == b"\xff\xd8"
    header = pack("<IIII", 16, len(jpeg) + 8, 0, 0)
    tail = jpeg[2:] + b"focus\xff\xd9"

    class Camera(mock_sony.Camera):
        sent = opened = closed = controls = 0

        def call(self, op, key, payload, frame):
            if op == 0x1002:
                Camera.opened += 1
            if op == 0x1003:
                Camera.closed += 1
            if payload or op not in (
                0x1001,
                0x1002,
                0x1003,
                0x9201,
                0x9202,
                0x9209,
                0x1009,
            ):
                Camera.controls += 1
                return 0x2005, b""
            if op == 0x1009 and key == 0xFFFFC002 and self.expected is None:
                index = Camera.sent
                Camera.sent += 1
                if stale and index == 6:
                    index -= 1
                marker = pack(">HHHI", 0xFFD8, 0xFFFE, 6, index)
                return 0x2001, header + marker + tail
            return super().call(op, key, payload, frame)

    with (
        patch.object(mock_sony, "Camera", Camera),
        socketserver.ThreadingTCPServer(("127.0.0.1", 0), mock_sony.Handler) as server,
    ):
        server.daemon_threads = True
        server.frame = b""
        thread = threading.Thread(
            target=server.serve_forever, args=(0.05,), daemon=True
        )
        thread.start()
        local = server.server_address[1]
        remote = None
        try:
            if adb is not None:
                remote = int(adb("reverse", "--no-rebind", "tcp:0", f"tcp:{local}"))
                assert 0 < remote <= 65535
            yield f"ptp:{remote or local}"
        finally:
            server.shutdown()
            thread.join()
            if remote is not None:
                # An ADB restart can discard this mapping and reuse its port.
                # Remove only the two endpoints allocated for this fixture.
                pair = [f"tcp:{remote}", f"tcp:{local}"]
                mappings = adb("reverse", "--list").splitlines()
                if any(line.split()[-2:] == pair for line in mappings):
                    adb("reverse", "--remove", pair[0])
    assert Camera.opened == 1 and Camera.controls == 0
    if stale:
        assert Camera.sent == 7
    else:
        assert Camera.sent == frames + 4 and Camera.closed == 1
    print(f"PASS {Camera.sent} PTP/IP previews, one session, no camera controls")


def desktop(folder, backend, frames, direct):
    native_frames.prepare(folder)
    exe = ROOT / "native/gpu/target/release/luma-render.exe"
    for stale in (False, True):
        with fixture(folder, frames, stale=stale) as mode:
            if direct:
                mode = mode.replace("ptp:", "direct:", 1)
            result = subprocess.run(
                [exe, backend, folder, str(frames), mode],
                check=False,
                stdout=subprocess.PIPE,
                stderr=subprocess.STDOUT,
                timeout=90,
                text=True,
                errors="replace",
            )
            if stale:
                assert (
                    result.returncode and "unexpected preview sequence" in result.stdout
                ), result.stdout
                print("PASS stale preview detected")
            else:
                print(result.stdout.strip())
                result.check_returncode()
                assert f"ptp_frames={frames} " in result.stdout
                if direct:
                    assert "mapped=true verified=2 bytes=2359296 mismatch=0" in result.stdout


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("backend", choices=("dx12", "vulkan"))
    parser.add_argument("--iterations", type=int, default=120)
    parser.add_argument(
        "--direct", action="store_true",
        help="Decode into GPU-visible buffers on an integrated GPU",
    )
    args = parser.parse_args()
    if not __debug__ or not 4 <= args.iterations <= 1024 or args.iterations % 2:
        parser.error("Use assertions and an even number of frames in [4, 1024]")
    with tempfile.TemporaryDirectory(dir=ROOT / "build") as directory:
        desktop(Path(directory), args.backend, args.iterations, args.direct)
