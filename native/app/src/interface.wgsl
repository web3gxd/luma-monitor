// UI colors, camera, media and the display are all in SDR code values.
// No implicit sRGB conversion, no surface readback or per-frame atlas raster.
struct Display {
    extent: vec2f,
    photo_clip: f32, // 0..5 in percent. Negative disables blinking.
    key: f32,
    opacity: f32,
    backdrop: f32,
    pad: vec2f,
}
@group(0) @binding(0) var<uniform> display: Display;
@group(0) @binding(1) var linear_filter: sampler;
@group(0) @binding(2) var reference: texture_2d<f32>;
@group(1) @binding(0) var tile: texture_2d<f32>;
struct VertexOut {
    @builtin(position) pos: vec4f,
    @location(0) uv: vec2f,
    @location(1) color: vec4f,
    @location(2) @interpolate(flat) feed: u32,
}
@vertex fn vertex(@location(0) p:vec2f, @location(1) uv:vec2f, @location(2) color:vec4f, @builtin(instance_index) feed:u32) -> VertexOut{
    let ndc=p/display.extent*vec2f(2.,-2.)+vec2f(-1.,1.);
    return VertexOut(vec4f(ndc,0.,1.),uv,color,feed);
}
// Normal viewfinder: just bilinear scale. The source alpha is reserved for
// the optional key and must not affect transparency on this path.
@fragment fn solid(v:VertexOut)->@location(0) vec4f{
    return vec4f(textureSampleLevel(tile,linear_filter,v.uv,0.).rgb,1.);
}
@fragment fn pixel(v:VertexOut)->@location(0) vec4f{
    let src=textureSampleLevel(tile,linear_filter,v.uv,0.);
    if v.feed==0u {return src*v.color;}
    if display.photo_clip>=0. {
        let dim=textureDimensions(tile);
        let at=min(vec2u(saturate(v.uv)*vec2f(dim)),dim-1u);
        let sample=round(textureLoad(tile,at,0).rgb*255.);
        let y=dot(sample,vec3f(.2126,.7152,.0722));
        if y>=254.999-display.photo_clip*2.55{return vec4f(1.,.10588,.14118,1.);}
        if y<=display.photo_clip*2.55{return vec4f(0.,.35686,1.,1.);}
    }
    if display.key>=0.{
        // The monitor pass computed this matte on graded pixels, before peaking.
        let alpha=src.a;
        var bg=vec3f(.03);
        if display.backdrop>0.{bg=textureSampleLevel(reference,linear_filter,v.uv,0.).rgb;}
        return vec4f(mix(src.rgb,bg,alpha),1.);
    }
    if display.opacity>0. {
        let bg=textureSampleLevel(reference,linear_filter,v.uv,0.).rgb;
        return vec4f(mix(src.rgb,bg,display.opacity),1.);
    }
    return vec4f(src.rgb,1.);
}
