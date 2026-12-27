"""Reproduce pause/resume, signal loss and recording races without hardware."""
from playwright.sync_api import sync_playwright
from web_smoke import static_site


PROBE = r"""async () => {
    const report={};
    const rates=[];
    Android.previewRate=on=>rates.push(on);
    const oldProfile=$('performance').value;
    $('performance').value='high';refreshOptions(false);
    fps=30;
    connected(true);connected(false);
    report.previewRate=rates.length===2&&rates[0]===true&&rates[1]===false||rates.slice();
    rates.length=0;
    fps=25;connected(true);
    report.slowCamera=!rates.includes(true);
    fps=30;connected(true);
    $('phoneMenu').click();
    report.menuRate=dialog.open&&rates.at(-1)===false;
    dialog.close();
    await new Promise(resolve=>dialog.addEventListener('close',resolve,{once:true}));
    report.closeRate=rates.at(-1)===true;
    $('performance').value='medium';refreshOptions(false);
    report.mediumRate=rates.at(-1)===false;
    connected(false);fps=0;
    $('performance').value=oldProfile;refreshOptions(false);
    $('phoneMenu').click();
    report.backMenu=dialog.open&&handleBack()&&!dialog.open;
    setLock(true);
    report.backClean=handleBack()&&!locked;
    saving=true;
    report.backSaving=handleBack();
    saving=false;
    report.backHome=handleBack()===false;
    const shown=hidden=>{
        Object.defineProperty(document,'hidden',{value:hidden,configurable:true});
        document.dispatchEvent(new Event('visibilitychange'));
    };
    const good={online:true,battery:80,settings:{},rec:0,dest:17,photos:10};
    const realStream=stream;
    let release,attempts=0,streams=0;
    const barrier=new Promise(r=>release=r);
    request=async cmd=>{
        if(cmd==='disconnect')return barrier;
        attempts++;return good;
    };
    stream=()=>streams++;
    connected(true);displayStatus(good);
    const a=connect('usb'), b=connect('wifi');
    release();
    await Promise.all([a,b]);
    clearTimeout(pollTimer);
    report.singleConnect=(attempts===1&&streams===1)||[attempts,streams];

    const replies=[];
    request=()=>new Promise(r=>replies.push(r));
    const first=poll(version);
    for(let i=0;i<5;i++){shown(true);shown(false);}
    report.singleStatus=replies.length===1||replies.length;
    replies.forEach(r=>r(good));
    await first;
    await Promise.resolve();
    clearTimeout(pollTimer);

    let shutters=0, finish;
    request=()=>new Promise(r=>{shutters++;finish=r;});
    const click=$('photo').onclick();
    displayStatus(good);
    $('photo').click();
    report.singleShutter=shutters===1||shutters;
    finish(good);
    if(shutters===1)await click;
    const failed=$('rec').onclick();
    connected(false);version++;
    finish(good);
    await failed;
    report.noRec=!pending&&$('rec').hidden&&!view.classList.contains('recording');
    connected(true);displayStatus(good);

    stream=realStream;
    const originalFetch=window.fetch, timer=window.setTimeout, delays=[];
    let queries=0;
    window.fetch=async ()=>{
        if(++queries===14)version++;
        return {ok:true,status:204};
    };
    window.setTimeout=(fn,ms)=>{delays.push(ms);return timer(fn,0);};
    frameTime=waitingSince=performance.now()-6000;
    await stream(version);
    window.setTimeout=timer;window.fetch=originalFetch;
    report.emptyBackoff=(delays.at(-1)>=200&&delays[0]<=30)||delays;
    report.stale=!$('badge').textContent.includes('LIVE')&&!$('warning').hidden;
    const input=makeCanvas(200,100);
    feed(input,200,100);
    report.recovered=$('badge').textContent.includes('LIVE')&&$('warning').hidden;
    $('freeze').click();
    report.backFrozen=frozen&&handleBack()&&!frozen&&online;
    feed(input,200,100);$('freeze').click();
    request=async()=>{throw Error('offline')};
    await poll(version);
    report.backAfterLoss=!frozen&&!handleBack();
    report.lost=!online&&!$('badge').textContent.includes('LIVE')&&$('rec').hidden;
    await changeSource('uvc');
    feed(input,200,100);

    // Simulate granting permission after the app has left and re-entered the foreground.
    let micResolve,starts=0;
    const track={stopped:false,stop(){this.stopped=true;}};
    let tracks, canvasTrack;
    original.captureStream=()=>{
        canvasTrack={...track,stopped:false};
        const acquired=tracks=[canvasTrack];
        return {addTrack:t=>acquired.push(t),getTracks:()=>acquired};
    };
    navigator.mediaDevices.getUserMedia=()=>new Promise(r=>micResolve=r);
    window.MediaRecorder=class{
        static isTypeSupported(){return true;}
        constructor(input){this.stream=input;}
        start(){this.state='recording';starts++;}
        stop(){this.state='inactive';this.onstop();}
    };
    $('mic').click();
    const start=$('local').onclick();
    feed(input,200,100);
    report.waitMic=$('local').disabled&&$('mic').disabled;
    shown(true);shown(false);
    report.cancelledVideo=canvasTrack.stopped;
    micResolve({getAudioTracks:()=>[track]});
    await start;
    report.cancelledMic=(!starts&&track.stopped&&!recorder)||[starts,track.stopped];
    if(recorder)stopLocal();
    const pendingMic=$('local').onclick();
    const late={...track,stopped:false};
    const cancelBack=handleBack();
    micResolve({getAudioTracks:()=>[late]});
    await pendingMic;
    report.backMic=cancelBack&&late.stopped&&canvasTrack.stopped&&!recorder&&!pendingTake;
    const next=$('local').onclick();
    const audio={...track,stopped:false};
    micResolve({getAudioTracks:()=>[audio]});
    await next;
    report.started=!!recorder&&$('local').classList.contains('active')&&!$('local').disabled;
    const rec=recorder, originalStop=rec.onstop;
    rec.onstop=()=>{};
    shown(true);
    report.released=tracks.every(t=>t.stopped);
    await changeSource('demo');
    await originalStop();
    shown(false);
    report.reset=!recorder&&$('local').disabled&&$('mic').disabled&&!$('local').classList.contains('active');

    await changeSource('uvc');
    feed(input,200,100);
    navigator.mediaDevices.getUserMedia=async()=>{throw Error('Permission denied');};
    await $('local').onclick();
    report.denied=!recorder&&canvasTrack.stopped&&!$('local').disabled&&!$('mic').disabled;
    let requestVideo;
    $('source').click();
    navigator.mediaDevices.enumerateDevices=async()=>[{kind:'videoinput',deviceId:'synthetic'}];
    navigator.mediaDevices.getUserMedia=()=>new Promise(r=>requestVideo=r);
    await $('uvc').onclick();
    const opening=$('devices').querySelector('button').onclick();
    const camera={...track,stopped:false};
    await changeSource('demo');
    requestVideo({getVideoTracks:()=>[camera],getTracks:()=>[camera]});
    await opening;
    report.cancelledVideoInput=source==='demo'&&camera.stopped;
    const capture=window.createImageBitmap;
    let decode;
    window.createImageBitmap=()=>new Promise(r=>decode=r);
    const stale=openFile(new File(['test'],'test.jpg',{type:'image/jpeg'}));
    await changeSource('file');
    const bitmap=makeCanvas(20,40);
    bitmap.close=()=>bitmap.closed=true;
    decode(bitmap);await stale;
    window.createImageBitmap=capture;
    report.cancelledImage=source==='file'&&bitmap.closed;
    return report;
}"""


