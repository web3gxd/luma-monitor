"""Check phone layout and touch gestures on a 16:9 local demo. No camera access."""
from playwright.sync_api import sync_playwright
from web_smoke import static_site


# Boxes are in CSS pixels. Match the physical Pixel 9 insets at DPR 2.625.
CHECK_TARGETS = """() => {
    const r=Android.radius()/devicePixelRatio,w=innerWidth,h=innerHeight;
    const cuts=JSON.parse(Android.cutouts()).map(c=>c.map(x=>x/devicePixelRatio));
    const valid=(x,y)=>x>=0&&y>=0&&x<w&&y<h&&
        Math.hypot(Math.max(0,r-x,x-w+r),Math.max(0,r-y,y-h+r))<=r;
    const controls=[...document.querySelectorAll('#dock button')].filter(el=>el.offsetWidth);
    const fail={};
    for (const b of controls) {
        const {left:x,top:y,width:a,height:d,right,bottom}=b.getBoundingClientRect();
        const issue=name=>(fail[b.id]||=[]).push(name);
        if(cuts.some(c=>x<c[2]&&right>c[0]&&y<c[3]&&bottom>c[1]))issue('cutout');
        if(a<32||d<32)issue('small');
        if(b.scrollWidth>b.clientWidth+1||b.scrollHeight>b.clientHeight+1)issue('overflow');
        for(const [tx,ty] of [[.5,.5],[.25,.25],[.75,.75],[.75,.25],[.25,.75]]){
            if(!valid(x+a*tx,y+d*ty)||document.elementFromPoint(x+a*tx,y+d*ty)?.closest('button')!==b){
                issue('target');break;
            }
        }
        const icon=b.querySelector('svg,i');
        if(icon&&icon.getClientRects().length){
            const rc=icon.getBoundingClientRect();
            if([rc.left,rc.right].some(X=>[rc.top,rc.bottom].some(Y=>!valid(X,Y))))issue('icon');
        }
    }
    for(const id of ['badge','film','telemetry','reading','legend','plot','clip','player']){
        const el=$(id);
        if(!el||!el.offsetWidth)continue;
        const rc=el.getBoundingClientRect();
        if(!valid(rc.left+5,rc.top+5)||!valid(rc.right-5,rc.bottom-5))fail[id]=['corner'];
        const mid=document.elementFromPoint(rc.x+rc.width*.5,rc.y+rc.height*.5);
        if(mid?.closest('#dock button')||(mid?.closest('aside')&&id!='plot'&&id!='clip'))fail[id]=['covered'];
    }
    const rec=getComputedStyle(view,'::after'),box=view.getBoundingClientRect();
    if(rec.content==='none'||getComputedStyle(view).outlineStyle!=='none')fail.stroke=true;
    for(const [name,x,y] of [['TopLeft',box.left,box.top],['TopRight',w-box.right,box.top],
            ['BottomRight',w-box.right,h-box.bottom],['BottomLeft',box.left,h-box.bottom]]){
        const arc=parseFloat(rec['border'+name+'Radius']);
        if(Math.abs(arc-Math.max(0,r-Math.max(0,x,y)-2))>.1)fail[name]=arc;
    }
    return {visible:controls.length,fail};
}"""


def connected_layouts(browser,origin):
    page=browser.new_page(viewport={"width":923,"height":411},is_mobile=True,has_touch=True)
    page.add_init_script("""window.Android={awake(){},bright(){},
        radius(){return (window.R||0)*devicePixelRatio},
        cutouts(){return JSON.stringify(window.cut?[window.cut.map(n=>n*devicePixelRatio)]:[])}}""")
    page.goto(origin)
    page.wait_for_function("original.width>1")
    page.evaluate("""() => {
        source='wifi';resetView();connected(true);
        displayStatus({battery:85,rec:1,dest:17,seconds:3600,photos:742,
            settings:{mode:{value:0x78053},shutter:{value:65586},aperture:{value:400},
            iso:{value:800},ev:{value:333},focus:{value:0x8004}}});
        $('plot').value='wave';
    }""")
    checks=0
    for w,h,r in [(923,411,132/2.625),(876,412,45),(740,360,39),(700,390,34),(667,320,38),
                  (411,923,132/2.625),(360,800,37),(320,674,33)]:
        page.set_viewport_size(dict(width=w,height=h))
        cuts = ([[0,h/2-21,66,h/2+21],[w-66,h/2-21,w,h/2+21]] if w>h
                else [[w/2-21,0,w/2+21,66]])
        for layout in (["panel","studio","edges"] if w>h else ["panel"]):
            for cut in cuts:
                page.evaluate("""async ([layout,r,cut])=>{
                    window.cut=cut;window.R=r;
                    $('arrangement').value=layout;refreshOptions();
                    await new Promise(requestAnimationFrame);await new Promise(requestAnimationFrame);
                }""",[layout,r,cut])
                actual=page.evaluate(CHECK_TARGETS)
                assert actual=={"visible":16,"fail":{}},(w,h,layout,cut,actual)
                checks+=1
    page.close()
    print(f"PASS {checks} live layouts, Sony REC, cutouts, rounded corners and hit targets",flush=True)


