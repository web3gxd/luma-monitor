'use strict';

function makeCanvas(w, h) {
    const c = document.createElement('canvas');
    c.width = w;
    c.height = h;
    return c;
}

function parseCube(text) {
    let n = 0, index = 0, table;
    let low = [0,0,0], high = [1,1,1];
    const fail = () => { throw Error('Нужен корректный 3D LUT .cube размером от 2 до 65'); };
    for (const raw of text.split(/\r?\n/)) {
        const line = raw.split('#')[0].trim();
        if (!line || /^TITLE\s/.test(line)) continue;
        const cells = line.split(/\s+/);
        if (cells[0] === 'LUT_3D_SIZE') {
            if (n || cells.length !== 2) fail();
            n = Number(cells[1]);
            if (!Number.isInteger(n) || n < 2 || n > 65) fail();
            table = new Float32Array(3*n*n*n);
        } else if (cells[0] === 'DOMAIN_MIN' || cells[0] === 'DOMAIN_MAX') {
            const values = cells.slice(1).map(Number);
            if (values.length !== 3 || !values.every(Number.isFinite)) fail();
            if (cells[0] === 'DOMAIN_MIN') low = values;
            else high = values;
        } else {
            if (!n || cells.length !== 3 || index >= table.length) fail();
            for (const cell of cells) {
                table[index++] = Number(cell);
                if (!Number.isFinite(table[index-1]) || Math.abs(table[index-1])>65504) fail();
            }
        }
    }
    if (!n || index !== table.length || high.some((v,i) => v <= low[i])) fail();
    return prepareCube(n,table,low,high);
}

function prepareCube(n,table,low,high) {
    // Cache the lower grid index and fractional part for all 256 possible channel values.
    const axes = low.map((min, channel) => {
        const scale = 3*n**channel;
        const base = new Int32Array(256), frac = new Float32Array(256);
        for (let i=0; i<256; i++) {
            const x = Math.min(1,Math.max(0,(i/255-min)/(high[channel]-min)))*(n-1);
            const left = Math.min(n-2,Math.floor(x));
            base[i] = left*scale;
            frac[i] = x-left;
        }
        return {base,frac};
    });
    return {n,table,axes,low,high};
}

function mapLut(data, cube, mix) {
    const {table:t,n,axes:[red,green,blue]} = cube;
    const dy = 3*n, dz = dy*n;
    for (let i=0; i<data.length; i+=4) {
        const r=data[i], g=data[i+1], b=data[i+2];
        const p=red.base[r]+green.base[g]+blue.base[b];
        const x=red.frac[r], y=green.frac[g], z=blue.frac[b];
        for (let c=0; c<3; c++) {
            const a=p+c, d=a+dy, e=a+dz, f=d+dz;
            const bottom=(t[a]*(1-x)+t[a+3]*x)*(1-y)+(t[d]*(1-x)+t[d+3]*x)*y;
            const top=(t[e]*(1-x)+t[e+3]*x)*(1-y)+(t[f]*(1-x)+t[f+3]*x)*y;
            data[i+c]=data[i+c]*(1-mix)+((1-z)*bottom+z*top)*255*mix;
        }
    }
}

const y8 = (r,g,b) => (13933*r + 46871*g + 4732*b + 32768) >> 16;
const contrastTables=['soft','linear'].map(mode=>Float32Array.from({length:256},(_,i)=>{
    const x=i/255,p=.335;
    if(mode==='linear')return (x-p)*1.3+p;
    return x<=p ? p*(x/p)**1.3 : 1-(1-p)*((1-x)/(1-p))**1.3;
}));
// Extend only the first clipped sample per channel. Interpolation reaches the
// clipping point inside a cell, while each measured node still clamps to its RGB8 value.
function resolveTable() {
    const bytes=resolveBytes(), table=new Float32Array(bytes.length), strides=[3,99,3267];
    for(let i=0;i<bytes.length;i++) {
        const v=bytes[i];
        table[i]=v/255;
        if(v!==0 && v!==255)continue;
        const node=(i/3)|0,r=node%33,g=((node/33)|0)%33,b=(node/1089)|0;
        if(Math.max(r,g,b)-Math.min(r,g,b)<=1)continue; // Preserve the neutral ramp.
        const stride=strides[i%3], pos=((i/stride)|0)%33;
        const span=v?pos:32-pos;
        if(span<2)continue;
        const step=v?-stride:stride;
        const first=Math.abs(bytes[i+step]-v), second=Math.abs(bytes[i+2*step]-v);
        if(!first || second<=first || second===255)continue;
        let edge=2*first-second;
        if(span>=3) {
            const third=Math.abs(bytes[i+3*step]-v);
            if(third>second && third<255)edge+=first-2*second+third;
        }
        const extra=Math.max(0,Math.min(-edge,(second-first)*.5));
        table[i]=v?1+extra/255:-extra/255;
    }
    return table;
}

