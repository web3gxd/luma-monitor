"""Windows photo-mode UI with delayed replies. No local folders or devices are accessed."""
from urllib.parse import urlsplit

from playwright.sync_api import expect, sync_playwright

from arw_smoke import jpeg
from web_smoke import WEB


def check_settings(page):
    problems = page.evaluate("""async () => {
        const failed=[], send=request;
        const show=(value,choices=[100,400,800])=>{
            displayStatus({online:true,battery:80,settings:{iso:{value,choices}},rec:0,dest:16,photos:10});
            cameraParameters(status);
        };
        try {
            connected(true);
            for(const id of ['fast-iso','setting-iso']) {
                show(100);
                const box=$(id);
                let complete,calls=0;
                request=cmd=>new Promise(r=>{calls++;complete=r;});
                box.value='800';
                const writing=box.onchange();
                show(100);
                if(!box.disabled||calls!==1)failed.push(id+' busy');
                complete({online:true});await writing;
                // The command returned OK, but Sony still reports its old ISO.
                show(100);
                if(box.value!=='100'||box.disabled)failed.push(id+' camera ignored');
                request=async()=>{throw Error('rejected');};
                box.value='400';await box.onchange();
                if(box.value!=='100'||box.disabled)failed.push(id+' rejected');
                show(400,[]);
                if(!box.disabled||box.value!=='400')failed.push(id+' read only');
                show(800);
                if(box.value!=='800'||box.disabled)failed.push(id+' accepted');
            }
            $('pNotice').hidden=$('toast').hidden=true;
            request=()=>new Promise((resolve,reject)=>window.lateReject=reject);
            $('fast-iso').value='100';
            const writing=$('fast-iso').onchange();
            version++;connected(false);connected(true);show(400);
            lateReject(Error('outdated'));await writing;
            if($('fast-iso').value!=='400'||$('fast-iso').disabled||!$('pNotice').hidden)
                failed.push('late reply after reconnect');
        } finally {
            connected(false);request=send;
        }
        return failed;
    }""")
    assert not problems, problems
    print("PASS Sony settings handle ignored, rejected, read-only and stale commands")


def check_entry(page):
    errors = []
    studio = page.locator("#studio")
    button = page.locator("#photoMode")

    # An unavailable script should leave the user in the original window with a working retry.
    page.route("**/studio.js", lambda route: route.abort(), times=1)
    page.click("#photoMode")
    expect(page.locator("#toast")).to_have_text("Не удалось открыть фото")
    expect(button).to_be_enabled()
    if page.evaluate("!!document.fullscreenElement"):
        errors.append("failed entry left full screen")
        page.click("#full")
        page.wait_for_function("!document.fullscreenElement")

    page.click("#full")
    page.wait_for_function("!!document.fullscreenElement")
    page.click("#photoMode")
    expect(page.locator("#pCaption")).to_contain_text("DSC00004.JPG")
    page.click("#pBack")
    expect(studio).to_be_hidden()
    if not page.evaluate("!!document.fullscreenElement"):
        errors.append("full-screen video was restored in a window")
    else:
        page.click("#full")
        page.wait_for_function("!document.fullscreenElement")

    page.goto("http://127.0.0.1:49664/?repeat#test")
    expect(page.locator("#pixels")).to_have_text("1280×720")
    # Two clicks before studio.js has loaded used to append two complete control panels.
    page.evaluate("async () => {const open=$('photoMode');await Promise.all([open.onclick(),open.onclick()]);}")
    if studio.count() != 1:
        errors.append(f"{studio.count()} panels after quick re-entry")
    else:
        page.click("#pBack")
        expect(studio).to_be_hidden()
        page.wait_for_function("!document.fullscreenElement")
    assert not errors, errors
    print("PASS single photo panel, retry after load error and previous video fullscreen state")