def swipe(session, start, end):
    for action, y in (("touchStart", start), ("touchMove", (start+end)//2),
                      ("touchMove", end), ("touchEnd", end)):
        points = [] if action == "touchEnd" else [{"x":300, "y":y}]
        session.send("Input.dispatchTouchEvent", {"type":action,"touchPoints":points})


def focus_gestures(browser, origin):
    page = browser.new_page(viewport={"width": 923, "height": 411}, is_mobile=True, has_touch=True)
    session = page.context.new_cdp_session(page)
    errors = []
    page.on("pageerror", lambda e: errors.append(str(e)))
    page.add_init_script("window.Android={awake(){},bright(){},cutouts(){return '[]'}}")
    page.goto(origin)
    page.wait_for_function("original.width>1")
    box = page.evaluate("""() => {
        source='usb';resetView();connected(true);
        displayStatus({battery:85,rec:0,dest:17,photos:742,touch:1,settings:{}});
        window.sent=[];request=async cmd=>{sent.push(cmd);return status;};
        toggleSide(true);
        return view.getBoundingClientRect().toJSON();
    }""")
    x, y = round(box["x"] + box["width"] * .35), round(box["y"] + box["height"] * .4)

    def verify(case, expected=None):
        calls = page.evaluate("sent.splice(0)")
        if calls != (expected or []):
            errors.append((case, calls))

    page.touchscreen.tap(x, y)
    expected = [round((x-box["x"])/box["width"]*639), round((y-box["y"])/box["height"]*479)]
    verify("tap", ["tap:%d:%d" % tuple(expected)])
    page.mouse.click(x, y, button="right")
    verify("right click")
    page.mouse.move(x, y)
    page.mouse.down()
    page.mouse.move(x+92, y)
    page.mouse.move(x, y)
    page.mouse.up()
    verify("drag then return")
    fingers = [{"x": x, "y": y, "id": 0}, {"x": x+90, "y": y, "id": 1}]
    for action, points in [("touchStart", fingers), ("touchEnd", [])]:
        session.send("Input.dispatchTouchEvent", {"type": action, "touchPoints": points})
    verify("two fingers")
    swipe(session, 100, 265)
    assert page.evaluate("locked")
    page.touchscreen.tap(x, y)
    swipe(session, 265, 100)
    assert not page.evaluate("locked")
    verify("clean")
    page.evaluate("hint('No frames')")
    page.touchscreen.tap(x, y)
    verify("no signal")
    page.evaluate("""() => {
        resetView();$('zoom').click();
        Object.assign(opt,{safe:true,crop:true,safeSize:80,flip:true});
        repaint(true);
    }""")
    page.touchscreen.tap(x, y)
    u, v = (x-box["x"])/box["width"], (y-box["y"])/box["height"]
    verify("mirrored crop", [f"tap:{round((.5+(.5-u)/2.5)*639)}:{round((.5+(v-.5)/2.5)*479)}"])
    page.evaluate("() => {window.latest=null;request=()=>new Promise(r=>latest=r);}")
    page.touchscreen.tap(x, y)
    delayed = page.evaluate("""async () => {
        if(!latest)throw Error('Missing focus request');
        $('zoom').click();latest({});await Promise.resolve();
        latest=null;return !!afPoint;
    }""")
    if delayed:
        errors.append("focus after changing magnification")
    page.touchscreen.tap(x, y)
    stale = page.evaluate("""async () => {
        if(!latest)throw Error('Missing focus request');
        version++;connected(false);source='demo';resetView();
        latest({});await Promise.resolve();
        return [!!afPoint,$('zoom').getAttribute('aria-pressed')];
    }""")
    if stale != [False, "false"]:
        errors.append(("after source change", stale))
    assert not errors, errors
    print("PASS tap focus, mirrored crop, gestures, stale replies and zoom reset", flush=True)
    page.close()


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
    with static_site() as origin, sync_playwright() as pw:
        with pw.chromium.launch(args=["--enable-unsafe-swiftshader"]) as browser:
            focus_gestures(browser, origin)
            layouts(browser, origin)
            connected_layouts(browser,origin)
