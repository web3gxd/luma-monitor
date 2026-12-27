"""Synthetic Sony -> packaged Windows monitor -> local folder -> XMP. No hardware."""
import argparse
import os
from pathlib import Path
from struct import pack
import tempfile
import time
import xml.etree.ElementTree as ET
from playwright.sync_api import sync_playwright, expect
import mock_sony
from desktop_smoke import ROOT, servers
from lightroom_smoke import META
from reconnect_smoke import until
from io import BytesIO
from PIL import Image, ImageDraw

RAW = b'II*\0' + bytes(8 * 1024 * 1024)
mock_sony.PROPS[0xD215] = (4, 0x8000, ())
mock_sony.PROPS[0xD222] = (4, 17, ())
mock_sony.PROPS[0x500E] = (6, 1, (1, 2, 3, 4))


class StudioCamera(mock_sony.Camera):
    active = None
    on_receive = None
    shutter_count = 0

    def __init__(self):
        super().__init__()
        self.pending = []
        StudioCamera.active = self

    def capture(self):
        photo = JPEG if self.values[0xD249] == 742 else PLAIN
        return [('DSC01234.ARW', RAW), ('DSC01234.JPG', photo)]

    def call(self, op, key, payload, frame):
        if op == 0x9207 and key == 0xd2c2 and payload == b'\2\0':
            StudioCamera.shutter_count += 1
            self.pending.extend(self.capture())
        self.values[0xD215] = 0x8000 + len(self.pending)
        if key == 0xffffc001 and self.pending:
            name, data = self.pending[0]
            if op == 0x1008:
                return 0x2001, bytes(8)+pack('<I', len(data))+bytes(40)+mock_sony.string(name)
            if op == 0x1009:
                if StudioCamera.on_receive:
                    hook = StudioCamera.on_receive
                    StudioCamera.on_receive = None
                    hook()
                return 0x2001, self.pending.pop(0)[1]
        return super().call(op, key, payload, frame)


def check_background(page, root):
    # Simulate the camera's own shutter, without triggering a capture through LUMA.
    camera = StudioCamera.active
    count = StudioCamera.shutter_count
    assert not camera.pending
    page.select_option("#pDelay", "-1")
    page.evaluate(r"""() => {
        const original=window.fetch;
        const test=window.incoming={frames:0,restore(){
            window.fetch=original;
            delete document.hidden;
            document.dispatchEvent(new Event('visibilitychange'));
        }};
        window.fetch=function(url,...args){
            if(/^\/photos\?(image|thumb):/.test(url))test.frames++;
            return original.call(this,url,...args);
        };
        Object.defineProperty(document,'hidden',{value:true,configurable:true});
        document.dispatchEvent(new Event('visibilitychange'));
    }""")
    for n in range(3):
        prefix = f"BURST{n:03}"
        camera.pending.extend([(prefix + ".JPG", JPEG), (prefix + ".ARW", RAW)])
        end = time.monotonic() + 8
        while not (root / f"{prefix}.ARW").exists() and time.monotonic() < end:
            page.wait_for_timeout(40)
        assert (root / f"{prefix}.ARW").read_bytes() == RAW
        assert (root / f"{prefix}.JPG").read_bytes() == JPEG
    assert page.evaluate("incoming.frames") == 0, "Hidden studio requested images"
    page.evaluate("incoming.restore()")
    expect(page.locator("#pCaption")).to_contain_text("BURST002.JPG", timeout=10000)
    expect(page.locator("#pCaption")).to_contain_text("6000 × 4000")
    assert StudioCamera.shutter_count == count and not camera.pending
    print("PASS background tethering saves all originals and decodes only on restore", flush=True)