def check_idle_folder(page):
    # Simulate minimize/restore without changing the state of a real desktop.
    page.evaluate("""() => {
        const original=window.fetch;
        const test=window.idleFolder={
            calls:0, pulls:0,
            hide(value){
                Object.defineProperty(document,'hidden',{value,configurable:true});
                document.dispatchEvent(new Event('visibilitychange'));
            },
            restore(){
                delete document.hidden;
                window.fetch=original;
            }
        };
        window.fetch=function(url,...args){
            if(String(url).includes('/photos?list:'))test.calls++;
            if(String(url).includes('/photos?pull:'))test.pulls++;
            return original.call(this,url,...args);
        };
        test.hide(true);
    }""")
    page.wait_for_timeout(1750)
    count=page.evaluate("idleFolder.calls")
    assert count == 0, f"{count} folder polls while minimized"
    # A connection completing while minimized must wake up tethered import.
    page.evaluate("""() => {
        connected(true);
        displayStatus({online:true,battery:80,settings:{},rec:0,dest:17,photos:10});
    }""")
    page.wait_for_function("idleFolder.pulls>=2", timeout=3500)
    page.evaluate("connected(false);idleFolder.calls=0;idleFolder.hide(false)")
    page.wait_for_function("idleFolder.calls>0", timeout=2500)
    page.evaluate("idleFolder.restore()")
    print("PASS minimized offline folder stands idle and refreshes on restore")


def check_held_keys(page, caption, thumbs):
    # Hold a full-size decode open and issue key repeats faster than a 24 MP file can load.
    page.wait_for_function("[...document.querySelectorAll('.roll img')].every(i=>i.complete&&i.naturalWidth)")
    page.keyboard.press("Tab")
    start = len(thumbs)
    page.evaluate("""() => {
        const original=Image.prototype.decode;
        const test=window.held={decodes:0,restore:()=>{Image.prototype.decode=original;}};
        Image.prototype.decode=async function(){
            if(++test.decodes===1)await new Promise(r=>test.finish=r);
            if(test.holdNext&&test.decodes===2)await new Promise(r=>test.release=r);
            await original.call(this);
            test.finished=true;
        };
        test.move=(code,n)=>{
            for(let i=0;i<n;i++)document.body.dispatchEvent(
                new KeyboardEvent('keydown',{code,bubbles:true,cancelable:true,repeat:true}));
        };
    }""")
    page.keyboard.press("ArrowLeft")
    page.wait_for_function("!!held.finish")
    # 22 -> 21 (pending decode) -> 4 -> 8. Ignore an edit before the new image settles.
    page.evaluate("held.move('ArrowLeft',17);held.move('ArrowRight',4)")
    page.keyboard.press("x")
    expect(page.locator("#pApply")).to_be_disabled()
    page.evaluate("held.finish()")
    expect(caption).to_contain_text("DSC00008.JPG")
    assert page.evaluate("held.decodes") == 2
    assert len(thumbs) == start, "Hidden filmstrip requested new thumbnails"
    page.keyboard.press("Tab")
    expect(page.locator(".roll button.active")).to_have_attribute("title", "DSC00008.JPG")
    # Keep the decodes serialized when the user taps different keys.
    page.evaluate("held.decodes=0;delete held.finish")
    page.keyboard.press("ArrowRight")
    page.wait_for_function("!!held.finish")
    page.keyboard.press("ArrowRight")
    page.keyboard.press("ArrowRight")
    page.keyboard.press("ArrowLeft")
    page.evaluate("held.finish()")
    expect(caption).to_contain_text("DSC00010.JPG")
    assert page.evaluate("held.decodes") == 2
    # Keep the selected five-star shot when filtering during a slow decode.
    page.evaluate("held.decodes=0;delete held.finish")
    page.keyboard.press("ArrowRight")
    page.wait_for_function("!!held.finish")
    page.select_option("#pFilter", "best")
    page.evaluate("held.finished=false;held.finish()")
    page.wait_for_function("held.finished")
    expect(page.locator("#pIndex")).to_have_text("1 / 1")
    expect(caption).to_contain_text("DSC00010.JPG")
    page.select_option("#pFilter", "all")
    # While an intermediate 24 MP image is on screen, leave the old roll
    # inactive. Only the settled frame may trigger work on its neighbours.
    page.wait_for_function("[...document.querySelectorAll('.roll img')].every(i=>i.complete&&i.naturalWidth)")
    start = len(thumbs)
    page.evaluate("held.decodes=0;delete held.finish;held.holdNext=true")
    page.keyboard.press("ArrowRight")
    page.wait_for_function("!!held.finish")
    page.evaluate("held.move('ArrowRight',11);held.finish()")
    page.wait_for_function("!!held.release")
    expect(caption).to_contain_text("DSC00011.JPG")
    assert page.evaluate("document.querySelector('.roll').inert"), "Busy roll is clickable"
    assert not page.locator(".roll button.active").count()
    assert len(thumbs) == start, "Intermediate frame requested new thumbnails"
    page.evaluate("held.release()")
    expect(caption).to_contain_text("DSC00022.JPG")
    expect(page.locator(".roll button.active")).to_have_attribute("title", "DSC00022.JPG")
    assert not page.evaluate("document.querySelector('.roll').inert")
    page.evaluate("held.restore()")
    page.keyboard.press("l")
    page.keyboard.press("ArrowLeft")
    expect(caption).to_contain_text("DSC00022.JPG")
    print("PASS held key reversal, superseded decodes, no hidden thumbnails or misplaced edits")


