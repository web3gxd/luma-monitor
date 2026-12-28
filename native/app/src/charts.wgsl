// RGBY bins + graph maxima + small readout. Two optional density planes.
// Keys: 0 RGB, 1 luma, 2 vectorscope, 3 luma waveform, 4 parade, 5 off.
@group(0) @binding(0) var<storage, read> survey: array<u32>;
@group(0) @binding(1) var<storage, read_write> bins: array<atomic<u32>>;
@group(0) @binding(2) var<uniform> options: vec4u;
@group(0) @binding(3) var chart: texture_storage_2d<rgba8unorm, write>;
// Graph rendering starts after collection. A read-only view lets the driver
// cache bin values and avoids atomics for millions of repeated lookups.
@group(0) @binding(4) var<storage, read> counts: array<u32>;
const plane = 520u * 210u;
const header = 1028u;
const ink = array<vec3f,4>(
    vec3f(255,93,112),vec3f(100,237,155),vec3f(98,155,255),vec3f(198,212,216)
);
fn trace(base:u32, x:u32, y:u32, width:u32){
    let u=x*480u;
    let left=u/width;
    let f=((u%width)*32u+width/2u)/width;
    let at=base+(7u+((255u-y)*196u+127u)/255u)*520u+left;
    if width==256u {
        atomicAdd(&bins[at],32u-f);
        atomicAdd(&bins[at+1u],32u);
        atomicAdd(&bins[at+2u],f);
    }else{
        atomicAdd(&bins[at],32u-f);
        atomicAdd(&bins[at+1u],f);
    }
}
fn record(mode:u32, base:u32, x:u32, rgb:vec3u, y:u32){
    if mode==2u {
        let c=vec2f(f32(rgb.b)-f32(y),f32(y)-f32(rgb.r));
        let p=vec2u(round(vec2f(260.,105.)+c*75.6/vec2f(236.,201.)));
        atomicAdd(&bins[base+p.y*520u+p.x],1u);
    }else if mode==3u {
        trace(base,x,y,256u);
    }else if mode==4u {
        trace(base,x,rgb.r,768u);trace(base,x+256u,rgb.g,768u);trace(base,x+512u,rgb.b,768u);
    }
}
@compute @workgroup_size(16,8)
fn collect(@builtin(global_invocation_id) id:vec3u){
    let rgba=survey[id.x+id.y*256u];
    let rgb=vec3u(rgba,rgba>>8u,rgba>>16u)&vec3u(255u);
    let y=(13933u*rgb.r+46871u*rgb.g+4732u*rgb.b+32768u)>>16u;
    if options.x==0u || options.y==0u {
        let red=atomicAdd(&bins[rgb.r],1u);
        let green=atomicAdd(&bins[256u+rgb.g],1u);
        let blue=atomicAdd(&bins[512u+rgb.b],1u);
        atomicMax(&bins[1024u],max(red,max(green,blue))+1u);
    }
    if options.x==1u || options.y==1u {
        let level=atomicAdd(&bins[768u+y],1u);
        atomicMax(&bins[1025u],level+1u);
    }
    if y*100u<=options.z*255u { atomicAdd(&bins[1026u],1u); }
    if y*100u>=options.w*255u { atomicAdd(&bins[1027u],1u); }
    record(options.x,header,id.x,rgb,y);
    record(options.y,header+plane,id.x,rgb,y);
}
fn value(i:u32)->f32{return f32(counts[i]);}
fn boundary(channel:u32,x:f32,peak:f32)->f32{
    let u=x*(255./519.);
    let i=channel*256u+min(u32(u),254u);
    let a=sqrt(value(i)/peak);
    let b=sqrt(value(i+1u)/peak);
    return 210.-200.*mix(a,b,u-f32(min(u32(u),254u)));
}
// The eight rows in a tile share both ends of each trace segment.
var<workgroup> heights:array<vec4f,17>;
@compute @workgroup_size(16,8)
fn graph(@builtin(global_invocation_id) id:vec3u,
         @builtin(workgroup_id) group:vec3u,
         @builtin(local_invocation_index) lane:u32) {
    let mode=options[group.z];
    if mode<2u {
        if lane<17u {
            let at=clamp(f32(group.x*16u+lane)-1.,0.,519.);
            let peak=max(1.,value(1024u+mode));
            if mode==1u {
                heights[lane]=vec4f(boundary(3u,at,peak));
            }else{
                heights[lane]=vec4f(boundary(0u,at,peak),boundary(1u,at,peak),boundary(2u,at,peak),0.);
            }
        }
        workgroupBarrier();
    }
    if id.x>=520u || id.y>=210u {return;}
    let base=header+id.z*plane;
    let p=base+id.x+id.y*520u;
    let x=f32(id.x);
    let y=f32(id.y);
    var c=vec3f(12.,14.,16.);
    if mode==2u {
        let d=abs(vec2f(x,y)-vec2f(260.,105.));
        let r=length(d);
        if r<=95. && (min(d.x,d.y)<0.6 || abs(r-round(r/23.625)*23.625)<0.62) {c+=vec3f(33.);}
        c=mix(c,vec3f(184.,255.,223.),1.-exp2(-value(p)));
    }else{
        let width=select(520.,480.,mode>=3u);
        let grid_y=abs(y-7.-round((y-7.)/49.)*49.);
        let grid_x=abs(x-round(x*6./width)*width/6.);
        if x<width && (grid_x<0.7 || grid_y<0.7) {c+=vec3f(29.,32.,34.);}
        if mode<2u {
            let first=select(0u,3u,mode==1u);
            for(var k=first;k<select(3u,4u,mode==1u);k++){
                let h=heights[(id.x&15u)+1u][k];
                let last=heights[id.x&15u][k];
                let lo=min(h,last)-.72;
                let hi=max(h,last)+.72;
                let alpha=clamp(min(y+1.-lo,hi-y),0.,1.);
                c+=ink[k]*(select(0.,.37,y>=h)+alpha*.81);
            }
        }else if id.x<480u && id.y>=7u && id.y<205u {
            let a=(min(255.,value(p))+min(255.,value(p-520u)))/32.;
            let color=select(ink[id.x/160u]*.16,vec3f(28.,48.,41.),mode==3u);
            c+=color*a;
        }
    }
    textureStore(chart,vec2u(id.x,id.y+210u*id.z),vec4f(c/255.,1.));
}
