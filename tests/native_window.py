"""Win32 minimize/restore using an isolated, off-screen QA HWND and a loopback fixture."""
import argparse
from contextlib import ExitStack
import ctypes as c
from ctypes import wintypes as w
import os
from pathlib import Path
import tempfile

import psutil
from PIL import Image, ImageStat
from native_monitor import EXE, ROOT, start_fixture
from native_studio import run


def window(exe, work):
    # This harness owns one subprocess. Never act on a user's other LUMA instance.
    ids = {p.pid for p in psutil.Process().children()
           if Path(p.exe()).samefile(exe) and Path(p.cwd()).samefile(work)}
    assert len(ids) == 1
    ui = c.WinDLL("user32", use_last_error=True)
    cb = c.WINFUNCTYPE(w.BOOL, w.HWND, w.LPARAM)
    ui.EnumWindows.argtypes = [cb, w.LPARAM]
    ui.GetWindowThreadProcessId.argtypes = [w.HWND, c.POINTER(w.DWORD)]
    ui.GetClassNameW.argtypes = [w.HWND, w.LPWSTR, c.c_int]
    ui.SetWindowPos.argtypes = [w.HWND, w.HWND, c.c_int, c.c_int, c.c_int, c.c_int, w.UINT]
    ui.ShowWindow.argtypes = [w.HWND, c.c_int]
    ui.IsIconic.argtypes = [w.HWND]
    found = []

    @cb
    def visit(h, _):
        pid = w.DWORD()
        ui.GetWindowThreadProcessId(h, c.byref(pid))
        if pid.value in ids:
            label = c.create_unicode_buffer(96)
            ui.GetClassNameW(h, label, len(label))
            if label.value == "Luma.Monitor.Native":
                found.append(h)
        return True

    ui.EnumWindows(visit, 0)
    assert len(found) == 1
    return ui, found[0]


def check(exe, rounds, long_pause):
    work = Path(tempfile.mkdtemp(dir=ROOT / "build", prefix="one-hwnd-"))
    print(work, flush=True)
    steps = [["set", "Log", 1], ["set", "Peak", 1], ["set", "Power", 2],
             ["set", "Scopes", 1], ["connect"], ["wait", "camera"], 400]
    hooks = {}

    def transition(minimize, index):
        ui, h = window(exe, work)
        x = ui.GetSystemMetrics(76) - 3200  # SM_XVIRTUALSCREEN
        # SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER
        if minimize:
            if not index:
                assert ui.SetWindowPos(h, 0, x, 20, 1184, 704, 0x214)
                ui.ShowWindow(h, 8)
            ui.ShowWindow(h, 7)  # SW_SHOWMINNOACTIVE
            assert ui.IsIconic(h)
        else:
            ui.ShowWindow(h, 4)  # SW_SHOWNOACTIVATE
            assert not ui.IsIconic(h)
            width, height = [(1184, 704), (1440, 960), (900, 600)][index % 3]
            assert ui.SetWindowPos(h, 0, x, 20, width, height, 0x214)

    for i in range(rounds):
        pause = 11200 if i == rounds - 1 and long_pause else (130, 760, 1500)[i % 3]
        for label in ("min", "up"):
            name = f"{label}{i}"
            hooks[name] = lambda mini=label == "min", ix=i: transition(mini, ix)
            steps += [["state", name], ["wait", "file:" + name]]
            if label == "min":
                steps += [95, ["state", f"hidden{i}"], pause]
            else:
                steps += [["wait", "visible"], 800, ["state", f"live{i}"],
                          ["capture", f"after{i}"]]
    with ExitStack() as stack:
        states, events = run(exe, work, steps, hooks, size=(1184,704),
                             timeout=40+rounds*6, port=start_fixture(stack))
    print(events[0], flush=True)
    for i in range(rounds):
        before, hidden, live = [states[f"{label}{i}"] for label in ("hidden", "up", "live")]
        with Image.open(work / f"after{i}.jpg") as frame:
            x, y = frame.width // 4, frame.height // 4
            sigma = ImageStat.Stat(frame.crop((x,y,x*3,y*3)).convert("L")).stddev[0]
        print(i, live["bounds"], "hidden", hidden["present"]-before["present"],
              "new", live["present"]-hidden["present"], "SD", round(sigma,2),
              "link", live["camera"], live["warning"], flush=True)
        assert hidden["present"] == before["present"], "Drawing while minimized"
        assert live["camera"] and not live["waiting"] and not live["warning"]
        assert live["present"] - hidden["present"] >= 5 and sigma > 15


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--exe", type=Path, default=EXE)
    parser.add_argument("--rounds", type=int, default=5)
    parser.add_argument("--quick", action="store_true")
    parser.add_argument("--gpu", choices=["dx12", "vulkan"])
    args = parser.parse_args()
    if not __debug__ or not 1 <= args.rounds <= 100:
        parser.error("Use assertions and 1 to 100 cycles")
    if args.gpu:
        os.environ["LUMA_GPU"] = args.gpu
    c.WinDLL("user32").SetProcessDPIAware()
    check(args.exe.resolve(strict=True), args.rounds, not args.quick)
