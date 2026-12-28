'use strict';
const $=id=>document.getElementById(id);
const icons={
    layout:'M2 4h20v16H2zM15 4v16M15 12h7M18 8h1M18 16h1',
    curve:'M3 3v18h18M6 17c10 0 2-12 15-12',
    limits:'M2 5h20L12 21zM12 5v16M7 8h5M9 11h3M10 14h2',
    sun:'M17 12a5 5 0 1 1-10 0 5 5 0 1 1 10 0M12 2v2m0 16v2M2 12h2m16 0h2M5 5l1 1m12 12 1 1M5 19l1-1M18 6l1-1',
    connect:'M3 8V5a2 2 0 0 1 2-2h3M16 3h3a2 2 0 0 1 2 2v3M21 16v3a2 2 0 0 1-2 2h-3M8 21H5a2 2 0 0 1-2-2v-3M7 12h10M12 7v10',
    folder:'M2 6a2 2 0 0 1 2-2h5l2 3h9a2 2 0 0 1 2 2v10H2zM2 10h20',
    lock:'M5 10h14v11H5zM8 10V7a4 4 0 0 1 8 0v3M12 14v3',
    panel:'M3 4h18v16H3zM15 4v16M7 14v-2m4 2V9',
    full:'M3 9V3h6M15 3h6v6M21 15v6h-6M9 21H3v-6',
    tune:'M3 6h3m4 0h11M3 12h11m4 0h3M3 18h5m4 0h9M6 4v4h4V4zM14 10v4h4v-4zM8 16v4h4v-4z',
    zebra:'M3 5h18v14H3zM3 12l5-7m-5 14L13 5M8 19 18 5m-5 14 8-11m-3 11 3-4',
    peak:'M2 12h4l3-7 5 14 3-7h5M3 5V3h3M18 3h3v2M21 19v2h-3M6 21H3v-2',
    layers:'M12 3 2 8l10 5 10-5zM2 12l10 5 10-5M2 16l10 5 10-5',
    grid:'M3 3h18v18H3zM9 3v18M15 3v18M3 9h18M3 15h18',
    cube:'M12 2 3 7v10l9 5 9-5V7zM3 7l9 5 9-5M12 12v10',
    more:'M5 11a1 1 0 1 0 0 2 1 1 0 1 0 0-2M12 11a1 1 0 1 0 0 2 1 1 0 1 0 0-2M19 11a1 1 0 1 0 0 2 1 1 0 1 0 0-2',
    zoom:'M18 10.5a7.5 7.5 0 1 1-15 0 7.5 7.5 0 1 1 15 0M16 16l5 5M7 10.5h7m-3.5-3.5v7',
    cross:'M20 12a8 8 0 1 1-16 0 8 8 0 0 1 16 0M12 2v5M12 17v5M2 12h5M17 12h5M12 12h.1',
    pause:'M6 4h3v16H6zM15 4h3v16h-3z',play:'M6 4l13 8L6 20z',
    split:'M9 4H3v16h6M15 4h6v16h-6M12 2v20',
    save:'M4 15v5h16v-5M12 3v12M7 10l5 5 5-5',
    mute:'M3 3l18 18M9 4a3 3 0 0 1 6 1v6M5 10v1a7 7 0 0 0 11 6M19 10v1l-.5 3M12 18v4M8 22h8',
    mic:'M9 5a3 3 0 0 1 6 0v6a3 3 0 0 1-6 0zM5 10v1a7 7 0 0 0 14 0v-1M12 18v4M8 22h8',
    camera:'M2 7h5l2-3h6l2 3h5v13H2zM16 13a4 4 0 1 1-8 0 4 4 0 1 1 8 0',
    close:'M5 5l14 14M5 19 19 5',usb:'M12 21V3m-3 3 3-3 3 3M12 17 6 11V8m6 6 6-5V6',
    wifi:'M2 8q10-9 20 0M5 12q7-6 14 0M8 16q4-3 8 0M12 20h.1',
    monitor:'M2 4h20v13H2zM12 17v4M7 21h10',mountain:'M2 20 9 6l5 9 4-6 5 11z'
};
function icon(el,name) {
    el.querySelector('svg')?.remove();
    el.insertAdjacentHTML('afterbegin','<svg aria-hidden="true" viewBox="0 0 24 24"><path d="'+icons[name]+'"/></svg>');
    if(el.title) el.setAttribute('aria-label',el.title);
}
document.querySelectorAll('[data-icon]').forEach(el=>icon(el,el.dataset.icon));
const pressed=(id,on)=>$(id).setAttribute('aria-pressed',String(!!on));
const toggle=id=>$(id).getAttribute('aria-pressed')!=='true';
const android=!!window.Android, dialog=$('dialog'), video=$('video');
let ticket=location.hash.substring(1);
try {
    if(ticket)sessionStorage.ticket=ticket;
    else ticket=sessionStorage.ticket||'';
}catch{}
if(location.hash)history.replaceState(null,'',location.pathname);
const mobile=android || (!ticket && matchMedia('(pointer:coarse) and (max-width:1180px)').matches);
document.body.classList.toggle('mobile',mobile);
$('layoutChoice').hidden=!mobile;
// A disabled or full preferences store must not interrupt the live signal.
const temporaryPrefs=new Map();
function preference(key) {
    if(temporaryPrefs.has(key))return temporaryPrefs.get(key);
    try {return localStorage.getItem(key);}catch{return null;}
}
function setPreference(key,value) {
    try {
        localStorage.setItem(key,value);
        temporaryPrefs.delete(key);
    }catch{temporaryPrefs.set(key,value);}
}
const headers={'X-Luma':ticket};
let studio=null;
if(!android && ticket) {
    const photoMode=$('photoMode');
    photoMode.hidden=false;
    const ready=()=>{
        if(recorder||pendingTake||working)throw Error('Сначала заверши запись или подключение');
    };
    action('photoMode',async()=>{
        if(photoMode.disabled||studio)return;
        ready();
        photoMode.disabled=true;
        const wasFull=!!document.fullscreenElement;
        let full;
        try {
            // The fullscreen request needs the user's click, before the first await.
            if(!wasFull&&document.fullscreenEnabled)full=document.documentElement.requestFullscreen().catch(()=>{});
            if(!window.openStudio) {
                const script=document.createElement('script');
                script.src='studio.js';
                const loaded=new Promise((ok,fail)=>{script.onload=ok;script.onerror=()=>fail(Error('Не удалось открыть фото'));});
                document.head.append(script);
                try {await loaded;} finally {script.remove();}
            }
            await full;
            ready();
            window.openStudio(wasFull);
        } catch(e) {
            await full;
            if(!wasFull&&document.fullscreenElement)await document.exitFullscreen().catch(()=>{});
            throw e;
        } finally {photoMode.disabled=false;}
    });
}
$('uvc').hidden=$('full').hidden=android;
$('bright').hidden=$('sleepOption').hidden=!android;
action('bright',()=>{const on=toggle('bright');Android.bright(on);pressed('bright',on);});
let toastTimer;
function notify(msg) {
    clearTimeout(toastTimer);
    (dialog.open?dialog:document.body).append($('toast'));
    $('toast').textContent=msg;
    $('toast').hidden=false;
    toastTimer=setTimeout(()=>$('toast').hidden=true,3600);
}
function modal(id,title) {
    dialog.querySelector('h2').textContent=title;
    dialog.querySelectorAll('section').forEach(el=>el.hidden=el.id!==id);
    if(!dialog.open){dialog.showModal();syncPreviewRate();}
    dialog.scrollTop=0;
}
function tab(id) {
    for (const pane of document.querySelectorAll('.tab'))pane.hidden=pane.id!==id;
    for (const button of document.querySelectorAll('[data-tab]'))button.setAttribute('aria-pressed',String(button.dataset.tab===id));
    dialog.scrollTop=0;
}
for(const button of document.querySelectorAll('[data-tab]'))button.onclick=()=>tab(button.dataset.tab);
tab('frameTools');
$('close').onclick=()=>dialog.close();
dialog.onclick=e=>{
    if(e.target!==dialog)return;
    const r=dialog.getBoundingClientRect();
    if(e.clientX<r.left||e.clientX>r.right||e.clientY<r.top||e.clientY>r.bottom)dialog.close();
};
dialog.onclose=()=>{videoRequest=null;$('toast').hidden=true;syncPreviewRate();};
function action(id,fn) {
    $(id).onclick=async()=>{try{await fn();}catch(e){notify(e.message);}};
}
function pick(accept,fn) {
    const input=$('picker');
    input.value=''; input.accept=accept;
    input.onchange=async()=>{
        const f=input.files[0];
        if (f) try{await fn(f);}catch(e){notify(e.message);}
    };
    input.click();
}
async function request(cmd) {
    const res=await fetch('/api?cmd='+encodeURIComponent(cmd),{headers,cache:'no-store'});
    if (!res.ok) throw Error('Нет связи с приложением. Запусти LUMA заново');
    const data=await res.json();
    if(data.error) throw Error(data.error);
    if(data.online===false && cmd!=='disconnect' && cmd!=='ping')throw Error('Sony отключена');
    return data;
}
if(!android) setInterval(()=>request('ping').catch(()=>{}),15000);