let resolveCpu;
function applyLook(data,opt,cube) {
    if(opt.log && opt.curve==='resolve') {
        resolveCpu??=prepareCube(33,resolveTable(),[0,0,0],[1,1,1]);
        mapLut(data,resolveCpu,1);
    } else if(opt.log) {
        const table=contrastTables[opt.curve==='linear'?1:0];
        for(let i=0;i<data.length;i+=4) {
            const r=table[data[i]],g=table[data[i+1]],b=table[data[i+2]];
            const y=.2126*r+.7152*g+.0722*b;
            data[i]=(y+1.22*(r-y))*255;
            data[i+1]=(y+1.22*(g-y))*255;
            data[i+2]=(y+1.22*(b-y))*255;
        }
    }
    if(opt.lut && cube)mapLut(data,cube,opt.amount/100);
}
const peaks = [[255,45,46],[86,255,86],[23,216,255]];
const falsePalette = Array.from({length:256},(_,i) =>
    i<8 ? [124,40,175] : i<26 ? [36,94,226] : i>=102 && i<=118 ? [49,155,101] :
    i>=145 && i<=164 ? [210,133,146] : i>=249 ? [220,37,52] : i>=230 ? [213,196,52] : [i,i,i]);

function processImage(ctx, source, opt, ref, cube) {
    const w=source.width, h=source.height;
    if (ctx.canvas.width!==w || ctx.canvas.height!==h) {
        ctx.canvas.width=w;
        ctx.canvas.height=h;
    }
    ctx.drawImage(source,0,0);
    if (opt.zebra || opt.peak || opt.false || opt.key || opt.lut || opt.log || opt.limits) {
        const image=ctx.getImageData(0,0,w,h), data=image.data;
        const threshold=opt.threshold*255/100;
        const peak=peaks[opt.peakColor], edge=105-opt.sensitivity;
        const white=opt.limits&&opt.showWhite?opt.white*2.55:256;
        const black=opt.limits&&opt.showBlack?opt.black*2.55:-1;
        applyLook(data,opt,cube);
        if (opt.zebra || opt.peak || opt.false || opt.key || opt.limits) {
            for (let j=0, i=0; j<h; j++) for (let x=0; x<w; x++, i+=4) {
                const r=data[i], g=data[i+1], b=data[i+2], light=y8(r,g,b);
                if (opt.key) {
                    const delta=g-Math.max(r,b)-opt.keyLevel*2.55;
                    data[i+3]=255-Math.max(0,delta)*12;
                }
                let color;
                if (opt.peak && x<w-1 && j<h-1) {
                    const k=i+w*4;
                    const gradX=Math.abs(light-y8(data[i+4],data[i+5],data[i+6]));
                    const gradY=Math.abs(light-y8(data[k],data[k+1],data[k+2]));
                    if (gradX+gradY>edge) color=peak;
                }
                if(light>=white)color=[255,18,26];
                if(light<=black)color=[20,79,255];
                if (!color && opt.zebra && light>=threshold && ((x+j)&15)<7) color=[16,16,16];
                if (!color && opt.false) color=falsePalette[light];
                if (color) { data[i]=color[0]; data[i+1]=color[1]; data[i+2]=color[2]; }
            }
        }
        ctx.putImageData(image,0,0);
    }
    if (ref && (opt.key || opt.overlay)) {
        ctx.save();
        if (opt.key) ctx.globalCompositeOperation='destination-over';
        else ctx.globalAlpha=opt.opacity/100;
        ctx.drawImage(ref,0,0,w,h);
        ctx.restore();
    }
}

