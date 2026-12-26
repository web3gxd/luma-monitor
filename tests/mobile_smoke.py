"""Check phone layout and touch gestures on a 16:9 local demo. No camera access."""
from functools import partial
from http.server import ThreadingHTTPServer
import threading
from playwright.sync_api import sync_playwright
from web_smoke import StaticWeb, WEB

def swipe(session, start, end):
    for action, y in (("touchStart", start), ("touchMove", (start+end)//2),
                      ("touchMove", end), ("touchEnd", end)):
        points = [] if action == "touchEnd" else [{"x":300, "y":y}]
        session.send("Input.dispatchTouchEvent", {"type":action,"touchPoints":points})


def layouts(browser, origin):
    page = browser.new_page(viewport={"width":876, "height":412}, is_mobile=True, has_touch=True)
    session = page.context.new_cdp_session(page)
    errors = []
    page.on("pageerror", lambda e: errors.append(str(e)))
    page.add_init_script("window.Android={awake(){},bright(){},radius(){return innerWidth===923?50:0},cutouts(){return JSON.stringify(window.cuts||[])}}")
    page.goto(origin)
    page.wait_for_function("document.getElementById('pixels').textContent==='1280×720'")
    page.tap("#log")
    page.tap("#false")
    for w,h in [(923,411),(876,412),(914,411),(740,360),(700,390)]:
        page.set_viewport_size(dict(width=w,height=h))
        for mode in ("panel","studio","edges"):
            page.wait_for_timeout(200)
            actual = page.evaluate("document.body.dataset.layout")
            assert actual == mode,(w,mode,actual)
            box = page.locator("#view").bounding_box()
            hist = page.locator("aside").bounding_box()
            assert abs(box["width"]/box["height"] - 16/9)<.001
            assert hist["width"] >= 175 and hist["height"] > 70
            if mode != "edges":
                assert box["x"] == 0
            if mode == "studio":
                assert hist["x"] >= box["width"] - 1
            else:
                assert abs(box["height"]-h)<1
            buttons = page.locator("#dock button:visible").evaluate_all(
                "buttons => buttons.map(b => [b.id,b.offsetWidth,b.offsetHeight])")
            assert all(x>32 and y>32 for _,x,y in buttons),buttons
            edge=66 if w==923 else 51
            for cut in [[0,h/2-24,edge,h/2+24],[w-edge,h/2-24,w,h/2+24],None]:
                overlaps = page.evaluate("""async cut=>{
                    window.cuts=cut?[cut]:[];
                    adjustCutout();
                    await new Promise(requestAnimationFrame);
                    return [...document.querySelectorAll('#dock button')].filter(b=>{
                        const r=b.getBoundingClientRect();
                        return r.width && (document.elementFromPoint(r.x+r.width/2,r.y+r.height/2)?.closest('button')!==b ||
                            (cut && r.left<cut[2] && r.right>cut[0] && r.top<cut[3] && r.bottom>cut[1]));
                    }).map(b=>b.id);
                }""",cut)
                assert not overlaps, (mode,w,cut,overlaps)
            swipe(session,75,260)
            page.wait_for_selector("body.clean",state="attached",timeout=3000)
            assert page.locator("#guides, #badge, #look, aside, #topInfo, .rail button").evaluate_all(
                "items => items.every(b => b.getClientRects().length===0)")
            swipe(session,260,75)
            page.wait_for_selector("#layout",state="visible")
            assert page.get_attribute("#log","aria-pressed") == "true"
            assert page.get_attribute("#false","aria-pressed") == "true"
            page.wait_for_timeout(450)
            page.tap("#layout")
            new_mode = {"panel":"studio","studio":"edges","edges":"panel"}[mode]
            page.wait_for_selector("body[data-layout="+new_mode+"]", timeout=2500)
        print(f"PASS {w}x{h} all layouts, aspect, scopes, swipe down/up and restore",flush=True)
    page.tap("#layout")
    page.reload()
    page.wait_for_selector("body[data-layout=studio]")
    assert not errors,errors


if __name__ == "__main__":
    with ThreadingHTTPServer(("127.0.0.1",0),partial(StaticWeb,directory=str(WEB))) as server:
        thread=threading.Thread(target=server.serve_forever,daemon=True)
        thread.start()
        try:
            with sync_playwright() as pw:
                with pw.chromium.launch(args=["--enable-unsafe-swiftshader"]) as browser:
                    layouts(browser,f"http://127.0.0.1:{server.server_port}/")
        finally:
            server.shutdown()
            thread.join()