let gpu=null,screenCtx;
const gpuCanvas=$('screen');
function useSoftware() {
    const next=gpuCanvas.cloneNode(false);
    gpuCanvas.replaceWith(next);gpu=null;
    screenCtx=next.getContext('2d');
}
try {gpu=monitorGpu(gpuCanvas);}catch(e){console.warn(e.message);}
if(!gpu)useSoftware();
else {
    gpuCanvas.addEventListener('webglcontextlost',e=>{
        e.preventDefault();
        if(!gpu)return;
        useSoftware();refreshOptions();notify('Ускорение недоступно · включён запасной режим');
    });
    gpuCanvas.addEventListener('webglcontextrestored',()=>{
        try {gpu=monitorGpu(gpuCanvas);}catch(e){console.warn(e.message);}
        if(!gpu)return;
        $('screen').replaceWith(gpuCanvas);screenCtx=null;
        refreshOptions();
    });
}
const original=makeCanvas(1,1), raw=original.getContext('2d',{willReadFrequently:!gpu,alpha:false});
const effect=makeCanvas(1,1).getContext('2d',{willReadFrequently:true});
const guide=$('guides').getContext('2d');
const view=$('view'), stage=$('stage');
let source='demo', version=0, frameTime=0, lastMeter=-1e4, lastInspect=0, fps=0, frames=0, fpsTime=0;
let pollTimer, polling, signalTimer, waitingSince=0, sleeping=false, liveEpoch=0, rateHint=false;
let opt={}, lut=null, reference=null, compare=null, divide=.5, inspector=false;
let zoom=1, cx=.5, cy=.5, pointer=[.5,.5], drag=null, frozen=false, afPoint=null;
let online=false, pending=null, status=null, locked=false, mediaUrl, recorder=null, working=false;
let pendingTake=null, videoRequest=null;
const presets={
    light:{fps:18,meter:1000,status:2600},
    medium:{fps:25,meter:500,status:1600},
    high:{fps:30,meter:200,status:950}
};
let budget=presets.medium;
let sampleRun=null;
function endMeasurement() {
    const r=sampleRun;
    if(!r)return;
    sampleRun=null;
    clearTimeout(r.timer);
    $('measure').textContent='Замерить 10 секунд';
    const seconds=(performance.now()-r.start)/1000;
    if(!r.frames) {
        $('metrics').textContent='Нет новых кадров. Открой видео или подключи Sony.';
        return;
    }
    const ms=(n,d)=>d?(n/d).toFixed(2)+' мс':'—';
    r.gaps.sort((a,b)=>a-b);
    const p95=r.gaps[Math.floor(.95*r.gaps.length)];
    $('metrics').textContent=[
        r.profile.toUpperCase()+' · '+(r.native?'Rust · Vulkan':gpu?'WebGL 2':'Canvas')+' · '+original.width+'×'+original.height,
        (r.frames/seconds).toFixed(1)+' fps · интервал p95 '+(p95?p95.toFixed(1)+' мс':'—'),
        r.native?'Камера и вывод '+ms(r.transfer,r.received):'Ответ '+ms(r.transfer,r.received)+' · JPEG '+ms(r.decode,r.received),
        (r.native?'Обновление интерфейса ':'Отправка на экран ')+ms(r.submit,r.frames),
        'Графики '+r.meters+' раз · '+ms(r.scope,r.meters),
        'Суммарно на графики '+(r.scope/seconds).toFixed(2)+' мс/с'
    ].join('\n');
    notify('Замер готов · Меню → Ресурсы');
}
action('measure',()=>{
    if(sampleRun)return endMeasurement();
    if(frozen || ['demo','image'].includes(source))return notify('Для замера подключи Sony или открой видео');
    sampleRun={profile:opt.performance,start:performance.now(),gaps:[],frames:0,received:0,
        transfer:0,decode:0,submit:0,scope:0,meters:0,timer:setTimeout(endMeasurement,10000)};
    $('measure').textContent='Завершить замер';
    dialog.close();
    notify('Замер идёт 10 секунд');
});
const controls=[...document.querySelectorAll('#settings input, #settings select, #plot, #plot2')];
const check={log:'useLog',limits:'useLimits',zebra:'useZebra',peak:'usePeak',false:'useFalse',grid:'useGrid',lut:'useLut'};
function refreshOptions(commit=true) {
    afPoint=null;
    const awake=opt.awake;
    controls.forEach(el=>opt[el.id]=el.type==='checkbox'?el.checked:el.value);
    for(const [name,id] of Object.entries(check)) {
        opt[name]=opt[id]; pressed(name,opt[name]);
    }
    $('zval').textContent=opt.threshold+'%';
    $('hi').textContent='≥ '+opt.white+'%';
    $('lo').textContent='≤ '+opt.black+'%';
    $('look').hidden=true;
    $('look').textContent='709 MATRIX · ЦЕЛЬ +0.3 EV';
    $('processing').textContent=(gpu?'GPU':'CPU')+' / '+(opt.log?'S-LOG2':'ВХОД')+(opt.lut?' + LUT':'');
    budget=presets[opt.performance];
    syncPreviewRate();
    $('power').textContent=$('performance').selectedOptions[0].textContent;
    $('budget').textContent='До '+budget.fps+' кадров/с · графики '+1000/budget.meter+' Гц. Пикинг на каждом кадре. При скрытии графиков расчёт выключен.';
    $('safeValue').textContent=opt.safeSize+'%';
    if(!sampleRun && !$('metrics').textContent)$('metrics').textContent='Замер на живом видео. Время отправки кадра не включает ожидание GPU.';
    if(android&&awake!==opt.awake)Android.awake(opt.awake);
    if(mobile) {
        document.body.dataset.layout=opt.arrangement;
        $('layout').dataset.label=($('arrangement').selectedIndex+1)+'/3';
    }
    $('telemetry').hidden=!online||!opt.osd;
    if(commit)setPreference('look-v1',JSON.stringify({...opt,useLut:false,overlay:false,resolveProfile:true}));
    $('legend').hidden=!opt.false;
    $('badge').hidden=!opt.osd && source!=='demo' && !frozen;
    $('levels').textContent={wave:'Y · %',parade:'RGB',vector:'Cb/Cr'}[$('plot2').value];
    repaint(commit);
}
function viewZoom() {
    if(locked||studio)return 1;
    return zoom/(opt.safe&&opt.crop?opt.safeSize/100:1);
}
function rect() {
    const z=viewZoom(),w=original.width/z,h=original.height/z;
    return locked||studio?[0,0,w,h]:[cx*original.width-w/2,cy*original.height-h/2,w,h];
}
let cutFrame=0;
function adjustCutout(){
    if(!android || !Android.cutouts || !mobile)return;
    cancelAnimationFrame(cutFrame);
    cutFrame=requestAnimationFrame(()=>{
        const cuts=JSON.parse(Android.cutouts()).map(rect=>rect.map(n=>n/devicePixelRatio));
        const dock=$('dock');
        const radius=(Android.radius?.()||0)/devicePixelRatio;
        // CSS order matches Android RoundedCorner. Only bend edges near the glass.
        const corners=JSON.parse(Android.corners?.()||'[]');
        const {left,top,right,bottom}=view.getBoundingClientRect();
        const dx=innerWidth-right,dy=innerHeight-bottom;
        const arcs=[[left,top],[dx,top],[dx,dy],[left,dy]].map(([x,y],i)=>{
            const r=corners[i]==null?radius:corners[i]/devicePixelRatio;
            return Math.max(0,r-Math.max(0,x,y)-2)+'px';
        });
        view.style.setProperty('--rec-corners',arcs.join(' '));
        document.body.style.setProperty('--curve',radius+'px');
        const buttons=[...dock.querySelectorAll('button')];
        for(const b of buttons){
            b.style.removeProperty('grid-area');
            b.style.removeProperty('border-radius');
            b.style.removeProperty('padding');
        }
        for(const el of [dock,$('left'),$('right')]){
            el.classList.remove('balanced');
            el.style.removeProperty('grid-template-rows');
        }
        if(locked)return;
        if(innerWidth<=innerHeight){
            const top=Math.max(0,...cuts.filter(c=>c[1]<60).map(c=>c[3]));
            const bottom=Math.max(0,...cuts.filter(c=>c[3]>innerHeight-60).map(c=>innerHeight-c[1]));
            document.body.style.setProperty('--portrait-top',top+'px');
            document.body.style.setProperty('--portrait-bottom',Math.max(6,radius*.35,bottom)+'px');
            return;
        }
        const rails=opt.arrangement==='edges';
        for(const area of rails?[$('left'),$('right')]:[dock]){
            const box=area.getBoundingClientRect();
            const cut=cuts.find(([x,y,r,b])=>x<box.right&&r>box.left&&b>box.top&&y<box.bottom);
            const list=buttons.filter(b=>area.contains(b)&&b.offsetWidth)
                .sort((a,b)=>Number(getComputedStyle(a).order)-Number(getComputedStyle(b).order));
            if(!list.length||(!cut&&!radius))continue;
            const cols=rails?1:Number(document.body.style.getPropertyValue('--columns'));
            const compact=innerHeight<=344;
            const gap=compact?2:4,pad=compact?3:6;
            area.style.setProperty('--dock-gap',gap+'px');
            area.style.setProperty('--dock-pad',pad+'px');
            // Each bank uses complete rows. Keep the optical axis clear across the whole rail.
            const top=box.top+pad,bottom=box.bottom-pad;
            const upper=cut?Math.max(0,cut[1]-top-gap):bottom-top;
            const lower=cut?Math.max(0,bottom-cut[3]-gap):0;
            const totalRows=Math.ceil(list.length/cols);
            let above=lower?Math.round(totalRows*upper/(upper+lower)):totalRows;
            let below=totalRows-above;
            if(cut && !rails && Math.abs(upper-lower)<3 && cols===3){
                above=below=Math.ceil(totalRows/2);
            }
            if(upper>40&&lower>40){
                above=Math.max(1,above);below=Math.max(1,below);
                if(Math.min(upper/above,lower/below)<37&&cols===3&&!rails){
                    above=Math.max(1,Math.floor(upper/37));below=Math.max(1,Math.floor(lower/37));
                }
            }
            const n=below?Math.round(list.length*above/(above+below)):list.length;
            const rows=[];
            function bank(start,count,num,height){
                if(!num)return;
                const cell=(height-gap*(num-1))/num;
                let pos=start;
                for(let row=0;row<num;row++){
                    const k=Math.floor(count/num)+((start?num-row-1:row)>=num-count%num?1:0);
                    rows.push(cell+'px');
                    for(let col=0;col<k;col++){
                        const b=list[pos++];
                        const first=1+Math.round(12*col/k),end=1+Math.round(12*(col+1)/k);
                        b.style.gridArea=rows.length+' / '+first+' / auto / '+end;
                        const outer=area===$('left')?col===0:col===k-1;
                        if(outer && radius){
                            const arc=Math.max(9,Math.min(radius-pad,cell-7,box.width/k-10));
                            const upperEdge=box.top<1 && pos<=k;
                            const lowerEdge=pos===list.length;
                            const a=upperEdge?arc:9,d=lowerEdge?arc:9;
                            b.style.borderRadius=(area===$('left')?[a,9,9,d]:[9,a,d,9]).join('px ')+'px';
                            if(upperEdge||lowerEdge){
                                const side=Math.min(8,radius*.14);
                                const inset=Math.min(6,Math.max(0,cell-38));
                                b.style.padding=[upperEdge?inset:0,area===$('left')?0:side,
                                    lowerEdge?inset:0,area===$('left')?side:0].join('px ')+'px';
                            }
                        }
                    }
                }
            }
            if(cut && !above)rows.push((bottom-top-lower-gap)+'px');
            bank(0,n,above,upper);
            if(above&&below)rows.push((bottom-top-upper-lower-2*gap)+'px');
            bank(n,list.length-n,below,lower);
            area.style.gridTemplateRows=rows.join(' ');
            area.classList.add('balanced');
        }
    });
}
function size() {
    const ratio=original.width/original.height*(studio?1:opt.desqueeze);
    const sw=stage.clientWidth,sh=stage.clientHeight;
    const panel=mobile && sw>sh && opt.arrangement!=='edges';
    const extra=Math.max(0,sw-sh*ratio);
    const sideScope=panel && opt.arrangement==='studio';
    const slot=panel?Math.max(sideScope?Math.min(sw*.30,224):Math.min(108,sw*.16),extra):0;
    const width=sideScope && !locked ? sw-slot : sw;
    const w=Math.min(width,sh*ratio);
    if(mobile) {
        document.body.style.setProperty('--slot',slot+'px');
        const columns=slot>=(sideScope?186:205)?4:slot>=149?3:2;
        document.body.style.setProperty('--columns',columns);
        document.body.style.setProperty('--still-span',columns===3?'1':'2');
        document.body.style.setProperty('--rec-span',columns===3?'3':'1');
        document.body.style.setProperty('--feed',panel?w+'px':'100%');
        document.body.style.setProperty('--covered',Math.max(0,w+slot-sw)+'px');
    }
    view.style.width=w+'px';view.style.height=w/ratio+'px';
    if($('screen').width!==original.width || $('screen').height!==original.height) {
        $('screen').width=original.width;$('screen').height=original.height;
    }
    const scale=Math.min(devicePixelRatio,2);
    const gw=Math.round(w*scale),gh=Math.round(w/ratio*scale);
    if($('guides').width!==gw||$('guides').height!==gh){
        $('guides').width=gw;
        $('guides').height=gh;
    }
    adjustCutout();
}
function drawFrame(ctx,image,w,h) {
    ctx.save();
    if(!studio&&opt.flip) {ctx.translate(w,0);ctx.scale(-1,1);}
    ctx.drawImage(image,...rect(),0,0,w,h);
    ctx.restore();
}
let meterVersion=0;
function repaint(force=false,newFrame=false) {
    if(original.width===1)return;
    if(force){meterVersion++;size();}
    if(presenting){
        if(!newFrame||force){interruptPreview();guides();}
        return;
    }
    const look=studio?studio.look():locked?{...opt,limits:false,peak:false,zebra:false,false:false,key:false,overlay:false}:opt;
    if(gpu)gpu.render(original,look,reference,lut,viewZoom(),locked||studio ? .5 : cx,locked||studio ? .5 : cy,newFrame);
    else {
        processImage(effect,original,look,reference,lut);
        screenCtx.clearRect(0,0,original.width,original.height);
        drawFrame(screenCtx,effect.canvas,original.width,original.height);
    }
    const now=performance.now();
    if(studio){studio.meters(now,force);return;}
    if(!locked && (!newFrame || force || inspector && now-lastInspect>=200)){guides();lastInspect=now;}
    if((now-lastMeter>=budget.meter || force) && !document.body.classList.contains('hideSide') && !locked && !document.hidden) {
        if(gpu && !force && newFrame) {
            const seq=meterVersion;
            if(!gpu.meter(sample=>{if(seq===meterVersion&&!locked&&!document.hidden)displayMeters(sample);}))return;
        }else displayMeters(gpu?gpu.meter():measure(original,opt,lut));
        lastMeter=now;
    }
}
function displayMeters(sample) {
        const start=sampleRun?performance.now():0;
        scope($('chart1'),$('plot').value,sample);
        if(!mobile && $('chart2').offsetWidth)scope($('chart2'),$('plot2').value,sample);
        let low=0,high=0;
        sample.hist[3].forEach((n,i)=>{if(i<=opt.black*2.55)low+=n;if(i>=opt.white*2.55)high+=n;});
        $('lowPct').textContent='≤'+opt.black+'%  '+(low/368.64).toFixed(1)+'%';
        $('highPct').textContent='≥'+opt.white+'%  '+(high/368.64).toFixed(1)+'%';
        if(sampleRun){sampleRun.meters++;sampleRun.scope+=performance.now()-start;}
}
function sourcePoint(x,y) {
    const z=viewZoom();
    return [cx+((opt.flip?1-x:x)-.5)/z,cy+(y-.5)/z].map(n=>Math.max(0,Math.min(1,n)));
}
function guides() {
    const c=guide, w=c.canvas.width,h=c.canvas.height;
    c.clearRect(0,0,w,h);
    if(!w || !h)return;
    if(compare) {
        c.save(); c.beginPath(); c.rect(0,0,w*divide,h); c.clip();
        drawFrame(c,compare,w,h);
        c.restore();
        $('split').style.left=100*divide+'%';
    }
    const a=Number(opt.matte),vw=a?Math.min(w,h*a):w,vh=a?Math.min(h,w/a):h;
    const x=(w-vw)/2,y=(h-vh)/2;
    c.fillStyle='#000b';
    if(x>0) {c.fillRect(0,0,x,h);c.fillRect(w-x,0,x,h);}
    if(y>0) {c.fillRect(0,0,w,y);c.fillRect(0,h-y,w,y);}
    const scale=Math.min(devicePixelRatio,2);
    c.strokeStyle='#ffffff88';c.lineWidth=scale;
    if(opt.grid) {
        const list=opt.lines==='phi'?[.382,.618]:Array.from({length:opt.lines-1},(_,i)=>(i+1)/opt.lines);
        c.beginPath();
        for(const z of list) {
            c.moveTo(x+vw*z,y);c.lineTo(x+vw*z,h-y);
            c.moveTo(x,y+vh*z);c.lineTo(w-x,y+vh*z);
        }
        c.stroke();
    }
    if(opt.safe&&!opt.crop) {
        const fraction=opt.safeSize/100,edge=(1-fraction)/2;
        c.setLineDash([5*scale,5*scale]);
        c.strokeStyle='#ffffff73';c.lineWidth=scale*.7;
        c.strokeRect(x+edge*vw,y+edge*vh,fraction*vw,fraction*vh);
        c.setLineDash([]);
    }
    if(opt.center!=='none'){
        c.save(); c.translate(w/2,h/2); c.scale(scale,scale);
        c.strokeStyle='#fff';c.fillStyle='#fffe';c.lineWidth=1;
        c.shadowColor='#000d';c.shadowBlur=2;
        if(opt.center!=='dot') {
            const r=opt.center==='both'?4:0;
            c.beginPath();
            for(const sign of [-1,1]){
                c.moveTo(sign*r,0);c.lineTo(sign*11,0);c.moveTo(0,sign*r);c.lineTo(0,sign*11);
            }
            c.stroke();
        }
        if(opt.center!=='cross'){
            c.beginPath();c.arc(0,0,1.9,0,Math.PI*2);c.fill();
        }
        c.restore();
    }
    if(afPoint && Date.now()<afPoint.until) {
        c.strokeStyle='#caff54';c.lineWidth=2*devicePixelRatio;
        c.strokeRect(w*(afPoint.x-.035),h*(afPoint.y-.05),w*.07,h*.1);
    }
    $('reading').hidden=!inspector;
    if(inspector) {
        const [u,v]=sourcePoint(...pointer);
        const pixel=gpu?gpu.inspect(u,v):raw.getImageData(Math.round(u*(original.width-1)),Math.round(v*(original.height-1)),1,1).data;
        if(!gpu)applyLook(pixel,opt,lut);
        const [r,g,b]=pixel;
        $('reading').textContent='RGB '+r+' '+g+' '+b+'   Y '+(y8(r,g,b)/2.55).toFixed(1)+'%';
        c.beginPath();c.arc(pointer[0]*w,pointer[1]*h,9*devicePixelRatio,0,Math.PI*2);c.strokeStyle='white';c.stroke();
    }
}
// Request an even 30 Hz cadence only for a Sony feed that actually keeps up.
function syncPreviewRate(){
    if(!android)return;
    const on=online&&budget.fps===30&&fps>=29&&!frozen&&!sleeping&&!dialog.open&&
        !waitingSince&&$('warning').hidden;
    if(on!==rateHint){
        Android.previewRate?.(on);
        rateHint=on;
    }
}
function feed(image,w,h) {
    if(frozen || !w || !h)return;
    const start=sampleRun?performance.now():0;
    const changed=w!==original.width||h!==original.height;
    if(changed) {
        original.width=w;original.height=h;
        if(compare) resetCompare();
    }
    if(image){presentNative(false);raw.drawImage(image,0,0,w,h);}
    frameTime=performance.now(); frames++;
    if(frameTime-fpsTime>=1000) {
        fps=Math.round(frames*1000/(frameTime-fpsTime));frames=0;fpsTime=frameTime;
        syncPreviewRate();
    }
    if(changed||frames===0&&!mobile)$('pixels').textContent=w+'×'+h+(['demo','image'].includes(source)||!fps?'':'  '+fps+' fps');
    if(waitingSince||!$('warning').hidden){
        waitingSince=0;
        $('warning').hidden=true;
        sourceBadge();localControls();studio?.update();
        if(online)watchSignal();
    }
    repaint(changed||source==='demo'||source==='image',true);
    if(sampleRun) {
        if(sampleRun.last)sampleRun.gaps.push(start-sampleRun.last);
        sampleRun.last=start;
        sampleRun.frames++;
        sampleRun.submit+=performance.now()-start;
    }
}
function resetCompare() {
    compare=null; $('split').hidden=true;pressed('compare',false);
}
function sourceBadge() {
    $('badge').textContent=frozen?'СТОП-КАДР':waitingSince?'ОЖИДАНИЕ':
        {demo:'ДЕМО',image:'ФОТО',file:'МЕДИА',uvc:'USB VIDEO',usb:'USB · LIVE',wifi:'WI-FI · LIVE'}[source];
    $('badge').hidden=!frozen&&!opt.osd&&source!=='demo';
}
function localControls() {
    const waiting=!!waitingSince||!$('warning').hidden;
    const unavailable=['image','demo'].includes(source)||waiting;
    $('local').disabled=!!pendingTake||(recorder?recorder.state==='inactive':unavailable||frozen);
    $('freeze').disabled=$('mic').disabled=unavailable||!!pendingTake||!!recorder;
    $('still').disabled=waiting;
}
function resetView() {
    zoom=1;cx=cy=.5;frozen=false;waitingSince=0;
    drag=afPoint=null;pointer=[.5,.5];
    resetCompare();
    pressed('freeze',false);pressed('zoom',false);
    $('zoom').lastChild.textContent='1×';
    sourceBadge();
    $('player').hidden=source!=='file';
    $('warning').hidden=true;
    localControls();
    fps=frames=0;fpsTime=performance.now();
}
new ResizeObserver(()=>repaint(true)).observe(stage);
function toggleSide(hide) {
    meterVersion++;
    document.body.classList.toggle('hideSide',hide);
    setPreference('hideScopes',String(hide));
    pressed('side',!hide);
    repaint(true);
}
action('side',()=>toggleSide(!document.body.classList.contains('hideSide')));
action('full',async()=>document.fullscreenElement?document.exitFullscreen():document.documentElement.requestFullscreen());
let desktopView=false;
async function cleanWindow() {
    const v=version;
    desktopView=true;liveEpoch++;
    clearTimeout(signalTimer);
    const profile=!opt.log?0:opt.curve==='resolve'?3:opt.curve==='linear'?2:1;
    let shown=false;
    try {
        const response=await request(['view',original.width,original.height,profile,+opt.flip,budget.fps].join(':'));
        shown=response.native;
    } catch { /* Continue on the current WebGL canvas. */ }
    finally {
        desktopView=false;
        if(v===version&&online){
            if(shown&&locked)setLock(false);
            visibility();
            resumeLive();
        }
        resumeFrames();
    }
}
function setLock(state) {
    if(!state&&desktopView)request('endView').catch(()=>{});
    locked=state;document.body.classList.toggle('clean',state);
    $('unlock').hidden=!locked||mobile;
    if(state){$('toast').hidden=true;drag=afPoint=null;}
    repaint(true);
    if(state&&!android&&ticket&&online&&!desktopView&&!studio&&!frozen&&!recorder&&!pendingTake&&
       !opt.lut&&!reference&&!compare&&+opt.desqueeze===1&&original.width>=64&&original.width%64===0)
        cleanWindow();
}
action('lock',()=>setLock(true));action('unlock',()=>setLock(false));
// The Android activity backgrounds the task only when there is nothing to dismiss.
function handleBack() {
    if(dialog.open)dialog.close();
    else if(locked)setLock(false);
    else if(pendingTake||recorder)stopLocal();
    else if(saving)notify('Сохраняю файл…');
    else if(frozen)$('freeze').click();
    else if(!warnedTake&&$('takes').querySelector('[data-pending]')){
        warnedTake=true;
        notify('Дубли только в памяти. Повтори сохранение в «Медиа». Ещё раз назад — свернуть');
    }
    else return false;
    return true;
}
action('zoom',()=>{
    zoom=zoom===1?2:zoom===2?4:1;cx=cy=.5;drag=afPoint=null;
    $('zoom').lastChild.textContent=zoom+'×'; pressed('zoom',zoom!==1); repaint();
});
action('inspect',()=>{inspector=!inspector;pressed('inspect',inspector);guides();});
action('freeze',async()=>{
    drag=afPoint=null;
    frozen=!frozen;pressed('freeze',frozen);
    if(frozen){
        pauseLive();syncPreviewRate();
        if(presenting){
            const v=version;
            let image;
            try {image=await captureNative();}
            catch(error){
                if(v===version&&frozen){frozen=false;pressed('freeze',false);resumeLive();}
                throw error;
            }
            if(!frozen||v!==version)return;
            raw.drawImage(image,0,0);presentNative(false);
        }
        repaint(true);
    }
    if(!frozen&&online)resumeLive();
    else {sourceBadge();localControls();}
    if(source==='file') frozen?video.pause():video.play().catch(e=>notify(e.message));
});
action('compare',async()=>{
    if(compare) {resetCompare();guides();return;}
    const v=version, image=presenting?await captureNative():original;
    if(v!==version)return;
    compare=makeCanvas(original.width,original.height);
    compare.getContext('2d').drawImage(image,0,0);
    divide=.5;$('split').hidden=false;pressed('compare',true);guides();
    notify('Слева зафиксирован исходный кадр. Перетащи границу');
});
function position(e) {
    const box=view.getBoundingClientRect();
    return [(e.clientX-box.left)/box.width,(e.clientY-box.top)/box.height].map(n=>Math.max(0,Math.min(1,n)));
}
const canFocus=()=>online&&!waitingSince&&!sleeping&&!locked&&!compare&&!inspector&&!frozen&&$('warning').hidden;
const moved=(e,d)=>Math.hypot(e.clientX-d.left,e.clientY-d.top)>8;
view.onpointerdown=e=>{
    if(locked||!e.isPrimary||e.button!==0){drag=null;return;}
    view.setPointerCapture(e.pointerId);
    pointer=position(e);
    afPoint=null;
    drag={x:pointer[0],y:pointer[1],cx,cy,id:e.pointerId,left:e.clientX,top:e.clientY,tap:canFocus()};
    if(compare)divide=pointer[0];
    guides();
};
view.onpointermove=e=>{
    if(drag?.id!==e.pointerId)return;
    if(drag.tap&&moved(e,drag))drag.tap=false;
    pointer=position(e);
    if(compare)divide=pointer[0];
    else if(zoom>1&&!inspector) {
        const clamp=n=>Math.min(1-.5/zoom,Math.max(.5/zoom,n));
        cx=clamp(drag.cx-(pointer[0]-drag.x)/zoom*(opt.flip?-1:1));
        cy=clamp(drag.cy-(pointer[1]-drag.y)/zoom);
        repaint();return;
    }
    guides();
};
view.onpointercancel=()=>{drag=null;};
view.onpointerup=async e=>{
    if(drag?.id!==e.pointerId)return;
    const d=drag;drag=null;
    if(!d.tap||moved(e,d)||!canFocus())return;
    pointer=position(e);
    const [x,y]=sourcePoint(...pointer);
    // Keep an acknowledgement tied to the exact view that requested it.
    const point=afPoint={x:pointer[0],y:pointer[1],until:0};
    const current=()=>afPoint===point&&canFocus();
    try {
        const reply=await request('tap:'+Math.round(x*639)+':'+Math.round(y*479));
        if(!current()||reply?.online===false)return;
        point.until=Date.now()+1400;guides();
        setTimeout(()=>{if(afPoint===point){afPoint=null;guides();}},1500);
    }catch(error){if(current())notify(error.message);}
};
if(mobile) {
    $('layout').hidden=$('phoneMenu').hidden=$('clean').hidden=false;
    $('source').title='Подключить Sony';
    const dock=(where,id,label)=>{
        const el=$(id);
        el.setAttribute('aria-label',el.title||el.textContent);
        if(label)el.dataset.label=label;
        $(where).append(el);
    };
    for(const [id,name] of [['source','SONY'],['log','S-LOG2'],['limits','CLIP'],['peak','PEAK'],['false','FALSE'],['zebra','ZEBRA'],['grid','СЕТКА'],['zoom','']])dock('left',id,name);
    for(const [id,name] of [['phoneMenu','МЕНЮ'],['layout','1/3'],['bright','СВЕТ'],['side','СКОП'],['camera','CAM'],['rec','REC'],['compare','A/B'],['media','МЕДИА'],['still','КАДР']])dock('right',id,name);
    for(const id of ['pixels','battery','processing'])dock('topInfo',id);
    const tray=document.createElement('div');
    tray.className='tray';
    $('phoneTools').append(tray);
    for(const id of ['local','mic','freeze','inspect','power','clean']){
        const b=$(id);
        tray.append(b);
        if(id==='inspect'||id==='clean') b.onclick=()=>{
            dialog.close();
            if(id==='clean')setLock(true);
            else {inspector=!inspector;pressed('inspect',inspector);guides();}
        };
        if(id==='local'||id==='freeze'){
            b.addEventListener('click',()=>dialog.close());
        }
    }
    action('phoneMenu',()=>modal('settings','Монитор'));
    $('grid').oncontextmenu=e=>{e.preventDefault();tab('frameTools');modal('settings','Монитор');};
    function nextLayout(){
        const layout=$('arrangement');
        layout.selectedIndex=(layout.selectedIndex+1)%layout.length;
        refreshOptions();
        notify(layout.selectedOptions[0].textContent);
    }
    // Chromium can suppress the click following a touch swipe that repositions the panel.
    // Cancel the synthetic click before it lands on a different control after reflow.
    $('layout').addEventListener('touchend',e=>e.preventDefault(),{passive:false});
    $('layout').onpointerup=e=>{
        if(e.pointerType!=='touch')return;
        nextLayout();
    };
    $('layout').onclick=nextLayout;
    let start=null;
    stage.addEventListener('pointerdown',e=>{
        if(!e.isPrimary||e.button!==0){start=drag=null;return;}
        if(!e.target.closest('#player'))start={x:e.clientX,y:e.clientY,id:e.pointerId};
    },true);
    stage.addEventListener('pointercancel',()=>{start=null;},true);
    stage.addEventListener('pointerup',e=>{
        if(!start||start.id!==e.pointerId)return;
        const dx=e.clientX-start.x,dy=e.clientY-start.y;
        start=null;
        if(Math.abs(dy)<Math.max(46,Math.abs(dx)*1.6))return;
        if(dy>0&&!locked||dy<0&&locked) {
            e.stopPropagation();
            if(drag){cx=drag.cx;cy=drag.cy;}
            setLock(!locked);
        }
    },true);
}


