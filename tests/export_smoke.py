"""Use a fake Android bridge, a synthetic canvas and no physical media inputs."""
from playwright.sync_api import sync_playwright
from web_smoke import static_site


PROBE = r"""async () => {
    const report={};
    let active=false,parts=[],failure='',cancels=0;
    Object.assign(Android,{
        begin(){active=true;parts=[];return true;},
        chunk(data){
            if(data.length>524288||failure==='chunk')return false;
            if(failure==='storage')throw Error('Storage lost');
            parts.push(atob(data));return true;
        },
        finish(){
            if(failure==='finish')return false;
            active=false;return true;
        },
        cancel(){active=false;cancels++;}
    });
    const bytes=new Uint8Array(2*384*1024+777);
    for(let i=0;i<bytes.length;i++)bytes[i]=(i*7+93)&255;
    const file=new Blob([bytes],{type:'video/webm'});
    const native=Uint8Array.prototype.toBase64;
    for(const mode of ['native','fallback']) {
        Uint8Array.prototype.toBase64=mode==='fallback'?undefined:native;
        await save(file,'capture.webm');
        const joined=parts.join('');
        report[mode]=!active&&!saving&&joined.length===bytes.length&&bytes.every((x,i)=>x===joined.charCodeAt(i));
        report[mode+'Chunks']=parts.length===3||parts.length;
    }
    Uint8Array.prototype.toBase64=native;
    for(failure of ['chunk','storage','finish']){
        let failed=false;
        try {await save(file,'capture.webm');}catch{failed=true;}
        report[failure]=failed&&!active&&!saving;
    }
    failure='';
    await save(file,'capture.webm');
    report.retry=!active&&!saving&&cancels>=3;

    await changeSource('uvc');
    feed(makeCanvas(160,90),160,90);
    let stopped,track;
    window.MediaRecorder=class{
        static isTypeSupported(){return true;}
        constructor(stream){this.stream=stream;track=stream.getVideoTracks()[0];}
        start(){this.state='recording';}
        stop(){
            this.state='inactive';
            this.ondataavailable({data:new Blob([bytes.subarray(0,512)])});
            stopped=this.onstop();
        }
    };
    async function record(){
        await $('local').onclick();
        stopLocal();
        await stopped;
    }
    const guarded=()=>!window.dispatchEvent(new Event('beforeunload',{cancelable:true}));
    failure='chunk';
    await record();
    const unsaved=$('takes').firstElementChild;
    report.partial=!!unsaved&&!recorder&&track.readyState==='ended'&&guarded();
    failure='';
    for(let i=0;i<7;i++)await record();
    report.kept=unsaved.isConnected&&$('takes').childElementCount<=6&&guarded();
    await unsaved.lastElementChild.onclick();
    report.manualRetry=!guarded()&&parts.join('').length===512;
    // Logical clip sizes allow testing the retention limit without allocating big videos.
    const realSave=save;
    save=async()=>{};
    for(let i=0;i<3;i++)await addTake({size:132*1024*1024},'fake-'+i+'.webm');
    await addTake({size:256*1024*1024+777},'last-chunk.webm');
    save=realSave;
    report.trimmed=$('takes').childElementCount===1||$('takes').childElementCount;
    failure='finish';
    for(let i=0;i<6;i++)await record();
    const pending=()=>$('takes').querySelectorAll('[data-pending]').length;
    await $('local').onclick();
    report.blockCount=!recorder&&pending()===6;
    if(recorder)await record();
    report.warnOnce=handleBack()&&!handleBack();
    failure='';
    for(const row of [...$('takes').children])await row.lastElementChild.onclick();
    report.retryAll=!guarded()&&pending()===0;
    save=async()=>{throw Error('Storage full');};
    await addTake({size:256*1024*1024},'full.webm');
    await $('local').onclick();
    report.blockSize=!recorder&&pending()===1;
    if(recorder)await record();
    save=async()=>{};
    for(const row of [...$('takes').children])await row.lastElementChild.onclick();
    save=realSave;
    await record();
    report.reuse=!guarded()&&pending()===0&&track.readyState==='ended';
    return report;
}"""


if __name__=="__main__":
    with static_site() as origin,sync_playwright() as pw:
        with pw.chromium.launch(args=["--disable-webgl"]) as browser:
            page=browser.new_page(viewport={"width":923,"height":411},is_mobile=True,has_touch=True)
            errors=[]
            page.on("pageerror",lambda e: errors.append(str(e)))
            page.add_init_script("window.Android={awake(){},bright(){},cutouts(){return '[]'}}")
            page.goto(origin)
            page.wait_for_function("original.width>1")
            results=page.evaluate(PROBE)
            for name,result in results.items():
                print("PASS" if result is True else "FAIL",name,result,flush=True)
            assert not errors,errors
            assert all(value is True for value in results.values()),results