RESUME = r"""async () => {
    const report={};
    const show=hidden=>{
        Object.defineProperty(document,'hidden',{value:hidden,configurable:true});
        visibility();
    };
    request=async()=>({online:true,settings:{},rec:0,dest:17,photos:10});
    const frame=makeCanvas(200,100);
    for(const mode of ['freeze','background']){
        source='usb';resetView();online=true;
        feed(frame,200,100);
        if(mode==='freeze')$('freeze').click();
        else show(true);
        frameTime=fpsTime=performance.now()-9000;
        let release;
        readLiveFrame=()=>new Promise(r=>release=r);
        const running=stream(version);
        if(mode==='freeze')$('freeze').click();
        else show(false);
        await Promise.resolve();
        const badge=$('badge').textContent;
        report[mode]=(!badge.includes('LIVE')&&$('warning').hidden&&
            $('still').disabled&&$('local').disabled&&!canFocus())||
            [badge,$('warning').hidden,$('still').disabled,$('local').disabled,canFocus()];
        feed(frame,200,100);
        report[mode+'Resume']=$('badge').textContent.includes('LIVE')&&$('warning').hidden&&
            !$('still').disabled&&!$('local').disabled&&canFocus();
        version++;release(null);await running;
        clearTimeout(pollTimer);clearTimeout(signalTimer);
    }
    for(const mode of ['freeze','background','late'])for(const stage of ['read','decode']) {
        source='usb';resetView();online=true;
        feed(frame,200,100);
        let release,hit,closed=false,requests=0;
        const blocked=new Promise(r=>hit=r);
        const block=()=>new Promise(r=>{release=r;hit();});
        const data=new Uint8Array([0]);
        readLiveFrame=async()=>{
            if(++requests===2){version++;return null;}
            if(stage==='read')await block();
            return data;
        };
        window.ImageDecoder=class {
            async decode(){
                if(stage==='decode')await block();
                frame.close=()=>closed=true;
                return {image:frame};
            }
            close(){}
        };
        const running=stream(version);await blocked;
        if(mode==='freeze'){$('freeze').click();$('freeze').click();}
        else if(mode==='background'){show(true);show(false);}
        else {
            const now=performance.now.bind(performance);
            performance.now=()=>now()+5000;
            watchSignal();
        }
        release();await running;
        report[mode+stage]=(mode==='late'?!$('warning').hidden:!!waitingSince)&&!canFocus()&&$('still').disabled&&
            !$('badge').textContent.includes('LIVE')&&(stage!=='decode'||closed);
        if(mode==='late')delete performance.now;
        clearTimeout(pollTimer);clearTimeout(signalTimer);
    }
    return report;
}"""