const sample=makeCanvas(256,144).getContext('2d',{willReadFrequently:true});
const colors=[[255,93,112],[100,237,155],[98,155,255],[198,212,216]];
function measure(source,opt,cube) {
    sample.imageSmoothingEnabled=false;
    sample.drawImage(source,0,0,256,144);
    const pixels=sample.getImageData(0,0,256,144).data;
    applyLook(pixels,opt,cube);
    return histogram(pixels);
}
const binsByFrame = new WeakMap();
function histogram(pixels) {
    // GPU readback reuses the same pixel buffer. Share its bins for the same lifetime.
    let sample=binsByFrame.get(pixels);
    if (!sample) {
        sample={pixels,hist:colors.map(()=>new Uint32Array(256))};
        binsByFrame.set(pixels,sample);
    }
    const hist=sample.hist, red=hist[0], green=hist[1], blue=hist[2], light=hist[3];
    red.fill(0); green.fill(0); blue.fill(0); light.fill(0);
    for(let i=0;i<pixels.length;i+=4) {
        const r=pixels[i], g=pixels[i+1], b=pixels[i+2];
        red[r]++; green[g]++; blue[b]++; light[y8(r,g,b)]++;
    }
    return sample;
}

const scopes = new WeakMap();
function makeScope(canvas,type) {
    const w=canvas.width, h=canvas.height, ctx=canvas.getContext('2d',{willReadFrequently:true,alpha:false});
    ctx.fillStyle='#0c0e0f';ctx.fillRect(0,0,w,h);
    ctx.strokeStyle='#323639';ctx.lineWidth=1.3;
    ctx.fillStyle='#859093';ctx.font='17px monospace';
    const line=(x,y,u,v)=>{ctx.beginPath();ctx.moveTo(x,y);ctx.lineTo(u,v);ctx.stroke();};
    const xs=new Int32Array(768), ys=new Int32Array(512), fractions=new Uint8Array(768);
    const wave=type==='wave'||type==='parade';
    if(type==='vector') {
        const radius=h*.45;
        ctx.save();
        ctx.translate(w/2,h/2);
        for(const k of [1,.75,.5,.25]) {
            ctx.beginPath();ctx.arc(0,0,radius*k,0,Math.PI*2);ctx.stroke();
        }
        line(-radius,0,radius,0);line(0,-radius,0,radius);
        // Keep saturated primary and secondary targets inside the circular graticule.
        for(const [letter,r,g,b] of [['R',255,0,0],['G',0,255,0],['B',0,0,255],['Y',255,255,0],['C',0,255,255],['M',255,0,255]]) {
            const y=y8(r,g,b);
            ctx.fillStyle='rgb('+r+','+g+','+b+')';
            ctx.fillText(letter,(b-y)*radius*.93/236-5,(y-r)*radius*.93/201+6);
        }
        ctx.restore();
        for(let i=-255;i<=255;i++) {
            xs[255+i]=4*Math.round(w/2+i*radius*.80/236);
            ys[255+i]=4*w*Math.round(h/2+i*radius*.80/201);
        }
    } else {
        const right=wave?w-40:w;
        for(let k=0;k<=4;k++) {
            const y=(h-14)*k/4+7;
            line(0,y,right,y);
            if(wave)ctx.fillText(String(100-k*25),right+3,y+6);
        }
        for(let k=1;k<6;k++)line(k*right/6,0,k*right/6,h);
        if(wave) {
            for(let i=0;i<256;i++)ys[i]=w*Math.round(7+(1-i/255)*(h-14));
            const width=type==='parade'?768:256;
            for(let i=0;i<width;i++) {
                const x=i*right/width;
                xs[i]=Math.floor(x);
                fractions[i]=Math.round((x-xs[i])*32);
            }
        }
    }
    const image=ctx.getImageData(0,0,w,h);
    return {ctx,type,w,h,image,grid:image.data.slice(),xs,ys,fractions,
        density:wave?new Uint8ClampedArray(w*h):null,
        words:new Uint32Array(image.data.buffer),levels:new Float32Array(256),trace:new Float32Array(3*w)};
}