def check_deferred(page, caption, shots):
    # A slow star index must not supersede a manual choice made just before minimize.
    snapshot = [dict(s, rating=5) if s["id"] == 15 else s for s in shots]
    page.evaluate("""items => {
        const fetch=window.fetch, decode=Image.prototype.decode;
        const t=window.indexTest={restore:()=>{window.fetch=fetch;Image.prototype.decode=decode;}};
        const data=(revision,unreadStars)=>Response.json({folder:'Test',revision,items,unreadStars});
        window.fetch=(url,options)=>{
            if(url.startsWith('/photos?list:stars:'))
                return new Promise(r=>t.complete=()=>r(data(5,false)));
            if(url.startsWith('/photos?list:')&&!t.ready){t.ready=true;return Promise.resolve(data(4,true));}
            return fetch(url,options);
        };
        Image.prototype.decode=async function(){
            if(!t.release)await new Promise(r=>t.release=r);
            await decode.call(this);
        };
    }""", snapshot)
    page.wait_for_function("indexTest.ready")
    page.select_option("#pFilter", "best")
    page.wait_for_function("!!indexTest.complete&&!!indexTest.release")
    page.evaluate("""() => {
        document.querySelector('.roll [title="DSC00015.JPG"]').click();
        idleFolder.hide(true);
        indexTest.complete();
        indexTest.release();
    }""")
    page.evaluate("new Promise(r=>requestAnimationFrame(()=>requestAnimationFrame(r)))")
    page.evaluate("indexTest.restore();idleFolder.hide(false);delete document.hidden")
    expect(caption).to_contain_text("DSC00015.JPG", timeout=2500)
    expect(page.locator("#pIndex")).to_have_text("2 / 2")
    page.select_option("#pFilter", "all")
    page.keyboard.press("l")
    page.keyboard.press("ArrowLeft")
    expect(caption).to_contain_text("DSC00022.JPG")
    print("PASS restore manual selection after star index finishes in the background")


