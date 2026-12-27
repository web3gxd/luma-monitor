'use strict';
(()=>{
const css=document.createElement('link');
css.rel='stylesheet';css.href='studio.css';document.head.append(css);
const panel=document.createElement('section');
panel.id='studio';panel.hidden=true;
panel.innerHTML=`
<div id="pPhoto" hidden><div id="pSurface"><img id="pImage" alt=""><canvas id="pMask" hidden></canvas></div></div>
<div class="bar top">
 <div class="group">
  <button id="pBack" title="Вернуться в видеомонитор">‹ Видео</button>
  <div class="divider"></div>
  <button id="pSony" title="Подключение Sony">Sony</button>
  <button id="pDir" data-icon="folder"><span id="pFolderName">Папка или файлы</span></button>
 </div>
 <div class="group">
  <button id="pLive" title="Вернуться к Live View (L)">LIVE</button>
  <select id="pDelay" title="Просмотр нового кадра"><option value="0">Без показа</option><option value="3">3 с</option><option value="5">5 с</option><option value="10" selected>10 с</option><option value="15">15 с</option><option value="30">30 с</option><option value="-1">До смены</option></select>
  <button id="pPlot" data-icon="panel" title="Скопы (H)"><span class="shrink">Скопы</span></button>
  <button id="pClip" data-icon="limits" title="Мигание светов и теней (B)">CLIP</button>
  <button id="pClean" data-icon="monitor" title="Чистый экран (Tab)"><span class="tiny">Clean</span></button>
  <button id="pFull" data-icon="full" title="Полный экран (F)"></button>
  <button id="pSetup" data-icon="tune" title="Съёмка и подсказки"></button>
 </div>
</div>
<div id="pCaption"><b></b><span></span><i></i></div>
<div class="bar bottom">
 <div class="tools">
  <div id="pScopes">
   <small id="pHistTitle">RGB<span>0 — 255</span></small><canvas id="pHist" width="384" height="128"></canvas>
   <small id="pWaveTitle">Waveform<span>Y</span></small><canvas id="pWave" width="384" height="128"></canvas>
  </div>
  <div class="group" id="pRate">
   <button id="pPick" data-icon="flag" title="Выбрать (P)">P</button>
   <button id="pReset" title="Снять флаг (U)">U</button>
   <button id="pReject" title="Отклонить (X)">✕</button>
   <div class="divider"></div><div id="pStars"></div>
   <button id="pApply" title="Записать все оценки и флаги рядом с ARW (Ctrl+S)">XMP</button>
  </div>
  <div id="pStrip">
   <button id="pPrev" title="Предыдущий (←)">‹</button><div class="roll"></div>
   <button id="pNext" title="Следующий (→)">›</button>
   <span id="pIndex"></span>
   <select id="pFilter" title="Отбор"><option value="all">Все</option><option value="pick">Выбор</option><option value="none">Без флага</option><option value="reject">Брак</option><option value="best">★★★★+</option></select>
  </div>
 </div>
 <div class="tools rightTools">
  <div class="group" id="pZoom">
   <button id="pFit" title="Вписать (0 на цифровой панели)">Вписать</button>
   <button id="pMinus">−</button><span id="pStats"></span><button id="pPlus">+</button>
   <button id="pOne" title="Пиксель в пиксель (Z)">1:1</button>
  </div>
  <div id="pCam" class="group">
   <div id="pControls" class="row"></div>
   <button id="pTune" data-icon="tune" title="Все параметры Sony">Sony</button>
   <button id="pTake" title="Спуск (пробел)">Снять</button>
  </div>
 </div>
</div>
<div id="pNotice" hidden></div>
<div id="pHelp" hidden>
 <b>Съёмка на компьютер</b>
 <p>На Sony выбери режим фото, RAW & JPEG и PC Remote по USB. В PC Remote укажи PC+Camera, RAW+J PC Save Img → RAW & JPEG и PC Save Image Size → Original.</p>
 <p>Выбери папку и подключи Sony. Для просмотра папки другой программы подключать камеру здесь не нужно.</p>
 <hr>
 <label>Скопы<select id="pCharts"><option value="both">RGB + Waveform</option><option value="hist">RGB</option><option value="wave">Waveform</option></select></label>
 <label>Мигание<select id="pLimits"><option value="0">0 / 255</option><option value="2">2% / 98%</option><option value="5">5% / 95%</option></select></label>
 <label>Быстрый отбор · XMP и следующий кадр<input id="pQuick" type="checkbox"></label>
 <label>После оценки перейти дальше<input id="pAdvance" type="checkbox"></label>
 <label>Сохранять зум между кадрами<input id="pKeep" type="checkbox"></label>
 <p>При увеличении, отборе и ручном просмотре таймер останавливается. L возвращает эфир. Колесо меняет масштаб, двойной клик переключает 1:1. Tab скрывает панели.</p>
 <p>← → листают. P выбрать, X отклонить, U очистить флаг. 0–5 звёзд. Ctrl+S записывает XMP для ARW. В быстром режиме каждая отметка сохраняется сразу. В Lightroom Classic выбери ARW и вызови «Отбор LUMA» в меню дополнительных модулей.</p>
</div>`;
document.body.append(panel);
icons.flag='M5 22V3h8l2 3h6v10h-8l-2-3H5';
panel.querySelectorAll('[data-icon]').forEach(b=>icon(b,b.dataset.icon));
const roll=panel.querySelector('.roll'),mask=$('pMask');
let img=$('pImage'),opening=null,decoding=null,deferred=null,maskLimit=null,scopeMode=null;
let items=[],folder='',rev=0,selected=null,run=0,tick,holdTimer,lastPlot=0,unreadStars=false;
let scale=1,pixelZoom=0,tx=0,ty=0,dragging=null,changing=false,saving=false,fetching=null,clean=false;
let errorTimer, objectUrl, review=false, videoFull=false, pausedVideo=false, writeBlocked=false, folderReady=false;
const edits=new Map(),thumbnails=new Map();
const key='photoPrefs';
const fields=['pDelay','pCharts','pLimits','pQuick','pAdvance','pKeep'];
let prefs={charts:true,clip:false};
try {Object.assign(prefs,JSON.parse(preference(key)||'{}'));}catch{}
const remember=()=>setPreference(key,JSON.stringify(prefs));
const showError=text=>{
    clearTimeout(errorTimer);
    $('pNotice').textContent=text;$('pNotice').hidden=!text;
    if(text)errorTimer=setTimeout(()=>$('pNotice').hidden=true,6000);
};
const command=async cmd=>{
    const r=await fetch('/photos?'+cmd,{headers});
    if(!r.ok)throw Error('Проверь соединение с LUMA Monitor');
    const data=await r.json();
    if(data.pending){writeBlocked=true;controls();}
    if(data.error)throw Error(data.error);
    if(writeBlocked&&(data.items||cmd==='end')){writeBlocked=false;showError('');controls();}
    return data;
};
const image=async (cmd,signal,shot)=>{
    const response=await fetch('/photos?'+cmd,{headers,signal});
    if(response.status===422)throw Error('В ARW нет доступного JPEG-превью');
    if(!response.ok)throw Error('Снимок недоступен');
    if(shot?.embedded&&!signal.aborted&&!edits.has(shot.id)){
        const values=response.headers.get('X-Luma-Mark');
        const target=items.find(i=>i.id===shot.id&&i.embedded);
        if(values&&target)[target.rating,target.pick]=values.split(',').map(Number);
    }
    return URL.createObjectURL(await response.blob());
};
const current=()=>items.find(i=>i.id===selected);
const sameImage=(a,b)=>a.id===b.id&&a.name===b.name&&a.imageRev===b.imageRev;
const mark=i=>edits.get(i.id)||i;
function filtered(){
    const filter=$('pFilter').value;
    if(filter==='all')return items;
    return items.filter(i=>{
        const m=mark(i);
        return filter==='pick'?m.pick===1:filter==='none'?m.pick===0:filter==='reject'?m.pick===-1:m.rating>=4;
    });
}
function caption(){
    const shot=review&&current();
    const [badge,text]=$('pCaption').children;
    badge.textContent=shot?(shot.embedded?'Превью ARW':shot.raw?'ARW + JPEG':'JPEG'):waitingSince||!$('warning').hidden?$('badge').textContent:
        online?'LIVE':source==='demo'?'ДЕМО':'ПРОСМОТР';
    text.textContent=shot?shot.name+'   '+img.naturalWidth+' × '+img.naturalHeight+
        (shot.rating<0?'   XMP защищён':''):!folder?'Выбери папку съёмки':!online?'Просмотр папки':status?.dest!==17?'Для передачи установи PC+Camera на Sony':'ZV-E10   ·   '+(status.battery>=0?status.battery+'%':'')+'   ·   '+status.photos+' кадров на SD';
    pressed('pLive',!review);
}
function controls(){
    if(!tick&&!fetching&&document.hidden&&(online||writeBlocked))schedule(0);
    $('pSony').textContent=online?'ZV-E10 · '+(source==='usb'?'USB':'Wi-Fi'):'Подключить Sony';
    $('pCam').hidden=!online;
    $('pTake').disabled=!online||status?.dest!==17||status?.photos<=0||!folder||!folderReady||status?.rec===1||changing||writeBlocked;
    if(!online)$('pControls').replaceChildren();
    else if(status)for(const name of ['shutter','aperture','iso','wb','ev'])
        cameraSetting($('pControls'),'fast-'+name,name,status.settings[name],showError);
    caption();
}
function releaseThumbnail(id){
    const button=thumbnails.get(id);
    button.loading?.abort();
    if(button.firstChild.src)URL.revokeObjectURL(button.firstChild.src);
    button.remove();
    thumbnails.delete(id);
}
function renderThumbnails(list,pos){
    const n=online&&innerWidth<1400?5:7;
    const start=Math.max(0,Math.min(list.length-n,(pos<0?list.length:pos)-Math.floor(n/2)));
    const visible=clean?[]:list.slice(start,start+n);
    for(const button of [...roll.children])if(!visible.some(i=>i.id===button.photoId))button.remove();
    let slot=0;
    for(const item of visible){
        let button=thumbnails.get(item.id);
        if(button&&(button.title!==item.name||button.imageRev!==item.imageRev)){
            releaseThumbnail(item.id);button=null;
        }
        if(!button){
            button=document.createElement('button');button.photoId=item.id;
            button.imageRev=item.imageRev;
            if(review&&item.id===selected&&item.imageRev===img.imageRev){
                // Reuse the decoded still instead of asking ImageIO to decode 24 MP a second time.
                const ratio=180/Math.max(img.naturalWidth,img.naturalHeight);
                const thumb=makeCanvas(Math.max(1,Math.round(img.naturalWidth*ratio)),Math.max(1,Math.round(img.naturalHeight*ratio)));
                thumb.getContext('2d').drawImage(img,0,0,thumb.width,thumb.height);
                button.append(thumb);
            }else{
                const thumb=new Image();thumb.alt='';
                button.append(thumb);
                button.loading=new AbortController();
                image('thumb:'+item.id,button.loading.signal).then(url=>{
                    if(thumbnails.get(item.id)!==button)URL.revokeObjectURL(url);
                    else thumb.src=url;
                }).catch(()=>{}).finally(()=>button.loading=null);
            }
            button.append(document.createElement('i'));
            button.title=item.name;
            button.onclick=()=>openShot(item);
        }
        thumbnails.delete(item.id);
        thumbnails.set(item.id,button);
        const m=mark(item);
        button.classList.toggle('active',review&&selected===item.id);
        button.lastChild.textContent=(m.pick>0?'⚑ ':m.pick<0?'× ':'')+(m.rating>0?m.rating+'★':'')+(edits.has(item.id)?' •':'');
        if(roll.children[slot]!==button)roll.insertBefore(button,roll.children[slot]||null);
        slot++;
    }
    // Two strips of small previews, never a cache of full-resolution captures.
    while(thumbnails.size>14)releaseThumbnail(thumbnails.keys().next().value);
}
function renderRoll(scanning=false){
    if(document.hidden)return;
    const list=filtered(),pos=list.findIndex(i=>i.id===selected);
    $('pStrip').hidden=!items.length;
    $('pRate').hidden=!items.length;
    $('pZoom').hidden=!review;
    $('pIndex').textContent=(pos<0?'–':pos+1)+' / '+list.length;
    $('pNext').disabled=!list.length||pos===list.length-1;
    $('pPrev').disabled=!list.length||pos===0;
    // A held arrow can cross dozens of 24 MP files before a decode finishes.
    // Keep the strip's width steady, but never mark a stale frame as selected.
    roll.inert=scanning&&!clean;
    if(roll.inert)roll.querySelector('.active')?.classList.remove('active');
    else renderThumbnails(list,pos);
    const active=current(),m=active&&mark(active);
    for(const [id,p] of [['pPick',1],['pReset',0],['pReject',-1]]){
        pressed(id,review&&m?.pick===p);
        $(id).disabled=!review||!active?.raw||active.rating<0||saving;
    }
    [...$('pStars').children].forEach((b,i)=>{
        b.classList.toggle('on',review&&m?.rating>i);
        b.disabled=$('pPick').disabled;
    });
    $('pApply').disabled=!edits.size||saving;
    $('pApply').textContent=edits.size?'Записать XMP · '+edits.size:'XMP';
    caption();
}
function move(step,repeat=false){
    const target=opening?.pending??opening?.id??(review?selected:null);
    const list=filtered(),index=list.findIndex(i=>i.id===target);
    const shot=list[index<0?(step<0?list.length-1:0):index+step];
    if(!shot)return;
    // Keep showing completed photos while a key is held. Skip the intermediate
    // requests but keep the exact final position, even on a direction change.
    if(repeat&&opening&&!opening.automatic)opening.pending=shot.id;
    else openShot(shot);
}
async function edit(changes){
    const shot=current();
    if(!review||!shot||saving||opening||changing)return;
    if(!shot.raw)return showError('Для записи XMP нужен файл ARW');
    if(shot.rating<0)return showError('Этот XMP содержит несовместимые метки. Исходный файл защищён');
    stopTimer();
    const m=mark(shot);
    const filter=$('pFilter').value;
    const list=filtered(),next=list[list.indexOf(shot)+1];
    const value={rating:m.rating,pick:m.pick,...changes};
    if(value.rating===shot.rating&&value.pick===shot.pick)edits.delete(shot.id);
    else edits.set(shot.id,value);
    renderRoll();
    if(prefs.pQuick&&edits.has(shot.id)){
        const written=await saveMarks(shot.id);
        if(!written||!review||opening||current()?.id!==shot.id)return;
    }
    // Saving can outlive a filter switch or an external change to the next shot.
    if((prefs.pQuick||prefs.pAdvance)&&next&&filter===$('pFilter').value)
        openShot(filtered().find(i=>i.id===next.id));
}
for(let n=1;n<=5;n++){
    const b=document.createElement('button');b.textContent='★';b.title=n+' из 5';
    b.onclick=()=>edit({rating:mark(current()).rating===n?0:n});$('pStars').append(b);
}
action('pPick',()=>edit({pick:1}));action('pReset',()=>edit({pick:0}));action('pReject',()=>edit({pick:-1}));
action('pApply',()=>saveMarks());
async function saveMarks(only){
    if(saving||!edits.size)return;
    saving=true;renderRoll();let count=0,err='';
    try{
        if(fetching)await fetching.catch(()=>{});
        if(!edits.size)return;
        for(const [id,m] of edits){
            if(only!==undefined&&id!==only)continue;
            try{
                const shot=items.find(i=>i.id===id);
                if(!shot?.raw||shot.rating<0)throw Error('Файл ARW недоступен');
                const r=await command(['rate',id,m.rating,m.pick,shot.rating,shot.pick].join(':'));
                if(!r.ok)throw Error('Папка недоступна');
                Object.assign(shot,m);
                edits.delete(id);count++;
            }catch(e){err=e.message;}
        }
        if(err)showError('Записано '+count+' · '+err);
        else {showError('');if(only===undefined)notify('XMP сохранены · '+count);}
        return count;
    }finally{saving=false;renderRoll();}
}
function stopTimer(){clearTimeout(holdTimer);holdTimer=null;$('pCaption').getAnimations({subtree:true}).forEach(a=>a.cancel());}
function autoReturn(){
    stopTimer();
    if(online&&review&&Number(prefs.pDelay)>0){
        $('pCaption').lastChild.animate([{transform:'scaleX(1)'},{transform:'scaleX(0)'}],Number(prefs.pDelay)*1000);
        holdTimer=setTimeout(live,Number(prefs.pDelay)*1000);
    }
}
function live(){
    stopTimer();opening?.controller.abort();opening=deferred=null;
    review=false;
    $('pPhoto').hidden=true;img.removeAttribute('src');
    if(objectUrl)URL.revokeObjectURL(objectUrl);
    objectUrl=null;
    mask.width=1;mask.height=1;
    resumeLive();
    renderRoll();repaint(true);
}
async function openShot(shot,automatic=false){
    if(!shot||!studio)return;
    opening?.controller.abort();
    stopTimer();
    if(document.hidden){
        // Keep only the identity. Its separate JPEG may arrive before restore.
        opening=null;deferred={id:shot.id,automatic};
        return;
    }
    const controller=new AbortController();
    const {signal}=controller;
    opening={id:shot.id,controller,automatic};
    let url,next;
    try{
        // Aborting fetch cannot cancel an ongoing 24 MP decode. Only the
        // latest selection may start another one when this decoder is free.
        if(decoding)await decoding;
        if(signal.aborted)return;
        url=await image('image:'+shot.id,signal,shot);
        if(signal.aborted)return;
        next=new Image();next.src=url;
        decoding=next.decode().then(()=>true,()=>false);
        const ready=await decoding;
        decoding=null;
        if(signal.aborted||!studio||!items.some(i=>sameImage(i,shot)))return;
        if(!ready)throw Error('JPEG ещё не готов или повреждён');
        // Preserve the inspected point as a fraction of the frame. An EXIF
        // rotation or higher-resolution companion can change both dimensions.
        if(!prefs.pKeep)pixelZoom=0;
        if(review&&pixelZoom){
            tx*=next.naturalWidth/img.naturalWidth;
            ty*=next.naturalHeight/img.naturalHeight;
        }else tx=ty=0;
        dragging=null;
        next.id=img.id;next.alt='';next.imageRev=shot.imageRev;
        img.replaceWith(next);img.removeAttribute('src');img=next;
        // The two fixed-size overlays are reusable until the still or their settings change.
        maskLimit=scopeMode=null;
        if(objectUrl)URL.revokeObjectURL(objectUrl);
        objectUrl=url;url=null;review=true;selected=shot.id;
        pauseLive();
        $('pPhoto').hidden=false;
        const scanning=!!opening.pending&&opening.pending!==shot.id;
        position();renderRoll(scanning);
        // Expensive full-image overlays only belong to the settled frame.
        // Never show a previous mask or histogram on a new photograph.
        if(scanning){
            mask.hidden=true;$('pScopes').hidden=true;
        }else redraw();
        if(automatic)autoReturn();
    }catch(e){
        if(!signal.aborted){showError(e.message);renderRoll();if(review)redraw();}
    }finally{
        if(url){next?.removeAttribute('src');URL.revokeObjectURL(url);}
        if(opening?.controller===controller){
            const pending=opening.pending;
            opening=null;
            if(pending&&pending!==shot.id){
                const target=filtered().find(i=>i.id===pending);
                if(target)openShot(target);
                else if(review){renderRoll();redraw();}
            }
        }
    }
}
function fit(){return Math.min(innerWidth/img.naturalWidth,innerHeight/img.naturalHeight);}
function bound(z,native){return Math.min(Math.max(20,native),Math.max(Math.min(1,native),z));}
function position(){
    if(!review)return;
    // pixelZoom stores physical display pixels per image pixel. Zero means fit.
    const native=one();
    scale=pixelZoom?bound(pixelZoom*native,native):1;
    const w=img.naturalWidth*fit(),h=img.naturalHeight*fit();
    const dx=Math.max(0,(w*scale-innerWidth)/2),dy=Math.max(0,(h*scale-innerHeight)/2);
    tx=Math.min(dx,Math.max(-dx,tx));ty=Math.min(dy,Math.max(-dy,ty));
    const s=$('pSurface').style;
    s.width=w+'px';s.height=h+'px';
    s.transform='translate('+(innerWidth/2+tx-w*scale/2)+'px,'+(innerHeight/2+ty-h*scale/2)+'px) scale('+scale+')';
    $('pStats').textContent=Math.round(100*scale/native)+'%';
    $('pPhoto').classList.toggle('grab',scale>1);
}
function zoomAt(z,x=innerWidth/2,y=innerHeight/2){
    if(!review)return;
    stopTimer();
    const native=one();
    const fitting=z==null;
    z=fitting?1:bound(z,native);
    tx=(x-innerWidth/2)*(1-z/scale)+tx*z/scale;
    ty=(y-innerHeight/2)*(1-z/scale)+ty*z/scale;
    pixelZoom=fitting?0:z/native;position();
}
function one(){return 1/(fit()*devicePixelRatio);}
function toggleZoom(e){zoomAt(scale!==1?null:one()!==1?one():2,e?.clientX,e?.clientY);}
const photo=$('pPhoto');
photo.onwheel=e=>{e.preventDefault();zoomAt(scale*Math.exp(-e.deltaY*.002),e.clientX,e.clientY);};
photo.ondblclick=toggleZoom;
photo.onpointerdown=e=>{
    if(scale<=1)return;
    dragging={x:e.clientX-tx,y:e.clientY-ty};
    photo.setPointerCapture(e.pointerId);
};
photo.onpointermove=e=>{if(dragging){tx=e.clientX-dragging.x;ty=e.clientY-dragging.y;position();}};
photo.onlostpointercapture=()=>dragging=null;
action('pFit',()=>zoomAt(null));action('pOne',()=>zoomAt(one()));
action('pMinus',()=>zoomAt(scale/1.35));action('pPlus',()=>zoomAt(scale*1.35));
action('pNext',()=>move(1));action('pPrev',()=>move(-1));
action('pLive',live);
$('pFilter').onchange=()=>{
    // A held arrow belongs to the previous list, even if its decode finishes later.
    if(opening&&!opening.automatic){
        opening.controller.abort();opening=null;
        if(review)redraw();
    }
    renderRoll();$('pFilter').blur();
    if(unreadStars&&$('pFilter').value==='best')schedule(0);
    const list=filtered();
    if(review&&list.length&&!list.includes(current()))openShot(list[0]);
};
function drawScopes(data){
    if(prefs.pCharts!=='wave')scope($('pHist'),'rgb',data);
    if(prefs.pCharts!=='hist')scope($('pWave'),'wave',data);
}
function meters(now,force){
    if(review||clean||!prefs.charts||document.hidden||(!force&&now-lastPlot<budget.meter))return;
    lastPlot=now;
    if(gpu&&!force){
        const seq=meterVersion;
        gpu.meter(data=>{if(seq===meterVersion&&studio&&!review&&!clean&&prefs.charts&&!document.hidden)drawScopes(data);});
    }else drawScopes(measure(original,{},null));
}
function drawMask(){
    mask.hidden=!prefs.clip;
    if(!prefs.clip||!review||maskLimit===prefs.pLimits)return;
    // One bounded raster per still. Only opacity changes during the blink.
    const ratio=Math.min(1,1920/Math.max(img.naturalWidth,img.naturalHeight));
    mask.width=Math.max(1,Math.round(img.naturalWidth*ratio));
    mask.height=Math.max(1,Math.round(img.naturalHeight*ratio));
    const ctx=mask.getContext('2d',{willReadFrequently:true});
    ctx.imageSmoothingEnabled=false;
    ctx.drawImage(img,0,0,mask.width,mask.height);
    const pixels=ctx.getImageData(0,0,mask.width,mask.height);
    const data=pixels.data,limit=+prefs.pLimits*2.55;
    for(let i=0;i<data.length;i+=4){
        const y=.2126*data[i]+.7152*data[i+1]+.0722*data[i+2];
        if(y>=254.999-limit){data[i]=255;data[i+1]=27;data[i+2]=36;}
        else if(y<=limit){data[i]=0;data[i+1]=91;data[i+2]=255;}
        else data[i+3]=0;
    }
    ctx.putImageData(pixels,0,0);
    maskLimit=prefs.pLimits;
}
function redraw(){
    pressed('pClip',prefs.clip);pressed('pPlot',prefs.charts);
    $('pScopes').hidden=!prefs.charts;
    $('pHist').hidden=$('pHistTitle').hidden=prefs.pCharts==='wave';
    $('pWave').hidden=$('pWaveTitle').hidden=prefs.pCharts==='hist';
    if(!review){repaint(true);return;}
    if(clean)return;
    if(prefs.charts&&scopeMode!==prefs.pCharts){
        drawScopes(measure(img,{},null));
        scopeMode=prefs.pCharts;
    }
    drawMask();
}
for(const id of fields){
    const elem=$(id),prop=elem.type==='checkbox'?'checked':'value';
    if(id in prefs)elem[prop]=prefs[id];
    prefs[id]=elem[prop];
    elem.onchange=()=>{
        prefs[id]=elem[prop];remember();elem.blur();
        if(id==='pDelay')autoReturn();
        if(id==='pCharts'||id==='pLimits')redraw();
    };
}
function toggleClean(){
    clean=!clean;panel.classList.toggle('pClean',clean);$('pHelp').hidden=true;
    if(!clean)renderRoll();
    redraw();
}
action('pClean',toggleClean);
panel.addEventListener('click',e=>{if(clean&&e.target!==$('pClean')&&!e.target.closest('button'))toggleClean();});
action('pFull',()=>$('full').click());
action('pSetup',()=>{$('pHelp').hidden=!$('pHelp').hidden;});
action('pPlot',()=>{prefs.charts=!prefs.charts;remember();redraw();});
action('pClip',()=>{prefs.clip=!prefs.clip;remember();redraw();});
action('pSony',()=>$('source').click());
action('pTune',()=>$('camera').click());
action('pTake',async()=>{
    if($('pTake').disabled)return;
    changing=true;controls();
    try{await request('photo');notify('Спуск · ожидаю файл Sony');}
    finally{changing=false;controls();schedule(40);}
});
function schedule(delay){
    clearTimeout(tick);
    // Keep tethered imports and retries alive while a local review is minimized.
    const idle=document.hidden&&!online&&!writeBlocked;
    tick=studio&&folder&&!idle?setTimeout(()=>sync(),delay):null;
}
document.addEventListener('visibilitychange',()=>{
    if(!studio||!folder)return;
    if(document.hidden){
        if(!online&&!writeBlocked)schedule(0);
        if(opening){
            deferred={id:opening.pending??opening.id,automatic:opening.automatic};
            opening.controller.abort();opening=null;
        }
        return;
    }
    schedule(0);
    const target=deferred;deferred=null;
    const shot=target&&items.find(i=>i.id===target.id);
    if(shot)openShot(shot,target.automatic);
    else renderRoll();
});
async function sync(choose=false){
    if(!studio||changing||saving||fetching){schedule(200);return;}
    const session=run;
    let delay=online?400:800;
    try{
        const index=!choose&&unreadStars&&$('pFilter').value==='best';
        const request=online&&status?.dest===17?'pull:':'list:';
        fetching=command(choose?'choose':request+(index?'stars:':'')+rev);
        const data=await fetching;
        if(!studio||session!==run)return;
        if(!choose&&!folderReady&&folder){
            folderReady=true;
            showError('');controls();
        }
        if(data.indexing){
            if($('pFilter').value==='best'){$('pIndex').textContent='…';delay=30;}
            return;
        }
        if(!data.items){
            if(index){unreadStars=false;renderRoll();}
            return;
        }
        unreadStars=!!data.unreadStars;
        folderReady=!!data.folder;
        const changed=folder!==data.folder;
        if(choose)$('pFilter').value='all';
        if(changed)for(const id of thumbnails.keys())releaseThumbnail(id);
        // An external editor can replace the JPEG without changing the paired RAW.
        const active=deferred?.id??opening?.pending??opening?.id??(review?selected:null);
        const oldImage=active&&items.find(i=>i.id===active);
        const replacement=oldImage&&data.items.find(i=>i.id===active&&!sameImage(i,oldImage));
        const ids=new Set(items.map(i=>i.id));
        if(!changed&&edits.size){
            const previous=new Map(items.map(item=>[item.id,item]));
            const incoming=new Map(data.items.map(item=>[item.id,item]));
            let conflicts=0;
            for(const id of edits.keys()){
                const shot=incoming.get(id),old=previous.get(id);
                if(!shot?.raw||old?.rating!==shot.rating||old.pick!==shot.pick){
                    edits.delete(id);conflicts++;
                }
            }
            if(conflicts)showError('Файлы изменились вне LUMA. Проверь отбор заново · '+conflicts);
        }
        items=data.items;
        if(changed){
            folder=data.folder;
            $('pFolderName').textContent=folder?folder.split(/[\\/]/).pop()||folder:'Папка или файлы';
            $('pDir').title=folder;
            selected=null;pixelZoom=0;edits.clear();$('pFilter').value='all';
            if(review)live();
        }
        rev=data.revision||0;
        const fresh=items.filter(i=>!ids.has(i.id)).pop();
        if(choose||changed){
            $('pFolderName').textContent=(folder.split(/[\\/]/).pop()||folder)+(data.subset?' · '+items.length:'');
            if(data.catalogWarning)showError(data.catalogWarning);
            else if(data.subset&&!items.length)showError('Для выбранных ARW нет JPEG с тем же именем');
            else if(!online)notify('Кадров · '+items.length+'    Выбрано · '+items.filter(i=>i.pick===1).length);
        }
        if(review&&!current())live();
        if(data.saved){
            delay=40;
            if(data.saved.endsWith('.ARW')&&data.rawOnly)notify('ARW сохранён · ожидаю JPEG');
        }else if(changed&&data.rawOnly)notify('ARW без превью · '+data.rawOnly+'. Для просмотра нужен JPEG.');
        controls();
        if(choose&&items.length&&!online&&(changed||!current()))openShot(items[0]);
        else if(replacement)openShot(replacement,deferred?.automatic||opening?.automatic||!!holdTimer);
        else if(index&&review&&!opening&&$('pFilter').value==='best'){
            const best=filtered();
            const target=deferred?.id??selected;
            if(best.length&&!best.some(i=>i.id===target))openShot(best[0]);
            else renderRoll();
        }
        else if(choose&&current())renderRoll();
        else if(fresh && (changed&&!online||!changed&&(+prefs.pDelay!==0||!online)))openShot(fresh,!changed);
        else renderRoll();
    }catch(e){
        if(!choose){folderReady=false;controls();}
        showError(e.message);delay=2500;
    }
    finally{fetching=null;if(session===run)schedule(delay);}
}
action('pDir',async()=>{
    if(edits.size)return showError('Сначала сохрани оценки в XMP или отмени отбор');
    if(changing||saving)return;
    const session=run;
    if(fetching)await fetching.catch(()=>{});
    if(session===run&&!edits.size){
        panel.inert=true;
        try{await sync(true);}finally{panel.inert=false;}
    }
});
async function closeStudio(){
    if(saving||changing)return;
    if(edits.size&&!confirm('Есть незаписанные пометки. Выйти без сохранения?'))return;
    changing=true;controls();clearTimeout(tick);
    panel.inert=true;
    try {
        if(fetching)await fetching.catch(()=>{});
        await command('end');
    } catch(e) {
        showError(e.message);schedule(1000);return;
    } finally {
        changing=false;panel.inert=false;controls();
    }
    run++;clearTimeout(tick);stopTimer();opening?.controller.abort();opening=deferred=null;
    const wasReview=review;
    studio=null;panel.hidden=true;document.body.classList.remove('studio');
    review=clean=false;panel.classList.remove('pClean');
    if(objectUrl)URL.revokeObjectURL(objectUrl);
    objectUrl=null;img.removeAttribute('src');mask.width=1;mask.height=1;
    for(const id of thumbnails.keys())releaseThumbnail(id);
    edits.clear();items=[];selected=null;rev=0;folder='';folderReady=unreadStars=false;renderRoll();
    $('pFolderName').textContent='Папка или файлы';
    if(!videoFull&&document.fullscreenElement)document.exitFullscreen().catch(()=>{});
    if(pausedVideo)video.play().catch(()=>{});
    if(wasReview)resumeLive();
    repaint(true);
}
action('pBack',closeStudio);
window.addEventListener('beforeunload',event=>{
    if(studio&&(edits.size||writeBlocked||saving||changing)){event.preventDefault();event.returnValue='';}
});
window.addEventListener('resize',()=>{if(studio){position();renderRoll();}});
document.addEventListener('keydown',e=>{
    if(!studio||panel.inert||dialog.open||e.target.matches('select,input'))return;
    if(e.ctrlKey||e.metaKey){
        if(e.code==='KeyS'){e.preventDefault();$('pApply').click();}
        return;
    }
    if(e.code==='Tab'){e.preventDefault();if(!e.repeat)toggleClean();return;}
    if(e.code==='Escape'){
        if(clean)toggleClean();
        else if(!$('pHelp').hidden)$('pHelp').hidden=true;
        else if(review)live();
        return;
    }
    if(e.code==='ArrowLeft'||e.code==='ArrowRight'){
        e.preventDefault();move(e.code==='ArrowLeft'?-1:1,e.repeat);return;
    }
    if(e.repeat||e.altKey)return;
    const id={KeyP:'pPick',KeyX:'pReject',KeyU:'pReset',KeyH:'pPlot',KeyB:'pClip',KeyL:'pLive',KeyF:'pFull',Space:'pTake',Numpad0:'pFit'}[e.code];
    if(id){e.preventDefault();$(id).click();}
    else if(e.code==='KeyZ')toggleZoom();
    else if(/^Digit[0-5]$/.test(e.code))edit({rating:+e.code.slice(-1)});
});
window.openStudio=wasFull=>{
    if(studio)return;
    videoFull=wasFull;
    run++;
    pausedVideo=source==='file'&&!video.paused;if(pausedVideo)video.pause();
    if(frozen&&online)$('freeze').click();
    studio={get review(){return review;},update:controls,meters,
        look:()=>({limits:!clean&&prefs.clip&&performance.now()%1050<550,showWhite:true,showBlack:true,
            black:+prefs.pLimits,white:100-prefs.pLimits,peakColor:opt.peakColor,sensitivity:opt.sensitivity})};
    meterVersion++;panel.hidden=false;document.body.classList.add('studio');
    $('pHelp').hidden=true;$('pNotice').hidden=true;
    renderRoll();controls();redraw();sync();
};
})();