// Add translucent fills as packed RGBA. Even three coincident fills plus the grid stay below 256.
const fillInk=colors.map(([r,g,b])=>new Uint32Array(Uint8Array.of(.37*r,.37*g,.37*b,0).buffer)[0]);
function drawHistogram({type,w,h,levels,words,trace},data,hist) {
    const first=type==='rgb'?0:3, end=type==='rgb'?3:4;
    let max=1;
    for(let c=first;c<end;c++)for(let i=0;i<256;i++)max=Math.max(max,hist[c][i]);
    for(let c=first;c<end;c++) {
        const ink=fillInk[c];
        for(let i=0;i<256;i++)levels[i]=h-Math.sqrt(hist[c][i]/max)*(h-10);
        for(let x=0;x<w;x++) {
            const u=x*255/(w-1), left=Math.min(254,u|0);
            const y=levels[left]+(levels[left+1]-levels[left])*(u-left);
            trace[(c-first)*w+x]=y;
            for(let i=Math.ceil(y)*w+x;i<words.length;i+=w)words[i]+=ink;
        }
    }
    for(let c=first;c<end;c++) {
        const color=colors[c], r=color[0],g=color[1],b=color[2], offset=(c-first)*w;
        let last=trace[offset];
        for(let x=0;x<w;x++) {
            const y=trace[offset+x], top=Math.min(last,y)-.72, bottom=Math.min(h,Math.max(last,y)+.72);
            for(let row=Math.floor(top);row<bottom;row++) {
                const i=(row*w+x)*4;
                const k=Math.min(1,row+1-top,bottom-row)*.81;
                data[i]+=r*k;data[i+1]+=g*k;data[i+2]+=b*k;
            }
            last=y;
        }
    }
}

function drawVector({xs,ys},data,pixels) {
    for(let i=0;i<pixels.length;i+=4) {
        const r=pixels[i],b=pixels[i+2],y=y8(r,pixels[i+1],b);
        const p=xs[255+b-y]+ys[255+y-r];
        data[p]+=(184-data[p])>>1;
        data[p+1]+=(255-data[p+1])>>1;
        data[p+2]+=(223-data[p+2])>>1;
    }
}

function drawWave({type,w,h,xs,ys,fractions,density},data,pixels) {
    // Accumulate horizontal subpixel coverage before applying the two-pixel vertical footprint.
    density.fill(0);
    const wave=type==='wave', channels=wave?1:3;
    if(wave) {
        for(let i=0;i<pixels.length;i+=4) {
            const x=(i>>2)&255, f=fractions[x];
            const p=xs[x]+ys[y8(pixels[i],pixels[i+1],pixels[i+2])];
            density[p]+=32-f;density[p+1]+=32;density[p+2]+=f;
        }
    } else {
        for(let c=0;c<3;c++)for(let i=c;i<pixels.length;i+=4) {
            const x=c*256+((i>>2)&255), f=fractions[x], p=xs[x]+ys[pixels[i]];
            density[p]+=32-f;density[p+1]+=f;
        }
    }
    const width=(w-40)/channels;
    for(let c=0;c<channels;c++) {
        const color=colors[c],r=wave?28:color[0]*.16,g=wave?48:color[1]*.16,b=wave?41:color[2]*.16;
        for(let y=7;y<h-5;y++) {
            const start=y*w+Math.round(c*width), end=y*w+Math.round((c+1)*width);
            for(let p=start;p<end;p++) {
                const n=density[p]+density[p-w];
                if(!n)continue;
                const i=p*4;
                data[i]+=n*r/32;data[i+1]+=n*g/32;data[i+2]+=n*b/32;
            }
        }
    }
}

function scope(canvas,type,{pixels,hist}) {
    let chart=scopes.get(canvas);
    if(!chart || chart.type!==type || chart.w!==canvas.width || chart.h!==canvas.height) {
        chart=makeScope(canvas,type);
        scopes.set(canvas,chart);
    }
    const data=chart.image.data;
    data.set(chart.grid);
    if(type==='rgb'||type==='hist')drawHistogram(chart,data,hist);
    else if(type==='vector')drawVector(chart,data,pixels);
    else drawWave(chart,data,pixels);
    chart.ctx.putImageData(chart.image,0,0);
}