let nativeLut=false;
function importLook(text) {
    lut=parseCube(text);
    nativeLut=false;
    // Keep large files on the existing path to bound peak bridge memory.
    if(canVulkan)try{nativeLut=Android.importCube(text.length<=2097152?text:'');}catch{}
}
function loadLut() {
    pick('*/*',async f=>{
        if(f.size>16*1024*1024)throw Error('Размер .cube больше 16 МБ');
        importLook(await f.text());
        $('useLut').checked=true;
        $('loadLut').lastChild.textContent=f.name.slice(0,32)+' · '+lut.n+'³';
        refreshOptions();
    });
}
action('loadLut',loadLut);
action('power',()=>{tab('energy');modal('settings','Монитор');});
action('loadRef',()=>pick('image/*',async f=>{
    const ref=await createImageBitmap(f);
    reference?.close(); reference=ref; $('overlay').checked=!$('key').checked;
    refreshOptions();
}));
for(const [id,checkbox] of Object.entries(check)) {
    action(id,()=>{
        if(id==='lut'&&!lut)return loadLut();
        $(checkbox).checked=!$(checkbox).checked;
        if(id==='log' && $(checkbox).checked)$('useLut').checked=false;
        if(id==='limits'&&!opt.showWhite&&!opt.showBlack)$('showWhite').checked=$('showBlack').checked=true;
        refreshOptions();
    });
}
for(const id of ['options','more','quick'])action(id,()=>{tab(id==='more'?'colorTools':'lightTools');modal('settings','Ассистенты');});
for(const input of controls) input.oninput=()=>{
    if(input.id==='useLut' && !lut) {input.checked=false;loadLut();}
    if(input.id==='overlay' && !reference) {input.checked=false;$('loadRef').click();}
    if(input.id==='key' && input.checked) $('overlay').checked=false;
    if(input.id==='overlay' && input.checked) $('key').checked=false;
    if(['crop','safeSize'].includes(input.id))$('safe').checked=true;
    if(input.id==='safe'&&!input.checked)$('crop').checked=false;
    if(input.id==='lines')$('useGrid').checked=true;
    if(input.id==='performance')endMeasurement();
    if(input.type==='range'){
        cancelAnimationFrame(input.refresh);
        input.refresh=requestAnimationFrame(()=>refreshOptions(false));
        return;
    }
    refreshOptions();
};
for(const input of controls)if(input.type==='range')input.onchange=()=>{
    cancelAnimationFrame(input.refresh);
    refreshOptions();
};
action('reset',()=>{
    for(const input of controls) {
        if(input.type==='checkbox')input.checked=input.defaultChecked;
        else if(input.tagName==='SELECT')input.selectedIndex=0;
        else input.value=input.defaultValue;
    }
    refreshOptions();
});
const stamp=secs=>new Date(Math.max(0,Math.floor(secs))*1000).toISOString().slice(11,19);
const labels={mode:'Режим',shutter:'Выдержка',aperture:'Диафрагма',iso:'ISO',ev:'Коррекция',wb:'Баланс белого',kelvin:'Температура',focus:'Фокус',area:'Зона AF',tap:'Касание',zoomMode:'Зум',profile:'Профиль',format:'Формат',rate:'Режим видео',quality:'Live View'};
const names={
    mode:{1:'M',2:'P',3:'A',4:'S',32768:'AUTO',32769:'AUTO+',32848:'Movie P',32849:'Movie A',32850:'Movie S',32851:'Movie M',32852:'Movie Auto'},
    wb:{1:'Manual',2:'AWB',4:'День',5:'Лампа',6:'Накаливание',7:'Вспышка',32784:'Облачно',32785:'Тень',32786:'Кельвины',32800:'Custom 1',32801:'Custom 2',32802:'Custom 3'},
    focus:{1:'MF',2:'AF-S',32772:'AF-C',32773:'AF-A',32774:'DMF'},
    area:{1:'Широкая',2:'Зонная',3:'Центр',257:'Spot S',258:'Spot M',259:'Spot L',260:'Expand Spot'},
    quality:{1:'Низкое',2:'Высокое'},format:{8:'XAVC S 4K',9:'XAVC S HD'},
    tap:{1:'Выкл.',3:'Фокус',4:'Трекинг'},zoomMode:{1:'Оптический',3:'Clear Image',4:'Цифровой'}
};
function format(name,v) {
    if(name==='iso')return (v&0xffffff)===0xffffff?'AUTO':String(v&0xffffff);
    if(name==='ev')return (v/1000).toFixed(1)+' EV';
    if(name==='kelvin')return v+' K';
    if(name==='aperture')return v>=65533?'—':'ƒ/'+v/100;
    if(name==='shutter') {
        if(v===0)return 'BULB';
        if(v===0xffffffff||!(v&65535))return '—';
        const a=v>>>16,b=v&65535;
        return a>=b?+(a/b).toFixed(2)+' s':a+'/'+b;
    }
    if(name==='profile')return v?'PP'+v:'Выкл.';
    return names[name]?.[v&65535]||String(v);
}
function displayStatus(s) {
    status=s;
    studio?.update();
    const rec=s.rec===1;
    if(pending && pending.target===rec)pending=null;
    if(pending && Date.now()>pending.until) {
        pending=null; notify('Sony не подтвердила команду REC. Проверь экран камеры');
    }
    $('rec').disabled=!!pending||s.rec<0;
    $('rec').classList.toggle('active',rec);
    if(mobile)$('rec').dataset.label=pending?'…':rec?'СТОП':'REC';
    $('rec').querySelector('span').textContent=pending?'Ожидание…':rec?'Стоп Sony':'REC Sony';
    view.classList.toggle('recording',rec);
    $('film').hidden=!rec&&s.rec!==2;
    $('film').textContent=rec?'● REC SONY':'ОШИБКА REC';
    $('battery').textContent=[s.battery>=0&&s.battery<=100?s.battery+'%':'',s.seconds>0?'SD '+stamp(s.seconds):'',s.heat>0?'⚠ Нагрев':''].filter(Boolean).join(' · ');
    const current=s.settings;
    $('telemetry').hidden=!opt.osd;
    $('telemetry').textContent=['mode','shutter','aperture','iso','ev','focus'].filter(k=>current[k])
        .map(k=>(k==='iso'?'ISO ':'')+format(k,current[k].value)).join('   ');
    $('summary').textContent='ZV-E10  ·  '+$('battery').textContent+(s.dest===1?' · PC Only! Фото могут потеряться.':'')+(s.touch===1?' · Фокус по касанию доступен':'');
    $('photo').disabled=!!$('photo').dataset.busy||![16,17].includes(s.dest)||s.photos<=0||rec;
    if(dialog.open && !$('controls').hidden)cameraParameters(s);
}
function cameraSetting(parent,id,name,setting,report=notify) {
    let select=$(id);
    if(!setting){select?.parentNode.remove();return;}
    if(!select) {
        select=document.createElement('select');select.id=id;
        const label=document.createElement('label');
        label.append(labels[name],select);parent.append(label);
        select.onchange=async()=>{
            if(!online||select.disabled||sleeping)return;
            const v=version;
            select.disabled=true;
            select.setAttribute('aria-busy','true');
            try {await request('set:'+name+':'+select.value);}
            catch(e){
                if(v===version&&online&&select.isConnected){
                    select.value=String(status.settings[name]?.value);
                    report(e.message);
                }
            }finally{
                select.removeAttribute('aria-busy');
                select.disabled=!status?.settings[name]?.choices.length;
                select.blur();
            }
        };
    }
    if(document.activeElement===select||select.hasAttribute('aria-busy'))return;
    const key=JSON.stringify(setting);
    if(key!==select.dataset.key){
        select.dataset.key=key;
        select.replaceChildren();
        const choices=[...new Set(setting.choices)];
        if(!choices.includes(setting.value))choices.unshift(setting.value);
        for(const v of choices)select.add(new Option(format(name,v),v));
        select.disabled=!setting.choices.length;
    }
    // A successful PTP reply does not guarantee that the value actually changed.
    if(select.value!==String(setting.value))select.value=String(setting.value);
}
function cameraParameters(s) {
    for(const name of Object.keys(labels))
        cameraSetting($('params'),'setting-'+name,name,s.settings[name]);
}
action('rec',async()=>{
    if(!online||pending)return;
    const v=version;
    const start=status.rec!==1;
    pending={target:start,until:Date.now()+7000};displayStatus(status);
    try {await request(start?'start':'stop');}catch(e){
        if(v!==version||!online)return;
        pending=null;displayStatus(status);throw e;
    }
});
document.querySelectorAll('[data-cmd]').forEach(btn=>btn.onclick=async()=>{
    if(!online||btn.disabled)return;
    const v=version;
    btn.dataset.busy='1';btn.disabled=true;
    try{await request(btn.dataset.cmd);if(v===version&&btn.id==='photo')notify('Команда спуска отправлена. Проверь карту Sony');}
    catch(e){if(v===version)notify(e.message);}
    finally{
        delete btn.dataset.busy;btn.disabled=false;
        if(btn.id==='photo'&&online)displayStatus(status);
    }
});
action('camera',()=>{cameraParameters(status);modal('controls','Управление Sony');});
function cameraList() {
    try {
        return JSON.parse(preference('savedSony')||'[]').filter(x=>
            x.mode==='usb'||x.mode==='wifi'&&typeof x.ip==='string'&&/^[.0-9]{0,15}$/.test(x.ip));
    }catch{return [];}
}
function savedCameras() {
    const list=cameraList();
    $('savedCameras').replaceChildren();
    if(!list.length)return;
    const h=document.createElement('h3');
    h.textContent='Мои камеры';$('savedCameras').append(h);
    list.forEach(({mode,ip},index)=>{
        const row=document.createElement('div'),b=document.createElement('button'),remove=document.createElement('button');
        row.className='row';
        b.textContent='ZV-E10 · '+(mode==='usb'?'USB':'Wi-Fi · '+(ip||'автопоиск'));
        icon(b,mode);b.onclick=()=>{$('ip').value=ip;connect(mode).catch(e=>notify(e.message));};
        remove.title='Забыть подключение';icon(remove,'close');
        remove.onclick=()=>{list.splice(index,1);setPreference('savedSony',JSON.stringify(list));savedCameras();};
        row.append(b,remove);$('savedCameras').append(row);
    });
}
action('source',()=>{savedCameras();modal('sources','Источник сигнала');});
action('media',()=>modal('files','Медиа'));
function hint(text,label='НЕТ СИГНАЛА') {
    waitingSince=0;
    if(!$('warning').hidden&&$('warning').textContent===text)return;
    drag=null;
    if(afPoint){afPoint=null;guides();}
    $('badge').textContent=label;
    $('warning').textContent=text;
    $('warning').hidden=false;
    syncPreviewRate();
    stopLocal();localControls();studio?.update();
}
function stopMedia() {
    videoRequest=null;
    video.pause();video.onloadeddata=null;video.ontimeupdate=null;
    video.srcObject?.getTracks().forEach(track=>track.stop());
    video.srcObject=null;video.removeAttribute('src');video.load();
    if(mediaUrl)URL.revokeObjectURL(mediaUrl);
    mediaUrl=null;
}
function stopLocal() {
    if(pendingTake) {
        pendingTake.getTracks().forEach(t=>t.stop());
        pendingTake=null;
        localControls();
    }
    if(!recorder)return;
    const stream=recorder.stream;
    if(recorder.state!=='inactive')recorder.stop();
    stream.getTracks().forEach(t=>t.stop());
    localControls();
}
function connected(state) {
    online=state;
    previewPaused=false;
    if(!state){
        if(canVulkan)Android.releasePreview();
        presentNative(false);
        if(frozen){frozen=false;pressed('freeze',false);}
        fps=frames=0;
        studio?.update();
    }
    syncPreviewRate();
    if(mobile){
        $('still').removeAttribute('style');
        (state?document.querySelector('.tray'):$('right')).append($('still'));
    }
    document.body.classList.toggle('sony',state);
    adjustCutout();
    for(const id of ['disconnect','camera','rec'])$(id).hidden=!state;
    $('source').lastChild.textContent=state?'ZV-E10 · '+(source==='usb'?'USB':'Wi-Fi'):'Подключить Sony';
    if(!state) {
        clearTimeout(signalTimer);
        if(dialog.open&&!$('controls').hidden)dialog.close();
        $('telemetry').hidden=true;
        $('battery').textContent=''; $('film').hidden=true;
        $('rec').classList.remove('active');
        view.classList.remove('recording'); pending=status=null;
        $('params').replaceChildren();
    }
}
async function changeSource(mode) {
    if(working)throw Error('Дождись завершения подключения');
    working=true;
    try {
        version++;meterVersion++;
        endMeasurement();resumeFrames();clearTimeout(pollTimer);
        stopLocal();stopMedia();resumeFile=false;
        if(online) {
            connected(false);
            await request('disconnect').catch(()=>{});
        }
        source=mode;
        copyFrame=0;
        resetView();frameTime=0;
        $('connectState').textContent='';
        return version;
    } finally {working=false;}
}
// A stalled PTP transaction can also block status. Check the last displayed
// frame on a single independent deadline, without resetting a timer per frame.
const staleAfter=4000;
function watchSignal() {
    clearTimeout(signalTimer);
    if(!online||sleeping||frozen||studio?.review||desktopView)return;
    const remaining=staleAfter-(performance.now()-(waitingSince||frameTime));
    if(remaining>0)signalTimer=setTimeout(watchSignal,Math.ceil(remaining));
    else hint('Нет свежего кадра · Проверь режим Sony');
}
async function poll(v) {
    if(v!==version||!online||sleeping||polling===v)return;
    polling=v;
    try{
        const data=await request('status');
        if(!data.online)throw Error('Sony отключена');
        if(v!==version||sleeping)return;
        displayStatus(data);
    }catch(e){
        if(v!==version||sleeping)return;
        if(!e.message.includes('2019')) {
            version++;resumeFrames();connected(false);hint(e.message);
            working=true;
            try {await request('disconnect').catch(()=>{});} finally {working=false;}
            return;
        }
    }finally{if(polling===v)polling=undefined;}
    pollTimer=setTimeout(()=>poll(v),pending?400:budget.status);
}
let wakeFrames=null, previewPaused=false;
function pauseLive(){
    if(presenting)interruptPreview();
    if(!online||source!=='wifi'||previewPaused)return;
    previewPaused=true;
    request('pausePreview').catch(()=>{});
}
function resumeFrames(){
    if(wakeFrames)wakeFrames();
    wakeFrames=null;
}
// A pause is not a transport timeout. Keep the last frame visible but do not
// expose it as live input until a new frame has actually been decoded.
function resumeLive(){
    if(!online||sleeping||frozen||studio?.review)return;
    liveEpoch++;
    previewPaused=false;
    waitingSince=fpsTime=performance.now();
    frames=fps=0;
    sourceBadge();localControls();studio?.update();
    watchSignal();resumeFrames();
}
// Use one outstanding JPEG per WebView. A late reply after a timeout must
// never appear in a later camera session, so retire the channel on failure.
const canVulkan=android&&Android.vulkan?.();
let presenting=false, nativeDue=0, nativeConfig='';
function presentNative(on) {
    if(presenting===on)return;
    presenting=on;
    meterVersion++;
    document.documentElement.classList.toggle('vulkan',on);
    if(!on){nativeDue=0;nativeConfig='';}
}
function interruptPreview(){
    nativeConfig='';
    nativeDue=0;
    Android.interruptPreview?.();
}
function histogramOnly(){
    return mobile&&['rgb','hist'].includes($('plot').value);
}
function previewRequest() {
    if(!canVulkan||!gpu||!online||original.width<64||original.width%64||
       reference||compare||inspector||recorder||pendingTake||opt.key||(opt.lut&&!nativeLut))return 'frame';
    const active=!locked, now=performance.now();
    const scopes=active&&!document.body.classList.contains('hideSide');
    const meter=scopes&&now>=nativeDue;
    if(meter)nativeDue=now+budget.meter;
    const command=!meter?'vk0':histogramOnly()?'vk2':'vk1';
    if(presenting&&nativeConfig){
        if(!sampleRun&&!meter){
            const max=Math.min(6,Math.floor(budget.fps/5));
            const count=scopes?Math.min(max,Math.floor((nativeDue-now)*budget.fps/1000+.5)):max;
            if(count>=2)return 'vk'+(count+1);
        }
        return command;
    }
    const box=view.getBoundingClientRect(), scale=devicePixelRatio;
    nativeConfig=[original.width,original.height,
        Math.round(box.x*scale),Math.round(box.y*scale),Math.round(box.width*scale),Math.round(box.height*scale),
        !opt.log?0:opt.curve==='resolve'?3:opt.curve==='linear'?2:1,
        active&&opt.peak?+opt.sensitivity:0,+opt.peakColor,active&&opt.false?1:0,
        active&&opt.zebra?+opt.threshold:101,active&&opt.limits&&opt.showWhite?+opt.white:101,
        active&&opt.limits&&opt.showBlack?+opt.black:101,opt.flip?1:0,
        Math.round(cx*65536),Math.round(cy*65536),viewZoom()===1?0:Math.round(65536/viewZoom()),opt.lut?+opt.amount:0,budget.fps].join(',');
    return command+nativeConfig;
}
async function captureNative() {
    const jpeg=Android.snapshot();
    if(!jpeg)throw Error('Нет кадра');
    const bitmap=new Image();
    bitmap.src='data:image/jpeg;base64,'+jpeg;
    await bitmap.decode();
    return bitmap;
}
let previewPort=android&&window.JpegPreview, acceptPreview;
if(previewPort)previewPort.onmessage=e=>acceptPreview?.(e.data);
async function readLiveFrame(codec) {
    if(codec&&previewPort) {
        if(acceptPreview)return null;
        const data=await new Promise(resolve=>{
            // Allow one delayed Wi-Fi read to finish without retiring the binary bridge.
            // The four-second signal deadline and stale-frame check are independent.
            const timeout=setTimeout(()=>acceptPreview?.(),source==='wifi'?7500:4500);
            acceptPreview=value=>{
                clearTimeout(timeout);
                acceptPreview=null;
                resolve(value);
            };
            try {previewPort.postMessage(previewRequest());}
            catch {acceptPreview?.();}
        });
        if(data instanceof ArrayBuffer) {
            if(!data.byteLength)return null;
            if(canVulkan&&data.byteLength===4096&&new DataView(data).getUint32(0,true)<=36864) {
                const bins=new Uint32Array(data);
                return {surface:true,hist:[0,1,2,3].map(i=>bins.subarray(i*256,(i+1)*256))};
            }
            if(canVulkan&&data.byteLength===1)return {surface:true,count:new Uint8Array(data)[0]};
            if(canVulkan&&data.byteLength===256*144*4&&new Uint8Array(data)[data.byteLength-1]===255)
                return {surface:true,pixels:new Uint8Array(data)};
            const end=data.byteLength-4;
            const n=end>=5?new DataView(data,end,4).getUint32(0,true):0;
            if(n>=5&&n<=end)return new Uint8Array(data,0,n);
        }
        previewPort=null;
        return null;
    }
    const res=await fetch('/frame',{headers,cache:'no-store'});
    if(res.status===204)return null;
    if(!res.ok)throw Error('Нет потока');
    return codec?res.arrayBuffer():res.blob();
}
async function stream(v) {
    let bad=0,empty=0,decodeErrors=0,next=0;
    let codec=android && typeof ImageDecoder==='function';
    watchSignal();
    while(v===version&&online) {
        const start=performance.now();
        if(desktopView) {
            await new Promise(r=>{wakeFrames=r;});
            continue;
        }
        if(sleeping||frozen||studio?.review) {
            clearTimeout(signalTimer);
            // A Sony HTTP stream pushes JPEGs even when we stop pulling them.
            // Close only its preview socket and keep settings and PTP control.
            pauseLive();
            await new Promise(r=>{wakeFrames=r;});
            continue;
        }
        try{
            // A request can span an entire freeze or background/foreground cycle.
            const epoch=liveEpoch;
            const data=await readLiveFrame(codec);
            if(v!==version||epoch!==liveEpoch||sleeping||frozen||studio?.review)continue;
            if(data&&performance.now()-start>=staleAfter)continue;
            if(!data){
                const retry=opt.performance==='light'?24:12;
                const wait=Math.min(250,retry<<Math.min(5,Math.max(0,empty++-2)));
                await new Promise(r=>setTimeout(r,wait));
                continue;
            }
            const received=sampleRun?performance.now():0;
            let img;
            if(data.surface){
                presentNative(true);
                frames+=(data.count||1)-1;
                feed(null,original.width,original.height);
                if(!locked&&!document.body.classList.contains('hideSide')){
                    if(data.hist&&histogramOnly())displayMeters(data);
                    else if(data.pixels)displayMeters(histogram(data.pixels));
                }
            } else if(codec){
                // Hand off ownership of the JPEG. VideoFrame is released after drawImage.
                let decoder;
                try {
                    decoder=new ImageDecoder({type:'image/jpeg',data,transfer:[data.buffer||data]});
                    img=(await decoder.decode()).image;
                } catch {
                    // A single truncated JPEG should not retire the fast path for the whole shoot.
                    if(++decodeErrors>=2)codec=false;
                    continue;
                } finally {decoder?.close();}
            } else img=await createImageBitmap(data);
            if(data.surface) {
                if(sampleRun){sampleRun.native=true;sampleRun.transfer+=performance.now()-start;sampleRun.received++;}
            } else if(v===version&&epoch===liveEpoch&&!sleeping&&!frozen&&!studio?.review&&performance.now()-start<staleAfter) {
                if(sampleRun && received){
                    sampleRun.transfer+=received-start;
                    sampleRun.decode+=performance.now()-received;
                    sampleRun.received++;
                }
                try {feed(img,img.displayWidth||img.width,img.displayHeight||img.height);} finally {img.close();}
            } else img.close();
            bad=empty=decodeErrors=0;
            // Compensate timer jitter without queuing frames after a stall.
            const interval=1000/budget.fps;
            next=Math.max(next,start-interval*.25)+interval*(data.count||1);
            const delay=next-performance.now();
            if(delay>1)await new Promise(r=>setTimeout(r,delay));
        }catch(e){
            if(++bad>3&&v===version&&!sleeping&&!frozen&&!studio?.review)hint('Ошибка Live View. Подключи Sony заново');
            await new Promise(r=>setTimeout(r,250));
        }
    }
}
async function connect(mode) {
    if(working)return;
    const ip=mode==='usb'?'':$('ip').value.trim();
    const v=await changeSource(mode);
    if(v!==version)return;
    working=true;
    hint('Ожидание Live View…','ОЖИДАНИЕ');
    $('connectState').textContent=mode==='usb'?'Открываю USB…':'Подключаюсь. При запросе подтверди Pairing на Sony…';
    $('usb').disabled=$('wifi').disabled=true;
    try {
        const data=await request(mode==='usb'?'usb':'wifi:'+ip);
        if(!data.online)throw Error('Камера не ответила');
        const saved=cameraList().filter(x=>x.mode!==mode||x.ip!==ip);
        setPreference('savedSony',JSON.stringify([{mode,ip},...saved].slice(0,5)));
        connected(true);displayStatus(data);$('connectState').textContent='';
        dialog.close();original.width=1;$('screen').width=1;$('guides').width=1;
        frameTime=performance.now();
        if(data.dest===1)notify('PC Only! Переключи сохранение фото на карту Sony');
        stream(v);pollTimer=setTimeout(()=>poll(v),800);
    }catch(e) {
        $('connectState').textContent=e.message;
        if(!dialog.open)notify(e.message);
        hint('Sony не подключена');
    }finally{
        working=false;$('usb').disabled=$('wifi').disabled=false;
    }
}
for(const mode of ['usb','wifi'])action(mode,()=>connect(mode));
action('direct',()=>{$('ip').value='192.168.122.1';});
async function openImage(img,kind) {
    const v=await changeSource(kind);
    if(v!==version)return;
    feed(img,img.width,img.height);
    dialog.close();
}
async function demo() {
    const v=version;
    const img=new Image();
    img.src='teton.jpg'; await img.decode();
    if(v!==version)return;
    const example=makeCanvas(1280,720);
    example.getContext('2d').drawImage(img,0,66,1280,720,0,0,1280,720);
    await openImage(example,'demo');
}
action('demo',demo);action('disconnect',demo);
let copyFrame=0;
function videoFrames(v) {
    if(v!==version)return;
    const now=performance.now();
    if(video.readyState>=2 && video.videoWidth && !frozen && !sleeping && (now>=copyFrame-2 || video.paused)) {
        feed(video,video.videoWidth,video.videoHeight);
        copyFrame=Math.max(now-1000/budget.fps,copyFrame)+1000/budget.fps;
        if(copyFrame<=now)copyFrame=now+1000/budget.fps;
    }
    if(video.requestVideoFrameCallback)video.requestVideoFrameCallback(()=>videoFrames(v));
    else requestAnimationFrame(()=>videoFrames(v));
}
video.onplay=()=>icon($('play'),'pause');
video.onpause=()=>icon($('play'),'play');
action('play',async()=>{if(video.paused){frozen=false;pressed('freeze',false);sourceBadge();localControls();await video.play();}else video.pause();});
$('seek').oninput=()=>{video.currentTime=Number($('seek').value);};
async function openFile(f) {
    if(f.type.startsWith('image/') || /\.(jpg|jpeg|png|webp)$/i.test(f.name)) {
        const v=version;
        const img=await createImageBitmap(f);
        try {if(v===version)await openImage(img,'image');} finally {img.close();}
        return;
    }
    const v=await changeSource('file');
    video.src=mediaUrl=URL.createObjectURL(f);video.muted=false;
    video.ontimeupdate=()=>{
        $('seek').max=Number.isFinite(video.duration)?video.duration:Math.max(1,video.currentTime);
        $('seek').value=video.currentTime;
        $('elapsed').textContent=stamp(video.currentTime);
    };
    try {await video.play();}catch {
        if(v!==version)return;
        stopMedia();hint('Видео не открылось. Проверь формат и кодек');
        throw Error($('warning').textContent);
    }
    if(v!==version)return;
    dialog.close();videoFrames(v);
}
action('browse',()=>pick('image/*,video/*',openFile));
action('uvc',async()=>{
    // Only open the selected input. Never probe with a default webcam stream.
    const before=version;
    const devices=(await navigator.mediaDevices.enumerateDevices()).filter(d=>d.kind==='videoinput');
    if(before!==version||!dialog.open)return;
    if(!devices.length)throw Error('Видеовходов нет. Включи USB Streaming и проверь кабель');
    $('devices').replaceChildren();
    const p=document.createElement('p');
    p.textContent='Выбери видеовход. Если имена скрыты, разреши доступ к камере в настройках браузера и обнови список.';
    $('devices').append(p);
    for(const d of devices) {
        const btn=document.createElement('button');btn.className='wide';
        btn.textContent=d.label||'Имя скрыто · выбрать в браузере';
        btn.onclick=async()=>{
            if(working||videoRequest||before!==version)return;
            videoRequest=btn;
            let media;
            try{
                media=await navigator.mediaDevices.getUserMedia({video:d.deviceId?{deviceId:{exact:d.deviceId}}:true,audio:false});
                if(videoRequest!==btn||before!==version||!dialog.open||sleeping)return;
                const v=await changeSource('uvc');
                if(v!==version||sleeping)return;
                video.srcObject=media; video.muted=true;
                media.getVideoTracks()[0].onended=()=>{
                    if(v!==version)return;
                    version++;stopMedia();hint('Видеовход отключён');
                };
                await video.play();
                if(v!==version)return;
                media=null;
                dialog.close();videoFrames(v);
            }catch(e){
                if(media&&video.srcObject===media){stopMedia();hint('Видеовход недоступен');}
                if(before===version||media)notify(e.message);
            }finally{
                if(videoRequest===btn)videoRequest=null;
                media?.getTracks().forEach(t=>t.stop());
            }
        };
        $('devices').append(btn);
    }
});