def check_zoom(page, caption):
    # The physical pixel scale should survive a fullscreen resize. The next
    # photograph has a different aspect ratio and is larger than the screen.
    stats = page.locator("#pStats")
    surface = page.locator("#pSurface")
    page.set_viewport_size({"width": 1024, "height": 720})
    page.evaluate("new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)))")
    expect(stats).to_have_text("100%", timeout=1500)
    assert abs(surface.bounding_box()["width"] * 2.25 - 1280) < 1
    page.set_viewport_size({"width": 1280, "height": 853})
    page.click("#pSetup")
    page.check("#pKeep")
    page.click("#pSetup")
    page.keyboard.press("ArrowLeft")
    expect(caption).to_contain_text("DSC00003.JPG")
    expect(stats).to_have_text("100%")
    assert abs(surface.bounding_box()["height"] * 2.25 - 2250) < 1
    page.click("#pPlus")
    expect(stats).to_have_text("135%")
    page.keyboard.press("ArrowRight")
    expect(caption).to_contain_text("DSC00004.JPG")
    expect(stats).to_have_text("135%")
    page.keyboard.press("l")
    expect(page.locator("#pPhoto")).to_be_hidden()
    page.keyboard.press("ArrowLeft")
    expect(caption).to_contain_text("DSC00004.JPG")
    expect(stats).to_have_text("135%", timeout=750)
    page.click("#pFit")
    page.keyboard.press("ArrowLeft")
    expect(caption).to_contain_text("DSC00003.JPG")
    expect(stats).to_have_text("85%")
    page.click("#pOne")
    page.click("#pSetup")
    page.uncheck("#pKeep")
    page.click("#pSetup")
    page.keyboard.press("ArrowRight")
    expect(caption).to_contain_text("DSC00004.JPG")
    expect(stats).to_have_text("225%")
    print("PASS pixel zoom on resize, portrait switch, fit and reset")


