"""Smoke-test just the release process in its default, offline demo scene."""
import argparse
import ctypes as c
from ctypes import wintypes as w
from pathlib import Path
import subprocess
import time

from packages import ROOT, NAME


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--release", type=Path, default=ROOT / "release/1.0.0")
    args = parser.parse_args()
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