DAMAGED = r"""async () => {
    const routes=[], closed=[], shown=[], corrupt=new Set([1,3,5,6]);
    let decoders=0;
    source='usb';resetView();online=true;frameTime=performance.now();
    const image=n=>({width:64,height:64,n,close(){closed.push(n);}});
    window.ImageDecoder=class {
        async decode(){
            if(corrupt.has(routes.length))throw new DOMException('truncated JPEG','EncodingError');
            return {image:image(routes.length)};
        }
        close(){decoders++;}
    };
    window.createImageBitmap=async ()=>image(routes.length);
    readLiveFrame=async codec=>{
        if(routes.length===7){version++;return null;}
        routes.push(codec);
        return new Uint8Array(8);
    };
    feed=frame=>shown.push(frame.n);
    await stream(version);clearTimeout(signalTimer);
    return {routes,closed,shown,decoders};
}"""


PREVIEW = r"""async failure => {
    const report={};
    let fetched=0, requested=0;
    window.fetch=async (url,options)=>{
        if(url!=='/frame'||options.cache!=='no-store')throw Error('wrong fallback');
        fetched++;
        return new Response(new Uint8Array([5,6,7]),{headers:{'Content-Type':'image/jpeg'}});
    };
    JpegPreview.postMessage=()=>requested++;
    const a=readLiveFrame(true);
    report.busy=await readLiveFrame(true)===null&&requested===1&&fetched===0;
    const data=new Uint8Array([255,216,255,42,255,217,0,0,6,0,0,0]).buffer;
    JpegPreview.onmessage({data});
    const frame=await a;
    report.direct=frame.buffer===data&&frame.byteOffset===0&&frame.byteLength===6&&frame[5]===217;
    const b=readLiveFrame(true);
    JpegPreview.onmessage({data:new ArrayBuffer(0)});
    report.empty=await b===null&&fetched===0;
    report.legacyDecoder=(await readLiveFrame(false)) instanceof Blob&&requested===2&&fetched===1;
    const timer=window.setTimeout;
    if(failure==='late'){
        source='wifi';
        let deadline=0;
        window.setTimeout=(fn,ms)=>{
            deadline=ms;
            return timer(fn,ms>5400?100:0);
        };
        JpegPreview.postMessage=()=>timer(()=>JpegPreview.onmessage({data}),10);
        const first=await readLiveFrame(true);
        window.setTimeout=timer;
        const second=await readLiveFrame(true);
        report.keptBinary=deadline>7000&&first?.byteLength===6&&second?.byteLength===6&&
            !!previewPort&&fetched===1;
        return report;
    }
    if(failure==='timeout')window.setTimeout=fn=>timer(fn,0);
    JpegPreview.postMessage=()=>{
        requested++;
        if(failure==='throw')throw Error('bridge closed');
        if(failure==='invalid')JpegPreview.onmessage({data:'invalid'});
        if(failure==='size')JpegPreview.onmessage({data:new Uint8Array([255,216,255,42,255,217,17,0,0,0]).buffer});
        if(failure==='short')JpegPreview.onmessage({data:new ArrayBuffer(3)});
    };
    report.fail=await readLiveFrame(true)===null;
    window.setTimeout=timer;
    JpegPreview.onmessage({data});
    const fallback=await readLiveFrame(true);
    report.fallback=requested===3&&fetched===2&&new Uint8Array(fallback)[0]===5;
    return report;
}"""


if __name__ == "__main__":
    with static_site() as origin, sync_playwright() as pw:
        with pw.chromium.launch(args=["--disable-webgl"]) as browser:
            page = browser.new_page(viewport={"width": 923, "height": 411}, is_mobile=True, has_touch=True)
            errors = []
            page.on("pageerror", lambda e: errors.append(str(e)))
            page.add_init_script("window.Android={awake(){},bright(){},cutouts(){return '[]'}}")
            page.goto(origin)
            page.wait_for_function("original.width>1")
            results = page.evaluate(PROBE)
            for name, result in results.items():
                print("PASS" if result is True else "FAIL", name, result, flush=True)
            assert not errors, errors
            assert all(value is True for value in results.values()), results
            page.reload()
            page.wait_for_function("original.width>1")
            resumed = page.evaluate(RESUME)
            assert all(value is True for value in resumed.values()), resumed
            print("PASS fresh frame required after freeze, background or delayed frame", flush=True)
            page.reload()
            page.wait_for_function("original.width>1")
            damaged = page.evaluate(DAMAGED)
            assert damaged == dict(routes=[True] * 6 + [False], closed=[2, 4, 7],
                                   shown=[2, 4, 7], decoders=6), damaged
            print("PASS isolated and repeated JPEG decode failures", flush=True)
            page.add_init_script("window.JpegPreview={}")
            for failure in ("throw", "timeout", "invalid", "size", "short", "late"):
                page.reload()
                page.wait_for_function("original.width>1")
                results = page.evaluate(PREVIEW, failure)
                assert all(value is True for value in results.values()), (failure, results)
                print("PASS binary preview and fallback", failure, flush=True)
            assert not errors, errors
