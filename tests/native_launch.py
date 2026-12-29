"""Smoke-test just the release process in its default, offline demo scene."""
import argparse
import ctypes as c
from ctypes import wintypes as w
from pathlib import Path
import subprocess
import time

from packages import ROOT, NAME


def check_restore(ui, proc, hwnd):
    """Minimize the real release window and compare only its own client pixels."""
    import hashlib
    import psutil

    app = psutil.Process(proc.pid)
    gdi = c.WinDLL("gdi32", use_last_error=True)
    ui.ShowWindow.argtypes = [w.HWND, c.c_int]
    ui.SetWindowPos.argtypes = [w.HWND, w.HWND, c.c_int, c.c_int, c.c_int, c.c_int, w.UINT]
    ui.IsIconic.argtypes = [w.HWND]
    ui.GetClientRect.argtypes = [w.HWND, c.POINTER(w.RECT)]
    ui.GetDC.argtypes = [w.HWND]
    ui.GetDC.restype = w.HDC
    ui.ReleaseDC.argtypes = [w.HWND, w.HDC]
    ui.PrintWindow.argtypes = [w.HWND, w.HDC, w.UINT]
    gdi.CreateCompatibleDC.argtypes = [w.HDC]
    gdi.CreateCompatibleDC.restype = w.HDC
    gdi.CreateCompatibleBitmap.argtypes = [w.HDC, c.c_int, c.c_int]
    gdi.CreateCompatibleBitmap.restype = w.HBITMAP
    gdi.SelectObject.argtypes = [w.HDC, w.HGDIOBJ]
    gdi.SelectObject.restype = w.HGDIOBJ
    gdi.GetPixel.argtypes = [w.HDC, c.c_int, c.c_int]
    gdi.DeleteObject.argtypes = [w.HGDIOBJ]
    gdi.DeleteDC.argtypes = [w.HDC]

    def owned():
        pid = w.DWORD()
        ui.GetWindowThreadProcessId(hwnd, c.byref(pid))
        assert proc.poll() is None and pid.value == proc.pid
        return hwnd

    def sample():
        rect = w.RECT()
        assert ui.GetClientRect(owned(), c.byref(rect))
        x, y = rect.right, rect.bottom
        assert x > 800 and y > 500 and not ui.IsIconic(hwnd)
        source = ui.GetDC(hwnd)
        dc = gdi.CreateCompatibleDC(source)
        bitmap = gdi.CreateCompatibleBitmap(source, x, y)
        original = gdi.SelectObject(dc, bitmap)
        try:
            assert source and dc and bitmap and original
            assert ui.PrintWindow(owned(), dc, 3)  # client only, render full content
            pixels = tuple(gdi.GetPixel(dc, x * i // 64, y * j // 36)
                           for j in range(9, 27) for i in range(16, 48))
            assert -1 not in pixels
            return x, y, pixels
        finally:
            gdi.SelectObject(dc, original)
            gdi.DeleteObject(bitmap)
            gdi.DeleteDC(dc)
            ui.ReleaseDC(hwnd, source)

    def wait_for_frame(expected=None):
        start = time.monotonic()
        while True:
            time.sleep(.08)
            frame = sample()
            if len(set(frame[2])) > 32 and (expected is None or expected == frame):
                return frame
            if time.monotonic() - start > 3:
                raise RuntimeError(f"No matching client image: {frame[:2]}, {len(set(frame[2]))} colors")

    # Show below other windows. Never activate or type into the desktop.
    assert ui.SetWindowPos(owned(), 1, 0, 0, 1440, 960, 0x252)  # BOTTOM, NOMOVE, NOACTIVATE, SHOW
    before = wait_for_frame()
    ui.ShowWindow(owned(), 7)  # SW_SHOWMINNOACTIVE
    assert ui.IsIconic(hwnd)
    time.sleep(.2)
    start = app.cpu_times()
    time.sleep(.6)
    end = app.cpu_times()
    assert ui.IsIconic(owned())
    ui.ShowWindow(hwnd, 4)  # SW_SHOWNOACTIVATE
    assert not ui.IsIconic(hwnd)
    wait_for_frame(before)
    digest = hashlib.sha256(b"".join(v.to_bytes(4, "little") for v in before[2])).hexdigest()[:16]
    print("PASS restored", before[:2], len(before[2]), "matching samples", digest,
          "minimized CPU ms in 600 ms", round((end.user + end.system - start.user - start.system) * 1000))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--release", type=Path, default=ROOT / "release/1.0.0")
    parser.add_argument("--restore", action="store_true", help="Check real window pixels before and after restoring")
    args = parser.parse_args()
    if not __debug__:
        parser.error("Enable Python assertions")
    exe = (args.release / NAME / (NAME + ".exe")).resolve(strict=True)
    data = exe.read_bytes()
    if b"probe.json" in data or "LUMA Monitor Native".encode("utf-16le") not in data:
        parser.error("Pass a Native release folder")
    del data

    ui = c.WinDLL("user32", use_last_error=True)
    api = c.WinDLL("kernel32", use_last_error=True)
    callback = c.WINFUNCTYPE(w.BOOL, w.HWND, w.LPARAM)
    ui.EnumWindows.argtypes = [callback, w.LPARAM]
    ui.GetWindowThreadProcessId.argtypes = [w.HWND, c.POINTER(w.DWORD)]
    ui.GetClassNameW.argtypes = [w.HWND, w.LPWSTR, c.c_int]
    ui.PostMessageW.argtypes = [w.HWND, w.UINT, w.WPARAM, w.LPARAM]
    api.K32EnumProcessModules.argtypes = [w.HANDLE, c.POINTER(w.HMODULE), w.DWORD, c.POINTER(w.DWORD)]
    api.K32GetModuleBaseNameW.argtypes = [w.HANDLE, w.HMODULE, w.LPWSTR, w.DWORD]
    info = subprocess.STARTUPINFO()
    info.dwFlags = subprocess.STARTF_USESHOWWINDOW
    info.wShowWindow = subprocess.SW_HIDE
    proc = subprocess.Popen([exe], cwd=exe.parent, startupinfo=info)
    start = time.monotonic()
    windows = []

    @callback
    def collect(hwnd, _):
        pid = w.DWORD()
        ui.GetWindowThreadProcessId(hwnd, c.byref(pid))
        if pid.value == proc.pid:
            name = c.create_unicode_buffer(128)
            ui.GetClassNameW(hwnd, name, len(name))
            windows.append((hwnd, name.value))
        return True

    def modules():
        handles = (w.HMODULE*1024)()
        n = w.DWORD()
        if not api.K32EnumProcessModules(int(proc._handle), handles, c.sizeof(handles), c.byref(n)):
            return set()
        result = set()
        for module in handles[:n.value//c.sizeof(w.HMODULE)]:
            name = c.create_unicode_buffer(256)
            if api.K32GetModuleBaseNameW(int(proc._handle),module,name,len(name)):
                result.add(name.value.lower())
        return result

    try:
        while time.monotonic()-start < 15 and proc.poll() is None:
            windows.clear()
            ui.EnumWindows(collect,0)
            own = [h for h, cls in windows if cls == "Luma.Monitor.Native"]
            if len(own)==1 and modules() & {"vulkan-1.dll","d3d12.dll"}:
                break
            time.sleep(.04)
        else:
            raise RuntimeError(f"No native demo window or graphics backend, code={proc.poll()}")
        ready = time.monotonic()-start
        time.sleep(1.5)
        if args.restore:
            check_restore(ui, proc, own[0])
        loaded = modules()
        assert proc.poll() is None
        assert not loaded.intersection({"jvm.dll","java.dll","webview2loader.dll"})
        windows.clear()
        ui.EnumWindows(collect,0)
        assert not any(cls == "#32770" for _,cls in windows), "Unexpected dialog"
        assert (own[0], "Luma.Monitor.Native") in windows
        assert ui.PostMessageW(own[0], 0x10, 0, 0)  # WM_CLOSE, only to the spawned process.
        assert proc.wait(timeout=12) == 0
        print("PASS Windows release, native window and GPU library, clean shutdown",
              round(ready*1000), "ms to window and library")
    finally:
        if proc.poll() is None:
            proc.terminate()
            proc.wait(timeout=6)


if __name__ == "__main__":
    main()
