"""Local PTP/IP fixture. Use --bind 192.168.x.y for a LAN test or 10.0.2.2 from the emulator with the default bind."""
import argparse
import ipaddress
from pathlib import Path
import select
import socketserver
from struct import pack, unpack, unpack_from, error as StructError
import time


PORT = 15740
TYPES = {1: "b", 2: "B", 3: "h", 4: "H", 6: "I"}
CONTROLS = (0xD2C1, 0xD2C2, 0xD2C8, 0xD2D1, 0xD2DD, 0xD2E4, 0xD2E5)
# Synthetic values for testing the UI, not a capability list for a physical camera.
PROPS = {
    0x500E: (6, 0x78053, (1, 0x78050, 0x78051, 0x78052, 0x78053)),
    0x5007: (4, 400, (350, 400, 450, 500, 560, 630, 710, 800)),
    0xD20D: (6, 0x10000 + 50, tuple(0x10000 + n for n in (25, 30, 50, 60, 100, 125, 250))),
    0xD21E: (6, 400, (0xffffff, 100, 200, 400, 800, 1600, 3200, 6400)),
    0x5010: (3, 0, (-1000, -667, -333, 0, 333, 667, 1000)),
    0x5005: (4, 2, (2, 4, 6, 0x8010, 0x8012)),
    0xD20F: (4, 5600, (3200, 4500, 5000, 5600, 6500)),
    0x500A: (4, 0x8004, (1, 2, 0x8004)),
    0xD22C: (4, 1, (1, 2, 3, 0x101, 0x102, 0x103)),
    0xD26A: (2, 2, (1, 2)),
    0xD283: (2, 3, (1, 3, 4)),
    0xD218: (1, 84, ()),
    0xD21D: (2, 0, ()),
    0xD221: (2, 1, ()),
    0xD222: (4, 0x10, ()),
    0xD249: (6, 742, ()),
    0xD24A: (6, 3640, ()),
    0xD251: (2, 0, ()),
    0xD25C: (6, 100, ()),
    0xD284: (2, 1, ()),
    0xD285: (2, 0, ()),
}


def local_ipv4(text):
    ip = ipaddress.IPv4Address(text)
    if str(ip) == "127.0.0.1" or any(ip in ipaddress.ip_network(cidr) for cidr in
                                    ("10.0.0.0/8", "172.16.0.0/12", "192.168.0.0/16")):
        return str(ip)  # bind() additionally requires a local interface.
    raise argparse.ArgumentTypeError("Use 127.0.0.1 or a local RFC 1918 IPv4 address")


def array16(items):
    return pack("<I" + "H" * len(items), len(items), *items)


def string(value):
    return bytes([len(value) + 1]) + (value + "\0").encode("utf-16le")


def device_info():
    ops = (0x1001, 0x1002, 0x1003, 0x1009, 0x9201, 0x9202, 0x9205, 0x9207, 0x9209)
    return (pack("<HIH", 100, 17, 100) + string("Sony") + pack("<H", 0) +
            array16(ops) + array16(()) + array16(PROPS) + array16(()) + array16((0x3801,)) +
            string("Sony Corporation") + string("ZV-E10") + string("2.03 MOCK") + string("SIMULATOR"))


def properties(values):
    packet = bytearray(pack("<Q", len(PROPS)))
    for code, (kind, default, choices) in PROPS.items():
        fmt = TYPES[kind]
        packet.extend(pack("<HHBB" + fmt * 2 + "B", code, kind, bool(choices), 1,
                           default, values[code], 2 if choices else 0))
        if choices:
            packet.extend(pack("<H" + fmt * len(choices), len(choices), *choices) * 2)
    return packet


