"""Compare the actual 8-bit CPU and WebGL preview with the independent Resolve chart patches."""

import argparse
import base64
import hashlib
from pathlib import Path

import numpy as np
from playwright.sync_api import sync_playwright

from resolve_chart import controls, grid, read_chart
from web_smoke import static_site


def inputs():
    # Identical samples to the checks in resolve_chart.target, without the 4K scratch image.
    gray, pivot, colors = controls()
    values = np.vstack((np.repeat(np.r_[gray, pivot][:, None], 3, axis=1), colors.reshape(-1, 3)))
    return np.rint(values.astype(np.float32) * 65535) / 65535


def reference(path):
    image = read_chart(path)
    checks = (
        np.vstack((image[1865, 1920:], image[1970, 1920:], image[2035:2145:20, 1930::20].reshape(-1, 3)))
        / 257
    )
    packed = np.rint(grid(image) * 255).astype(np.uint8)
    return checks, hashlib.sha256(packed.tobytes()).hexdigest()


def probe():
    rgba = np.full((4416, 4), 255, dtype=np.uint8)
    rgba[:, :3] = np.rint(inputs() * 255)
    data = base64.b64encode(rgba.tobytes()).decode("ascii")
    return """(async()=>{
        const w=192,h=23,frame=makeCanvas(w,h);
        const data=Uint8ClampedArray.from(atob('DATA'), c=>c.charCodeAt(0));
        frame.getContext('2d').putImageData(new ImageData(data,w,h),0,0);
        const digest=await crypto.subtle.digest('SHA-256',resolveBytes());
        resetView();
        Object.assign(opt,{log:true,curve:'resolve',peak:false,limits:false,zebra:false,false:false,
            key:false,flip:false,lut:false,overlay:false});
        feed(frame,w,h);
        const bytes=new Uint8Array(data.length);
        if(gpu){
            const gl=gpu.gl;
            gl.readPixels(0,0,w,h,gl.RGBA,gl.UNSIGNED_BYTE,bytes);
            if(gl.getError())throw Error('WebGL read failed');
        }else bytes.set(screenCtx.getImageData(0,0,w,h).data);
        return {gpu:!!gpu,colors:btoa(String.fromCharCode(...bytes)),
            table:[...new Uint8Array(digest)].map(n=>n.toString(16).padStart(2,'0')).join('')};
    })()""".replace("DATA", data)


def pixels(result):
    data = np.frombuffer(base64.b64decode(result["colors"]), np.uint8).reshape(23, 192, 4)
    if result["gpu"]:
        data = data[::-1]  # WebGL starts at the lower left.
    return data[:, :, :3].reshape(-1, 3).astype(float)


def compare(output, expected):
    err = np.abs(output - expected)
    for name, part in (("gray", err[:1920]), ("pivot", err[1920:3840]), ("colors", err[3840:])):
        print(f"{name}: MAE {part.mean():.3f}, p95 {np.percentile(part, 95):.3f}, max {part.max():.3f}")
    outliers = np.count_nonzero(err[3840:].max(axis=1) > 2)
    print("Color patches with a channel error above 2:", outliers)
    assert np.max(np.ptp(output[:3840], axis=1)) <= 1, "Tint on a neutral ramp"
    assert np.min(np.diff(output[:1920], axis=0)) >= -1, "Non-monotone grayscale"
    assert err[:3840].mean() < 0.7 and err[:3840].max() < 3
    assert err[3840:].mean() < 0.4 and np.percentile(err[3840:], 95) < 1.5
    assert err[3840:].max() < 6.5 and outliers <= 21


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("export", type=Path)
    args = parser.parse_args()
    if not __debug__:
        parser.error("Leave assertions enabled")
    expected, digest = reference(args.export)
    with static_site() as origin, sync_playwright() as pw:
        for mode, flags in (
            ("Canvas", ["--disable-webgl"]),
            ("WebGL", ["--enable-gpu", "--use-angle=d3d11"]),
        ):
            with pw.chromium.launch(channel="chromium", args=flags) as browser:
                page = browser.new_page()
                page.goto(origin)
                page.wait_for_function("original.width>1")
                result = page.evaluate(probe())
                assert result["gpu"] == (mode == "WebGL")
                assert digest == result["table"], "Built-in LUT does not match the supplied export"
                print("PASS", mode, "35937 RGB8 nodes")
                compare(pixels(result), expected)
