"""Synthetic track-matrix tests for native_monitor. Run directly to check the fixtures."""
from io import BytesIO
from pathlib import Path
import subprocess
import tempfile

from PIL import Image


SIZE = (334, 202)  # Deliberately non-macroblock-aligned to exercise the decoder crop.
ANGLES = (0, 90, 180, 270)
FILES = tuple(f"rotate-{angle}.mp4" for angle in ANGLES)


def prepare(work):
    def ffmpeg(*args):
        subprocess.run(["ffmpeg", "-v", "error", "-n", *args], check=True, timeout=30)

    chart = (f"color=red:s={SIZE[0]}x{SIZE[1]}:r=30:d=3,"
             "drawbox=x=166:y=0:w=168:h=100:color=lime:t=fill,"
             "drawbox=x=0:y=100:w=166:h=102:color=blue:t=fill,"
             "drawbox=x=166:y=100:w=168:h=102:color=yellow:t=fill,"
             "drawbox=x=140:y=78:w=54:h=46:color=white:t=fill:enable='gte(t,1)'")
    ffmpeg("-f", "lavfi", "-i", chart, "-an", "-c:v", "libx264", "-threads", "2",
           "-g", "15", "-bf", "2", "-pix_fmt", "yuv420p", work / FILES[0])
    for angle, name in zip(ANGLES[1:], FILES[1:]):
        # FFmpeg takes counter-clockwise degrees. Android KEY_ROTATION is clockwise.
        audio = ["-f", "lavfi", "-i", "anullsrc=r=48000:cl=mono:d=3", "-c:a", "aac"]
        ffmpeg("-display_rotation", str(-angle), "-i", work / FILES[0],
               *(audio if angle == 270 else ["-an"]), "-c:v", "copy", work / name)


def steps(mobile):
    commands = [["wait", "frame"]]
    for index, name in enumerate(FILES, 1):
        commands += [["open", "movie", name], ["wait", "movie"], ["click", "Play"],
                     ["seek", 0.5], ["wait", "at:1.5"], ["state", name], ["click", "Still"],
                     ["wait", f"saved:{index}"]]
    return commands + [["state", "done"]]


def check_frame(image, angle):
    size = SIZE[::-1] if angle in (90, 270) else SIZE
    assert image.size == size, (angle, image.size, size)
    colors = [(255, 0, 0), (0, 255, 0), (255, 255, 0), (0, 0, 255)]
    points = [(1, 1), (3, 1), (3, 3), (1, 3)]  # Clockwise from top left.
    for i, (x, y) in enumerate(points + [(2, 2)]):
        expected = colors[(i - angle // 90) % 4] if i < 4 else (255, 255, 255)
        actual = image.getpixel((image.width * x // 4, image.height * y // 4))
        assert all(abs(a - b) < 48 for a, b in zip(actual, expected)), (angle, i, actual, expected)


def verify(work, states):
    files = sorted((work / "exports").glob("LUMA-*.jpg"))
    assert len(files) == len(FILES), files
    for angle, name, path in zip(ANGLES, FILES, files):
        state = states[name]
        assert not state["plays"] and abs(state["position"] - 1.5) < 0.25, state
        with Image.open(path) as image:
            assert tuple(state["size"]) == image.size, (name, state["size"], image.size)
            check_frame(image.convert("RGB"), angle)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as folder:
        work = Path(folder)
        prepare(work)
        for angle, name in zip(ANGLES, FILES):
            png = subprocess.check_output(["ffmpeg", "-v", "error", "-i", work / name,
                                           "-ss", "1.5", "-frames:v", "1", "-f", "image2pipe",
                                           "-vcodec", "png", "-"], timeout=20)
            with Image.open(BytesIO(png)) as image:
                check_frame(image.convert("RGB"), angle)
            print("PASS fixture", name)
