"""Embedded ARW in the packaged native Windows app. Only temporary synthetic shots."""

import argparse
import os
import tempfile
import xml.etree.ElementTree as ET
from io import BytesIO
from pathlib import Path
from struct import pack

import desktop_smoke
import mock_sony
from PIL import Image, ImageOps
from playwright.sync_api import expect, sync_playwright


def jpeg(w, h, orientation=None):
    picture = Image.new("RGB", (w, h), "#264c80")
    picture.paste("#ef582e", (0, 0, w // 2, h))
    data = BytesIO()
    exif = Image.Exif()
    if orientation:
        exif[274] = orientation
    picture.save(data, format="JPEG", exif=exif if orientation else b"")
    return data.getvalue()


def arw(encoded, direction, stars=None):
    if stars is not None:
        xmp = (
            '<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">'
            f'<rdf:Description xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmp:Rating="{stars}"/></rdf:RDF>'
        ).encode()
        return b"".join(
            [
                b"II*\x00",
                pack("<IH", 8, 4),
                pack("<HHII", 274, 3, 1, direction),
                pack("<HHII", 513, 4, 1, 62 + len(xmp)),
                pack("<HHII", 514, 4, 1, len(encoded)),
                pack("<HHII", 700, 1, len(xmp), 62),
                pack("<I", 0),
                xmp,
                encoded,
            ]
        )
    return b"".join(
        [
            b"II*\x00",
            pack("<IH", 8, 3),
            pack("<HHII", 274, 3, 1, direction),
            pack("<HHII", 513, 4, 1, 50),
            pack("<HHII", 514, 4, 1, len(encoded)),
            pack("<I", 0),
            encoded,
            b"not part of the preview" * 1024,
        ]
    )


def check(page, launch, root, source):
    errors = []
    page.on("pageerror", lambda e: errors.append(e.name))
    page.goto(launch)
    page.click("#photoMode")
    caption = page.locator("#pCaption")
    expect(caption).to_contain_text("Превью ARW", timeout=15000)
    expect(caption).to_contain_text("480 × 720")
    expect(page.locator(".roll button")).to_have_count(1)
    url, ticket = launch.split("#")

    def frame():
        reply = page.request.get(url + "photos?image:1", headers={"X-Luma": ticket})
        assert reply.status == 200
        return reply.body()

    first = frame()
    assert first.endswith(b"\xff\xd9") and b"not part of the preview" not in first
    portrait = ImageOps.exif_transpose(Image.open(BytesIO(first)))
    assert portrait.size == (480, 720) and portrait.getpixel((40, 40))[0] > 200
    page.keyboard.press("p")
    page.keyboard.press("4")
    expect(page.locator("#pApply")).to_be_enabled()
    # The watch event can arrive between keyboard edits and Ctrl+S.
    full = jpeg(1080, 720)

    def next_list():
        with page.expect_response(lambda r: "/photos?list:" in r.url, timeout=8000):
            pass

    # Another tethering tool may publish the name and then copy a very large JPEG.
    (root / "A.JPG").write_bytes(full[:4])
    next_list()
    next_list()
    expect(caption).to_contain_text("Превью ARW")
    assert frame() == first
    expect(page.locator("#pPick")).to_have_attribute("aria-pressed", "true")
    expect(page.locator("#pStars .on")).to_have_count(4)
    (root / "A.JPG").write_bytes(full)
    expect(caption).to_contain_text("ARW + JPEG", timeout=12000)
    expect(caption).to_contain_text("1080 × 720")
    expect(page.locator(".roll button")).to_have_count(1)
    expect(page.locator("#pPick")).to_have_attribute("aria-pressed", "true")
    expect(page.locator("#pStars .on")).to_have_count(4)
    assert frame() == full
    # Another tool regenerates the JPEG under the same name, then temporarily
    # removes it. Only the pixels changed. The 4-star pick belongs to the RAW.
    companion = root / "A.JPG"
    replacement = jpeg(600, 900)
    (root / "incoming.tmp").write_bytes(replacement)
    (root / "incoming.tmp").replace(companion)
    expect(caption).to_contain_text("600 × 900", timeout=8000)
    assert frame() == replacement
    expect(page.locator("#pApply")).to_be_enabled()
    expect(page.locator("#pStars .on")).to_have_count(4)
    expect(page.locator(".roll button.active canvas")).to_have_attribute("height", "180")
    # An editor may overwrite in place. Do not lose the selection, or save
    # against an incomplete companion. Verify the fallback, then remove the JPEG.
    companion.write_bytes(full[:4])
    expect(caption).to_contain_text("480 × 720", timeout=8000)
    with page.expect_response(lambda r: "/photos?rate:" in r.url) as reply:
        page.keyboard.press("Control+s")
    assert "error" in reply.value.json() and not (root / "A.xmp").exists()
    expect(page.locator("#pApply")).to_be_enabled()
    companion.unlink()
    next_list()
    expect(caption).to_contain_text("480 × 720", timeout=8000)
    expect(caption).to_contain_text("Превью ARW")
    assert frame() == first
    expect(page.locator("#pPick")).to_have_attribute("aria-pressed", "true")
    companion.write_bytes(full)
    expect(caption).to_contain_text("1080 × 720", timeout=8000)
    expect(page.locator(".roll button")).to_have_count(1)
    expect(page.locator(".roll button.active canvas")).to_have_attribute("width", "180")
    expect(page.locator("#pStars .on")).to_have_count(4)
    assert frame() == full
    page.keyboard.press("Control+s")
    expect(page.locator("#pApply")).to_have_text("XMP", timeout=15000)
    expect(page.locator("#pApply")).to_be_disabled()
    tags = ET.parse(root / "A.xmp").getroot()[0][0].attrib
    assert tags["{http://ns.adobe.com/xap/1.0/}Rating"] == "4"
    assert tags["{http://ns.adobe.com/xmp/1.0/DynamicMedia/}pick"] == "1"
    assert (root / "A.ARW").read_bytes() == source
    assert (root / "A.JPG").read_bytes() == full
    # The JPEG's own 90-degree orientation wins over a conflicting 180-degree RAW tag.
    other = jpeg(630, 420, 6)
    (root / "B.ARW").write_bytes(arw(other, 3))
    expect(caption).to_contain_text("B.ARW", timeout=12000)
    expect(caption).to_contain_text("420 × 630")
    expect(page.locator(".roll button")).to_have_count(2)
    page.keyboard.press("x")
    page.keyboard.press("Control+s")
    expect(page.locator("#pApply")).to_have_text("XMP", timeout=15000)
    expect(page.locator("#pApply")).to_be_disabled()
    tags = ET.parse(root / "B.xmp").getroot()[0][0].attrib
    assert tags["{http://ns.adobe.com/xmp/1.0/DynamicMedia/}pick"] == "-1"
    assert (root / "B.ARW").read_bytes() == arw(other, 3)
    # Camera-only marks on a hidden RAW must participate in the first filter pass.
    small = jpeg(360, 240)
    for i in range(144):
        (root / f"C{i:03}.ARW").write_bytes(arw(small, 1, 5 if i == 72 else 0))
    expect(page.locator("#pIndex")).to_contain_text("/ 146", timeout=15000)
    expect(page.locator('.roll button[title="C072.ARW"]')).to_have_count(0)
    page.select_option("#pFilter", "best")
    expect(page.locator("#pIndex")).to_contain_text("/ 2", timeout=20000)
    five = page.locator('.roll button[title="C072.ARW"]')
    expect(five).to_have_count(1)
    five.click()
    expect(caption).to_contain_text("C072.ARW")
    expect(page.locator("#pStars .on")).to_have_count(5)
    assert not list(root.glob("C*.xmp"))
    page.select_option("#pFilter", "all")
    page.click("#pBack")
    expect(page.locator("#studio")).to_be_hidden()
    assert not errors, errors
    print("PASS ARW portraits, partial JPEG, XMP, hidden camera stars, one entry per shot and original bytes")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bind", type=mock_sony.local_ipv4, required=True)
    parser.add_argument("--exe", type=Path, default=desktop_smoke.EXE)
    args = parser.parse_args()
    if not __debug__:
        parser.error("Enable assertions")
    desktop_smoke.EXE = args.exe.resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="LUMA-ARW-") as folder, sync_playwright() as pw:
        path = Path(folder)
        os.environ["LUMA_TEST_FOLDER"] = folder
        preview = jpeg(720, 480)
        original = arw(preview, 6)
        (path / "A.ARW").write_bytes(original)
        with (
            desktop_smoke.servers(args.bind, preview) as address,
            pw.chromium.launch(channel="chromium") as browser,
        ):
            check(browser.new_page(), address, path, original)