class Camera:
    def __init__(self):
        self.values = {code: item[1] for code, item in PROPS.items()}
        self.steps = iter(((0x1002, 1), (0x9201, 1), (0x9201, 2), (0x9202, 300), (0x9201, 3)))
        self.expected = next(self.steps)

    def call(self, op, key, payload, frame):
        if op == 0x1001:
            return 0x2001, device_info()
        if op == 0x1003:
            return 0x2001, b""
        if self.expected:
            if self.expected != (op, key):
                return 0x2003, b""
            self.expected = next(self.steps, None)
            if op == 0x9202:
                return 0x2001, pack("<H", 300) + array16(PROPS) + array16(CONTROLS)
            return 0x2001, bytes(8) if op == 0x9201 else b""
        if op == 0x9209:
            return 0x2001, properties(self.values)
        if op == 0x1009 and key == 0xffffc002:
            time.sleep(0.04)
            return 0x2001, frame
        if op == 0x9205 and key in PROPS:
            kind, _, choices = PROPS[key]
            value, = unpack("<" + TYPES[kind], payload)
            if value not in choices:
                return 0x201c, b""
            self.values[key] = value
        elif op == 0x9207 and key in CONTROLS:
            value, = unpack("<I" if key == 0xd2e4 else "<h", payload)
            if key == 0xd2c8:
                if value not in (1, 2):
                    return 0x201c, b""
                self.values[0xd21d] = value - 1
            elif key == 0xd2c2 and value == 2:
                self.values[0xd249] = max(0, self.values[0xd249] - 1)
            elif key == 0xd2dd:
                self.values[0xd25c] = max(100, min(400, self.values[0xd25c] + value * 10))
            elif key in (0xd2e4, 0xd2e5):
                self.values[0xd285] = int(key == 0xd2e4)
        else:
            return 0x2005, b""
        return 0x2001, b""


class Handler(socketserver.StreamRequestHandler):
    disable_nagle_algorithm = True

    def receive(self, expected=None):
        length, kind = unpack("<II", self.rfile.read(8))
        if not 8 <= length <= 8192 or (expected is not None and kind != expected):
            raise ValueError("Bad packet")
        payload = self.rfile.read(length - 8)
        if len(payload) != length - 8:
            raise EOFError
        return kind, payload

    def send(self, kind, data=b""):
        self.wfile.write(pack("<II", len(data) + 8, kind) + data)

    def handle(self):
        try:
            self.connection.settimeout(30)
            kind, body = self.receive()
            if kind == 3 and body == pack("<I", 1):
                self.send(4)
                # This channel can remain quiet throughout a healthy session.
                # Probe it independently of command traffic and exit on EOF.
                while True:
                    if not select.select([self.connection], [], [], 25)[0]:
                        self.send(13)
                        self.receive(14)
                    elif self.receive()[0] == 13:
                        self.send(14)
            if kind != 1 or len(body) < 22:
                return
            self.send(2, pack("<I", 1) + bytes(16) + "ZV-E10\0".encode("utf-16le") + pack("<I", 0x10000))
            camera = Camera()
            while True:
                _, request = self.receive(6)
                phase, op, tid = unpack_from("<IHI", request)
                key = unpack_from("<I", request, 10)[0] if len(request) >= 14 else None
                payload = b""
                if phase == 2:
                    start_id, size = unpack("<IQ", self.receive(9)[1])
                    data = self.receive(12)[1]
                    if start_id != tid or data[:4] != pack("<I", tid) or size != len(data) - 4:
                        return
                    payload = data[4:]
                response, data = camera.call(op, key, payload, self.server.frame)
                if data:
                    self.send(9, pack("<IQ", tid, len(data)))
                    self.send(12, pack("<I", tid) + data)
                self.send(7, pack("<HI", response, tid))
                if op == 0x1003:
                    return
        except (OSError, EOFError, ValueError, StructError):
            return


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bind", type=local_ipv4, default="127.0.0.1")
    args = parser.parse_args()
    image = (Path(__file__).resolve().parents[1] / "web" / "teton.jpg").read_bytes()
    assert image[:2] == b"\xff\xd8" and image[-2:] == b"\xff\xd9"
    with socketserver.ThreadingTCPServer((args.bind, PORT), Handler) as server:
        server.daemon_threads = True
        server.frame = pack("<IIII", 16, len(image), 0, 0) + image
        print(f"Simulated ZV-E10 on {args.bind}:{PORT} (PTP/IP only)", flush=True)
        try:
            server.serve_forever()
        except KeyboardInterrupt:
            pass