def check(page):
    portrait = jpeg(1500, 2250)
    shots = [dict(id=i, name=f"DSC{i:05}.JPG", rating=0, pick=0, raw=i != 1) for i in range(1, 5)]
    errors = []
    saved = []
    thumbs = []
    blocked = True
    page.on("pageerror", lambda e: errors.append(str(e)))
    page.add_init_script("""{
        const make=URL.createObjectURL,free=URL.revokeObjectURL;
        window.urls=new Set();
        URL.createObjectURL=b=>{const url=make(b);urls.add(url);return url;};
        URL.revokeObjectURL=url=>{urls.delete(url);free(url);};
    }""")

    def serve(route):
        url = urlsplit(route.request.url)
        if url.path == "/photos":
            cmd = url.query
            if cmd.startswith("thumb:"):
                thumbs.append(cmd)
            if cmd == "image:3":
                return route.fulfill(body=portrait, content_type="image/jpeg")
            if cmd.startswith(("image:", "thumb:")):
                return route.fulfill(path=WEB / "teton.jpg")
            if cmd == "choose":
                return route.fulfill(json=dict(folder="Test", revision=2, items=shots))
            if cmd == "list:0":
                return route.fulfill(json=dict(folder="Test", revision=1, items=shots))
            if cmd == "end" and blocked:
                return route.fulfill(json={"error": "Pending write", "pending": True})
            if cmd.startswith("rate:"):
                saved.append(cmd)
                if len(saved) == 2:
                    return route.fulfill(json={"error": "Disk full"})
                return route.fulfill(json={"ok": True})
            return route.fulfill(json={})
        if url.path == "/api":
            return route.fulfill(json={})
        name = url.path.removeprefix("/") or "index.html"
        folder = WEB.parent / "windows/web" if name in ("studio.js", "studio.css") else WEB
        if "/" in name or not (folder / name).is_file():
            return route.fulfill(status=404)
        route.fulfill(path=folder / name)

    page.route("**/*", serve)
    page.goto("http://127.0.0.1:49664/#test")
    expect(page.locator("#pixels")).to_have_text("1280×720")
    blocked = False
    check_entry(page)
    blocked = True
    thumbs.clear()
    page.click("#photoMode")
    caption = page.locator("#pCaption")
    expect(caption).to_contain_text("DSC00004.JPG")
    page.click("#pOne")
    expect(page.locator("#pStats")).to_have_text("100%")
    assert abs(page.locator("#pSurface").bounding_box()["width"] * 2.25 - 1280) < 1
    check_zoom(page, caption)
    expect(page.locator("#pStats")).to_have_text("225%")
    print("PASS 1:1 of a smaller photo on a high-DPI screen")
    page.evaluate("""() => {
        window.draws={samples:0,masks:0};
        const read=CanvasRenderingContext2D.prototype.getImageData, sample=measure;
        CanvasRenderingContext2D.prototype.getImageData=function(...args){
            if(this.canvas.id==='pMask')draws.masks++;
            return read.apply(this,args);
        };
        measure=(...args)=>{draws.samples++;return sample(...args);};
    }""")
    for key in ["b", "Tab", "Tab", "h", "h", "b", "b"]:
        page.keyboard.press(key)
    expect(page.locator("#pMask")).to_be_visible()
    counts = page.evaluate("draws")
    assert counts == {"masks": 1, "samples": 0}, counts
    page.evaluate("""() => {
        const input = document.getElementById('pLimits');
        input.selectedIndex=(input.selectedIndex+1)%input.options.length;
        input.dispatchEvent(new Event('change'));
    }""")
    assert page.evaluate("draws") == {"masks": 2, "samples": 0}
    print("PASS no repeated analysis of a still when hiding and showing the overlays")
    page.evaluate("""() => {
        const back = document.getElementById('pPrev');
        back.click();back.click();
    }""")
    expect(caption).to_contain_text("DSC00002.JPG")
    updated = page.evaluate("draws")
    assert updated["masks"] > 2 and updated["samples"] > 0, updated
    page.keyboard.press("b")
    print("PASS analysis invalidates on threshold change and new JPEG")
    with page.expect_response("**/photos?choose"):
        page.click("#pDir")
    page.wait_for_timeout(250)
    expect(caption).to_contain_text("DSC00002.JPG")
    print("PASS reselecting a folder keeps the selected shot")
    page.locator(".roll button").last.click()
    expect(caption).to_contain_text("DSC00004.JPG")
    assert "thumb:4" not in thumbs, "Decoded the same capture twice"
    print("PASS rapid navigation and reuse of the active JPEG")
    loaded = """[...document.querySelectorAll('.roll img')].every(i=>i.complete&&i.naturalWidth)"""
    page.wait_for_function(loaded)
    initial = len(thumbs)
    for _ in range(4):
        page.select_option("#pFilter", "best")
        expect(page.locator(".roll button")).to_have_count(0)
        page.select_option("#pFilter", "all")
        expect(page.locator(".roll button")).to_have_count(4)
        page.wait_for_function(loaded)
    assert len(thumbs) == initial, (initial, len(thumbs))
    print("PASS no repeated thumbnail requests across four filter cycles")
    page.keyboard.press("p")
    page.keyboard.press("5")
    page.keyboard.press("ArrowLeft")
    expect(caption).to_contain_text("DSC00003.JPG")
    page.keyboard.press("x")
    page.keyboard.press("2")
    page.keyboard.press("Control+s")
    expect(page.locator("#pNotice")).to_contain_text("Disk full")
    expect(page.locator("#pApply")).to_have_text("Записать XMP · 1")
    page.keyboard.press("Control+s")
    expect(page.locator("#pApply")).to_have_text("XMP")
    assert saved == ["rate:4:5:1:0:0", "rate:3:2:-1:0:0", "rate:3:2:-1:0:0"], saved
    expect(page.locator("#pNotice")).to_be_hidden()
    print("PASS retry just the unsaved ratings and flags")
    page.locator(".roll button").first.click()
    expect(caption).to_contain_text("DSC00001.JPG")
    expect(page.locator("#pPick")).to_be_disabled()
    page.keyboard.press("5")
    expect(page.locator("#pApply")).to_be_disabled()
    print("PASS JPEG-only review cannot accumulate unsavable edits")
    page.click("#pSetup")
    page.check("#pQuick")
    page.click("#pSetup")
    page.keyboard.press("ArrowRight")
    expect(caption).to_contain_text("DSC00002.JPG")
    # A directory watch can replace all JS objects between a key press and the write.
    def hold_list(conflict):
        page.evaluate("""snapshot=>{
            const original=window.fetch;
            window.flushList=null;
            window.fetch=(url,options)=>{
                if(!url.startsWith('/photos?list:'))return original(url,options);
                window.fetch=original;
                return new Promise(resolve=>window.flushList=()=>resolve(Response.json(snapshot)));
            };
        }""", dict(folder="Test",revision=7 if conflict else 6,
                    items=[dict(s,pick=-1) if s["id"]==3 and conflict else s for s in shots]))
        page.wait_for_function("!!window.flushList",timeout=5000)
    hold_list(False)
    page.keyboard.press("p")
    page.evaluate("window.flushList()")
    expect(caption).to_contain_text("DSC00003.JPG")
    assert saved[-1] == "rate:2:0:1:0:0", saved
    # In a conflicting snapshot the pending mark must not be written or advance the selection.
    count=len(saved)
    hold_list(True)
    page.keyboard.press("p")
    page.evaluate("window.flushList()")
    expect(page.locator("#pNotice")).to_contain_text("изменились")
    expect(caption).to_contain_text("DSC00003.JPG")
    assert len(saved)==count
    print("PASS quick selection with simultaneous folder refresh and external conflict")
    expect(page.locator("#pApply")).to_be_disabled()
    # While the XMP response is pending switch to Picks, excluding the previous
    # next frame. The user should stay on their newly picked photograph.
    page.evaluate("""() => {
        const original=window.fetch;
        const t=window.saveFilter={loads:0,restore:()=>window.fetch=original};
        window.fetch=(url,options)=>{
            if(url.startsWith('/photos?image:'))t.loads++;
            if(url.startsWith('/photos?rate:'))return new Promise(r=>t.done=()=>r(Response.json({ok:true})));
            return original(url,options);
        };
    }""")
    page.keyboard.press("p")
    page.wait_for_function("!!saveFilter.done")
    page.select_option("#pFilter", "pick")
    page.evaluate("saveFilter.done()")
    expect(page.locator("#pApply")).to_have_text("XMP")
    page.evaluate("new Promise(r=>requestAnimationFrame(()=>requestAnimationFrame(r)))")
    assert page.evaluate("saveFilter.loads") == 0, "Advanced outside current filter"
    expect(caption).to_contain_text("DSC00003.JPG")
    expect(page.locator("#pIndex")).to_have_text("1 / 1")
    page.evaluate("saveFilter.restore()")
    page.select_option("#pFilter", "all")
    print("PASS changing filter during quick save keeps selection in the new list")
    page.click("#pSetup")
    page.uncheck("#pQuick")
    page.click("#pSetup")
    print("PASS quick culling saves a single mark before advancing")
    page.click("#pBack")
    expect(page.locator("#pNotice")).to_have_text("Pending write")
    expect(page.locator("#studio")).to_be_visible()
    assert not errors, errors
    print("PASS stay in photo mode if a write is pending")
    blocked = False
    page.click("#pBack")
    expect(page.locator("#studio")).to_be_hidden()
    page.wait_for_function("urls.size===0")

    shots.extend(dict(id=i, name=f"DSC{i:05}.JPG", rating=5 if i==10 else 0, pick=0, raw=True) for i in range(5, 23))
    page.click("#photoMode")
    expect(caption).to_contain_text("DSC00022.JPG")
    check_settings(page)
    check_idle_folder(page)
    check_held_keys(page, caption, thumbs)
    check_deferred(page, caption, shots)
    for i in range(21, 0, -1):
        page.keyboard.press("ArrowLeft")
        expect(caption).to_contain_text(f"DSC{i:05}.JPG")
        page.wait_for_function(loaded)
        assert page.evaluate("urls.size<=15")
    page.click("#pBack")
    expect(page.locator("#studio")).to_be_hidden()
    page.wait_for_function("urls.size===0")
    assert not errors, errors
    print("PASS bounded thumbnail cache and release of all URLs across sessions")


if __name__ == "__main__":
    with sync_playwright() as pw:
        with pw.chromium.launch(args=["--disable-webgl"]) as browser:
            check(browser.new_page(viewport={"width": 1280, "height": 853}, device_scale_factor=2.25))
