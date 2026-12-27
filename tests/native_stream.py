"""Replay PTP/IP through the actual Rust transport and renderer. Local fixture only."""

import argparse
import socketserver
import subprocess
import tempfile
import threading
from contextlib import contextmanager
from io import BytesIO
from pathlib import Path
from struct import pack
from unittest.mock import patch

from PIL import Image

import mock_sony
import native_frames

ROOT = Path(__file__).resolve().parents[1]


@contextmanager
def fixture(folder, frames, adb=None, *, stale=False, frozen=False):
    """Expose one synthetic camera on an ephemeral loopback port, never the LAN."""
    jpeg = (folder / "frame.jpg").read_bytes()
    assert jpeg[:2] == b"\xff\xd8"
    # Different pixels during warmup detect a frozen decoder even when its
    # incoming JPEG sequence numbers are correct. Leave measured frames unchanged.
    with Image.new("RGB", (1024, 576), (3, 241, 53)) as image, BytesIO() as data:
        image.save(data, "JPEG")
        warmup = data.getvalue()
    tails = [img[2:] + b"focus\xff\xd9" for img in (warmup, jpeg)]
    headers = [pack("<IIII", 16, len(img) + 8, 0, 0) for img in (warmup, jpeg)]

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
                active = int(index >= 4 and not frozen)
                return 0x2001, headers[active] + marker + tails[active]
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


def validate_pacing(report, frames, sync_each, wave=True, queued=False):
    """Report actual cadence separately from late submissions. Wall time includes waits."""
    import re

    pacing = re.search(r"replay_frames=(\d+) late=(\d+) elapsed_s=(\d+\.\d+)", report)
    if not pacing or int(pacing[1]) != frames or int(pacing[2]) > frames or float(pacing[3]) <= 0:
        raise RuntimeError("Invalid replay timing summary")
    sample = "all" if sync_each else "second"
    n = frames if sync_each else frames // 2
    if queued:
        sample, n = "queued", 0
        if f"submitted={frames}\n" not in report:
            raise RuntimeError("Incomplete queued frame submission")
    if f"sample={sample} measurements={n} " not in report:
        raise RuntimeError("Missing or incomplete GPU measurements")
    if sync_each and wave:
        updates = (frames + 3) // 6  # identifiers start after four warmup frames
        if updates and f"wave_frames={updates} " not in report:
            raise RuntimeError("Missing completion metrics for waveform frames")
    elapsed = float(pacing[3])
    fps = frames / elapsed
    return dict(
        fps=round(fps, 3), late=int(pacing[2]), elapsed_s=elapsed, sample=sample,
        comparable_30fps=abs(fps - 30) <= 0.3,
    )


def desktop(folder, backend, frames, direct, surface=None, sync_each=False, queued=False):
    native_frames.prepare(folder)
    exe = ROOT / "native/gpu/target/release/luma-render.exe"
    for stale, frozen in ((False, False), (True, False), (False, True)):
        count = 6 if frozen else frames
        with fixture(folder, count, stale=stale, frozen=frozen) as mode:
            if direct:
                mode = mode.replace("ptp:", "direct:", 1)
            elif surface:
                mode = mode.replace("ptp:", surface + ":", 1)
            if sync_each:
                mode = "sync-" + mode
            if queued:
                mode = "queued-" + mode
            result = subprocess.run(
                [exe, backend, folder, str(count), mode],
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
            elif frozen:
                error = "mapped JPEG changed channel values" if direct else "JPEG staging changed frame bytes"
                assert result.returncode and error in result.stdout, result.stdout
                print("PASS frozen pixels detected")
            else:
                print(result.stdout.strip())
                result.check_returncode()
                assert f"ptp_frames={frames} " in result.stdout
                print(validate_pacing(result.stdout, frames, sync_each, queued=queued))
                if surface:
                    assert f"presented={frames}\n" in result.stdout
                if direct:
                    assert "mapped=true verified=2 bytes=2359296 mismatch=0" in result.stdout


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("backend", choices=("dx12", "vulkan"))
    parser.add_argument("--iterations", type=int, default=120)
    cadence = parser.add_mutually_exclusive_group()
    cadence.add_argument("--queued", action="store_true", help="Recycle two uploads without a blocking GPU wait")
    cadence.add_argument("--sync-each", action="store_true", help="Wait for completion on every frame")
    target = parser.add_mutually_exclusive_group()
    target.add_argument(
        "--surface", choices=("present", "fit"),
        help="Send to a hidden native window at camera or laptop resolution",
    )
    target.add_argument(
        "--direct", action="store_true",
        help="Decode into GPU-visible buffers on an integrated GPU",
    )
    args = parser.parse_args()
    if args.queued and args.direct:
        parser.error("--queued uses staging textures and cannot be combined with --direct")
    if not __debug__ or not 4 <= args.iterations <= 1024 or args.iterations % 2:
        parser.error("Use assertions and an even number of frames in [4, 1024]")
    with tempfile.TemporaryDirectory(dir=ROOT / "build") as directory:
        desktop(Path(directory), args.backend, args.iterations, args.direct, args.surface, args.sync_each, args.queued)