let wantMic=false, saving=false, startedAt=0, takeTimer;
const takeLimit=256*1024*1024, maxTakes=6;
let warnedTake=false;
async function encodeChunk(part) {
    if(typeof Uint8Array.prototype.toBase64==='function')
        return new Uint8Array(await part.arrayBuffer()).toBase64();
    return new Promise((resolve,reject)=>{
        const reader=new FileReader();
        reader.onload=()=>resolve(reader.result.slice(reader.result.indexOf(',')+1));
        reader.onerror=reader.onabort=()=>reject(Error('Не удалось прочитать фрагмент записи'));
        reader.readAsDataURL(part);
    });
}
function filename(ext) {
    return 'LUMA-'+new Date().toISOString().replace(/[:.]/g,'-')+'.'+ext;
}
async function save(blob,name) {
    if(!blob || !blob.size)throw Error('Файл пуст');
    if(!android) {
        const a=document.createElement('a');
        a.href=URL.createObjectURL(blob);a.download=name;a.click();
        setTimeout(()=>URL.revokeObjectURL(a.href),60000);
        return;
    }
    if(saving)throw Error('Дождись сохранения предыдущего файла');
    saving=true;
    let writing=false;
    try {
        if(!Android.begin(name,blob.type))throw Error('Не удалось создать файл');
        writing=true;
        // 384 KiB encodes to exactly the bridge's 524288-character limit.
        const stride=384*1024;
        for(let i=0;i<blob.size;i+=stride) {
            const encoded=await encodeChunk(blob.slice(i,i+stride));
            if(!Android.chunk(encoded))throw Error('Ошибка записи файла');
        }
        if(!Android.finish())throw Error('Проверь свободное место в загрузках');
        writing=false;
        notify('Сохранено · '+name);
    }finally{
        saving=false;
        if(writing)Android.cancel();
    }
}
action('still',async()=>{
    if(original.width===1)throw Error('Нет кадра');
    if(presenting){
        const image=await captureNative(), still=makeCanvas(image.naturalWidth,image.naturalHeight);
        still.getContext('2d').drawImage(image,0,0);
        return save(await new Promise(resolve=>still.toBlob(resolve,'image/jpeg',.98)),filename('jpg'));
    }
    const blob=await new Promise(resolve=>original.toBlob(resolve,'image/jpeg',.98));
    await save(blob,filename('jpg'));
});
action('mic',()=>{
    wantMic=!wantMic;pressed('mic',wantMic);icon($('mic'),wantMic?'mic':'mute');
    notify(wantMic?'При старте записи включится микрофон':'Запись без звука');
});
function takeBudget(){
    let count=maxTakes,bytes=takeLimit;
    for(const row of $('takes').querySelectorAll('[data-pending]')){
        count--;bytes-=Number(row.dataset.bytes);
    }
    return {count,bytes};
}
function trimTakes(reserved=0) {
    let {count,bytes}=takeBudget();
    bytes-=reserved;
    for(const row of [...$('takes').children])if(!row.dataset.pending){
        bytes-=Number(row.dataset.bytes);
        if(--count<0||bytes<0&&(reserved||count<maxTakes-1))row.remove();
    }
}
async function addTake(blob,name) {
    const row=document.createElement('div');row.className='row';
    row.dataset.bytes=blob.size;row.dataset.pending='saving';
    const play=document.createElement('button'),download=document.createElement('button');
    play.textContent=name.slice(11,23)+' · '+(blob.size/1048576).toFixed(1)+' МБ';
    icon(play,'play');play.onclick=()=>openFile(blob).catch(e=>notify(e.message));
    download.title='Сохранить копию';icon(download,'save');
    download.onclick=async()=>{
        if(download.disabled)return;
        download.disabled=true;
        try {
            await save(blob,name);
            delete row.dataset.pending;
            download.title='Сохранить копию';
        }catch(e){
            if(row.dataset.pending) {
                row.dataset.pending='failed';warnedTake=false;
                download.title='Повторить сохранение';
            }
            notify(e.message+' · Копия в «Медиа»');
        }finally{
            download.setAttribute('aria-label',download.title);
            download.disabled=false;trimTakes();
        }
    };
    row.append(play,download);$('takes').prepend(row);
    await download.onclick();
}
action('local',async()=>{
    if(recorder){stopLocal();return;}
    if(pendingTake||sleeping)return;
    const available=takeBudget();
    if(available.count<=0||available.bytes<2*1024*1024)
        throw Error('Память дублей заполнена. Повтори сохранение в «Медиа»');
    if(!window.MediaRecorder||!original.captureStream)throw Error('Обнови браузер или Android System WebView');
    if(frozen||waitingSince||original.width===1||!$('warning').hidden)throw Error('Нужен активный видеосигнал');
    const mime=['video/webm;codecs=vp8'+(wantMic?',opus':''),'video/webm','video/mp4'].find(m=>MediaRecorder.isTypeSupported(m));
    if(!mime)throw Error('Системный видеокодек недоступен');
    if(presenting){
        const v=version, image=await captureNative();
        if(v!==version||frozen||sleeping||pendingTake||recorder)return;
        raw.drawImage(image,0,0);
    }
    const stream=pendingTake=original.captureStream(budget.fps);
    localControls();
    try {
        if(wantMic) {
            const mic=await navigator.mediaDevices.getUserMedia({audio:true,video:false});
            if(pendingTake!==stream) {
                mic.getAudioTracks().forEach(track=>track.stop());
                return;
            }
            for(const track of mic.getAudioTracks())stream.addTrack(track);
        }
        const rec=new MediaRecorder(stream,{mimeType:mime,videoBitsPerSecond:6500000});
        const parts=[];let total=0;
        rec.ondataavailable=e=>{
            if(!e.data.size)return;
            parts.push(e.data);total+=e.data.size;
            trimTakes(total);
            // Keep the final recorder chunk intact, even if it runs past our soft cap.
            if(total>=available.bytes&&rec.state==='recording') {
                notify('Достигнут лимит памяти дублей. Сохраняю файл');stopLocal();
            }
        };
        rec.onerror=()=>{
            if(recorder===rec)stopLocal();
            notify('Сбой видеокодера. Проверь сохранённый фрагмент');
        };
        rec.onstop=async()=>{
            stream.getTracks().forEach(t=>t.stop());
            recorder=null;clearInterval(takeTimer);
            $('local').classList.remove('active');$('local').querySelector('span').textContent='Запись превью';
            localControls();
            if(document.hidden)visibility();
            const blob=new Blob(parts,{type:mime.split(';')[0]});
            parts.length=0;
            if(!blob.size){notify('Кадры не записаны');return;}
            const name=filename(mime.includes('mp4')?'mp4':'webm');
            await addTake(blob,name);
        };
        rec.start(1000);recorder=rec;
        startedAt=Date.now();
        $('local').classList.add('active');
        const update=()=>$('local').querySelector('span').textContent=stamp((Date.now()-startedAt)/1000);
        update();takeTimer=setInterval(update,500);
    }catch(e){
        stream.getTracks().forEach(t=>t.stop());
        if(pendingTake===stream)throw e;
    }finally{
        if(pendingTake===stream)pendingTake=null;
        localControls();
    }
});
let resumeFile=false;
function visibility(){
    if(desktopView)return;
    const pause=document.hidden && (android||!recorder);
    if(pause===sleeping)return;
    sleeping=pause;
    if(sleeping){
        pauseLive();syncPreviewRate();
        drag=null;
        if(afPoint){afPoint=null;guides();}
        endMeasurement();meterVersion++;clearTimeout(pollTimer);clearTimeout(signalTimer);videoRequest=null;
        stopLocal();
        resumeFile=source==='file'&&!video.paused;
        if(resumeFile)video.pause();
    }else{
        if(resumeFile)video.play().catch(()=>{});
        resumeFile=warnedTake=false;
        resumeLive();
        if(online){clearTimeout(pollTimer);poll(version);}
    }
}
document.addEventListener('visibilitychange',visibility);
window.addEventListener('beforeunload',event=>{
    if(recorder||saving||$('takes').querySelector('[data-pending]')){
        event.preventDefault();event.returnValue='';
    }
});
window.addEventListener('pagehide',()=>{
    version++;clearTimeout(pollTimer);clearTimeout(signalTimer);resumeFrames();
    if(online)fetch('/api?cmd=disconnect',{headers,keepalive:true}).catch(()=>{});
    stopLocal();stopMedia();
});
document.addEventListener('keydown',e=>{
    if(studio)return;
    if(dialog.open||e.repeat||e.ctrlKey||e.altKey||e.metaKey||e.target.matches('input,select'))return;
    if(e.key==='Escape'||desktopView&&['Tab',' '].includes(e.key)){e.preventDefault();setLock(false);return;}
    if(locked)return;
    const id={z:'zebra',p:'peak',g:'grid',f:'false',l:'lut',x:'compare',i:'inspect',v:'side','1':'zoom',' ':'freeze'}[e.key.toLowerCase()];
    if(id){e.preventDefault();$(id).click();}
});
try {
    const saved=JSON.parse(preference('look-v1')||'{}');
    if(!saved.resolveProfile && saved.curve==='soft')saved.curve='resolve';
    for(const input of controls) {
        if(!(input.id in saved))continue;
        if(input.type==='checkbox')input.checked=!!saved[input.id];
        else if(input.tagName!=='SELECT'||[...input.options].some(o=>o.value===saved[input.id]))input.value=saved[input.id];
    }
} catch {}
toggleSide(preference('hideScopes')==='true');
refreshOptions();
demo().catch(e=>hint(e.message));