def check_drive_swap(p, root):
    # All three directories are children of this test's private TemporaryDirectory.
    original = root.with_name("disconnected")
    replacement = root.with_name("replacement")
    assert original.parent == replacement.parent == root.parent and not original.exists()

    def swap():
        root.rename(original)
        root.mkdir()

    p.keyboard.press("l")
    expect(p.locator("#pPhoto")).to_be_hidden()
    assert StudioCamera.shutter_count == 2
    StudioCamera.on_receive = swap
    try:
        p.click("#pTake")
        expect(p.locator("#pNotice")).to_contain_text("Файл ещё не сохранён")
        expect(p.locator("#pTake")).to_be_disabled()
        p.keyboard.press("Space")
        p.click("#pBack")
        expect(p.locator("#studio")).to_be_visible()
        expect(p.locator("#pNotice")).to_contain_text("Файл ещё не сохранён")
        assert not list(root.iterdir()), "The replacement volume was modified"
    finally:
        StudioCamera.on_receive = None
        if original.exists():
            if root.exists():
                root.rename(replacement)
            original.rename(root)
    expect(p.locator("#pCaption")).to_contain_text("DSC01234_2.JPG", timeout=10000)
    expect(p.locator("#pTake")).to_be_enabled()
    assert StudioCamera.shutter_count == 3
    assert (root / "DSC01234_2.ARW").read_bytes() == RAW
    assert (root / "DSC01234_2.JPG").read_bytes() == PLAIN
    assert not list(replacement.iterdir())
    print("PASS drive swap during RAW transfer, shutter lock and exact pair on original volume", flush=True)


