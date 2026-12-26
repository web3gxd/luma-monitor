"""Verify that preferences cannot interrupt monitoring or flood the Android bridge."""
from playwright.sync_api import sync_playwright
from web_smoke import static_site


INIT = """() => {
    window.awakeCalls=0;window.writes=0;
    window.Android={awake(){awakeCalls++},bright(){},cutouts(){return '[]'}};
    const save=Storage.prototype.setItem;
    Storage.prototype.setItem=function(k,v){
        if(k==='look-v1')writes++;
        if(window.failWrite)throw new DOMException('Full','QuotaExceededError');
        return save.call(this,k,v);
    };
}"""

EXERCISE = """async () => {
    const count=awakeCalls;
    writes=0;
    const el=$('safeSize');
    for(let i=0;i<8;i++){
        el.value=80+i;
        el.dispatchEvent(new Event('input'));
        await new Promise(requestAnimationFrame);
    }
    el.dispatchEvent(new Event('change'));
    await new Promise(requestAnimationFrame);
    const drag={writes, awake:awakeCalls-count, value:opt.safeSize};
    $('awake').click();
    const wake=awakeCalls-count;
    $('log').click();
    const log=opt.log;
    $('side').click();
    const hidden=document.body.classList.contains('hideSide');
    const realStream=stream;
    stream=()=>{};
    request=async()=>({online:true,rec:0,settings:{},dest:17,photos:10});
    await connect('usb');
    clearTimeout(pollTimer);
    savedCameras();
    const saved=$('savedCameras').querySelectorAll('button').length;
    $('savedCameras').querySelector('button:last-child')?.click();
    const removed=!$('savedCameras').childElementCount;
    stream=realStream;
    return {drag,wake,log,hidden,online,saved,removed};
}"""


def check(browser,origin,mode):
    with browser.new_context() as context:
        page=context.new_page()
        errors=[]
        page.on("pageerror",lambda e:errors.append(str(e)))
        script=f"({INIT})();"
        if mode=="denied":
            script+="""for(const name of ['sessionStorage','localStorage']){
                Object.defineProperty(window,name,{get(){throw new DOMException('Disabled','SecurityError')}});
            }"""
        if mode=="full":
            script+="window.failWrite=true;"
        page.add_init_script(script)
        page.goto(origin+"#test-session")
        page.wait_for_timeout(300)
        if errors:
            return errors
        page.wait_for_function("original.width>1")
        assert page.evaluate("ticket==='test-session'&&!location.hash")
        result=page.evaluate(EXERCISE)
        if errors:
            return errors
        if mode=="saved":
            page.reload()
            page.wait_for_function("original.width>1")
            result["restored"]=page.evaluate("""opt.safe&&opt.safeSize==='87'&&opt.log&&!opt.awake&&
                document.body.classList.contains('hideSide')""")
        return result


if __name__=="__main__":
    with static_site() as origin,sync_playwright() as pw:
        with pw.chromium.launch(args=["--disable-webgl"]) as browser:
            expected=dict(drag=dict(writes=1,awake=0,value="87"),wake=1,
                          log=True,hidden=True,online=True,saved=2,removed=True)
            failed=[]
            for mode in ("saved","denied","full"):
                result=check(browser,origin,mode)
                target=expected.copy()
                if mode=="saved":
                    target["restored"]=True
                if mode=="denied":
                    target["drag"]={**expected["drag"],"writes":0}
                if result!=target:
                    failed.append(mode)
                print("FAIL" if mode in failed else "PASS",mode,result,flush=True)
            assert not failed,failed