def check_orientation(p, root):
    # Four unique quadrants expose both rotation and mirroring. Originals stay untouched.
    image = Image.new("RGB", (360, 240))
    for i, color in enumerate(("red", "lime", "blue", "white")):
        x, y = (i % 2)*180, (i // 2)*120
        image.paste(color, (x, y, x+180, y+120))
    originals = {}
    for orientation in range(1, 9):
        name = f"Rotation-{orientation}.JPG"
        exif = Image.Exif()
        exif[274] = orientation
        image.save(root / name, quality=95, exif=exif)
        originals[name] = (root / name).read_bytes()
    until(p, """fetch('/photos?list:0',{headers}).then(r=>r.json()).then(data=>
        data.items.filter(i=>i.name.startsWith('Rotation-')).length===8)""")
    problems = p.evaluate("""async () => {
        async function quadrants(cmd) {
            const response=await fetch('/photos?'+cmd,{headers});
            if(!response.ok)throw Error(cmd);
            const url=URL.createObjectURL(await response.blob());
            const img=new Image();img.src=url;
            try {
                await img.decode();
                const c=document.createElement('canvas');
                c.width=c.height=2;
                const ctx=c.getContext('2d',{willReadFrequently:true});
                ctx.imageSmoothingEnabled=false;
                ctx.drawImage(img,0,0,2,2);
                return [img.naturalWidth>img.naturalHeight,
                    ...ctx.getImageData(0,0,2,2).data.map(n=>n>127?1:0)].join(',');
            } finally {URL.revokeObjectURL(url);}
        }
        const {items}=await fetch('/photos?list:0',{headers}).then(r=>r.json());
        const failed=[];
        for(const item of items.filter(i=>i.name.startsWith('Rotation-'))){
            if(await quadrants('image:'+item.id)!==await quadrants('thumb:'+item.id))failed.push(item.name);
        }
        return failed;
    }""")
    assert not problems, problems
    assert all((root / name).read_bytes() == data for name, data in originals.items())
    print("PASS thumbnails match browser review for all eight EXIF orientations")


def check(p, url, root, ip):
    errors = []
    p.on("pageerror", lambda e: errors.append(str(e)))
    p.set_default_timeout(10000)
    p.goto(url)
    assert p.request.get(url.split('#')[0]+'photos?list:0').status == 403
    p.click('#log')
    p.click('#source')
    p.fill('#ip',ip)
    p.click('#wifi')
    expect(p.locator('#source')).to_contain_text('ZV-E10')
    p.click('#photoMode')
    expect(p.locator('#pTake')).to_be_enabled()
    for setting in ['wb','shutter','iso','aperture','ev']:
        expect(p.locator('#fast-'+setting)).to_be_visible()
    p.select_option('#fast-wb','4')
    expect(p.locator('#fast-wb')).to_have_attribute('data-key',__import__('re').compile('"value":4,'))
    p.select_option('#pDelay','3')
    start=time.monotonic()
    p.click('#pTake')
    expect(p.locator('#pCaption')).to_contain_text('6000 × 4000',timeout=15000)
    print('PASS 8 MiB + 24 MP, shutter to displayed JPEG %.2f s'%(time.monotonic()-start),flush=True)
    assert (root/'DSC01234.ARW').read_bytes()==RAW and (root/'DSC01234.JPG').read_bytes()==JPEG
    expect(p.locator('#pPhoto')).to_be_hidden(timeout=5500)
    print('PASS automatic return to live',flush=True)
    p.select_option('#pDelay','15')
    p.click('#pTake')
    expect(p.locator('#pCaption')).to_contain_text('DSC01234_1.JPG')
    assert (root/'DSC01234_1.ARW').read_bytes()==RAW and (root/'DSC01234_1.JPG').read_bytes()==PLAIN
    p.keyboard.press('p')
    p.keyboard.press('5')
    p.keyboard.press('ArrowLeft')
    expect(p.locator('#pCaption')).to_contain_text('DSC01234.JPG')
    p.keyboard.press('x')
    p.keyboard.press('2')
    p.keyboard.press('Control+s')
    expect(p.locator('#pApply')).to_be_disabled()
    for stem,pick,stars in [('DSC01234',-1,2),('DSC01234_1',1,5)]:
        path=root/(stem+'.xmp')
        expect(p.locator('#pApply')).to_have_text('XMP')
        attrs=ET.parse(path).getroot()[0][0].attrib
        assert attrs['{http://ns.adobe.com/xap/1.0/}Rating']==str(stars)
        assert attrs['{http://ns.adobe.com/xmp/1.0/DynamicMedia/}pick']==str(pick)
        assert attrs['{http://ns.adobe.com/xmp/1.0/DynamicMedia/}good']==str(pick==1)
    print('PASS collision avoidance, batch stars, picks & rejects',flush=True)
    p.keyboard.press('u')
    p.click('#pApply')
    expect(p.locator('#pApply')).to_have_text('XMP')
    assert 'pick="0"' in (root/'DSC01234.xmp').read_text() and 'good=' not in (root/'DSC01234.xmp').read_text()
    p.keyboard.press('b')
    expect(p.locator('#pMask')).to_be_visible()
    assert p.evaluate("""() => {
      const c=document.querySelector('#pMask'),ctx=c.getContext('2d');
      return ctx.getImageData(4,4,1,1).data[2]===255 && ctx.getImageData(c.width-4,4,1,1).data[0]===255;
    }""")
    p.keyboard.press('b')
    p.click('#pOne')
    expect(p.locator('#pStats')).to_have_text('100%')
    p.click('#pFit')
    p.keyboard.press('Tab')
    expect(p.locator('#pScopes')).to_be_hidden()
    p.keyboard.press('Tab')
    expect(p.locator('#pWave')).to_be_visible()
    p.keyboard.press('ArrowRight')
    expect(p.locator('#pCaption')).to_contain_text('DSC01234_1.JPG')
    expect(p.locator('#toast')).to_be_hidden()
    print('PASS 1:1, clean, clipping and scopes',flush=True)
    p.select_option('#pDelay','-1')
    (root/'EXT.xmp').write_text('external')
    (root/'EXT.ARW').write_bytes(RAW)
    (root/'EXT.JPG').write_bytes(JPEG)
    expect(p.locator('#pCaption')).to_contain_text('EXT.JPG')
    expect(p.locator('#pPick')).to_be_disabled()
    assert (root/'EXT.xmp').read_text()=='external'
    # A full Adobe rewrite can retain LUMA's creator name while removing its packet header.
    side=root/'EXT.xmp'
    side.write_text(META.format('xmp:CreatorTool="LUMA Monitor" xmp:Rating="4" xmpDM:pick="0"'),encoding='utf8')
    expect(p.locator('#pPick')).to_be_enabled(timeout=10000)
    expect(p.locator('#pStars .on')).to_have_count(4)
    p.keyboard.press('x')
    p.keyboard.press('3')
    p.keyboard.press('Control+s')
    expect(p.locator('#pApply')).to_be_disabled()
    expect(p.locator('#pApply')).to_have_text('XMP')
    props=ET.parse(side).getroot()[0][0]
    assert props.get('{http://ns.adobe.com/xap/1.0/}Rating')=='3'
    assert props.get('{http://ns.adobe.com/xmp/1.0/DynamicMedia/}pick')=='-1'
    assert props.get('{http://ns.adobe.com/camera-raw-settings/1.0/}Exposure2012')=='+0.55'
    assert (root/'EXT.ARW').read_bytes()==RAW and (root/'EXT.JPG').read_bytes()==JPEG
    print('PASS Adobe rewrite through the packaged folder watcher, controls and Ctrl+S',flush=True)
    for i in range(4):
        (root/f'DSC123{i}.jpg').write_bytes(base)
    expect(p.locator('#pCaption')).to_contain_text('DSC1233.jpg')
    p.locator('#pFilter').select_option('pick')
    expect(p.locator('.roll button')).to_have_count(1)
    p.locator('.roll button').click()
    expect(p.locator('#pCaption')).to_contain_text('DSC01234_1.JPG')
    p.locator('#pFilter').select_option('all')
    expect(p.locator('.roll button')).to_have_count(5)
    assert p.evaluate("""() => {
        const box=id=>document.getElementById(id).getBoundingClientRect();
        return box('pStrip').right < box('pCam').left && box('pCam').right <= innerWidth &&
          Math.abs(box('pSurface').width-innerWidth)<1 && Math.abs(box('pSurface').height-innerHeight)<1;
    }""")
    until(p, "[...document.querySelectorAll('.roll img')].every(i=>i.complete&&i.naturalWidth)")
    p.screenshot(path=str(ROOT/'.lab/photo.png'), scale='css')
    check_drive_swap(p, root)
    check_orientation(p, root)
    check_background(p, root)
    p.click('#pBack')
    expect(p.locator('#studio')).to_be_hidden()
    expect(p.locator('#log')).to_have_attribute('aria-pressed','true')
    assert not errors,errors
    print('PASS folder watcher, foreign XMP protected and video settings restored')


if __name__=='__main__':
    parser=argparse.ArgumentParser()
    parser.add_argument('--bind',type=mock_sony.local_ipv4,required=True)
    arg=parser.parse_args()
    (ROOT/'.lab').mkdir(exist_ok=True)
    base=(ROOT/'web/teton.jpg').read_bytes()
    pic=Image.open(BytesIO(base)).resize((6000,4000))
    plain=BytesIO()
    pic.save(plain,'JPEG',quality=94)
    PLAIN=plain.getvalue()
    draw=ImageDraw.Draw(pic)
    draw.rectangle((0,0,96,96),fill='black')
    draw.rectangle((5900,0,5999,96),fill='white')
    buf=BytesIO()
    pic.save(buf,'JPEG',quality=94)
    JPEG=buf.getvalue()
    mock_sony.Camera=StudioCamera
    with tempfile.TemporaryDirectory(prefix='LUMA-QA-') as tmp:
        folder=Path(tmp)/'Grand Teton'
        folder.mkdir()
        os.environ['LUMA_TEST_FOLDER']=str(folder)
        with servers(arg.bind,base) as url,sync_playwright() as pw:
            with pw.chromium.launch(channel='chromium',args=['--enable-gpu','--use-angle=d3d11']) as br:
                page=br.new_page(viewport={'width':1280,'height':853},device_scale_factor=2.25)
                try:
                    check(page,url,folder,arg.bind)
                except Exception:
                    page.screenshot(path=str(ROOT/'.lab/failed.png'), scale='css')
                    raise
