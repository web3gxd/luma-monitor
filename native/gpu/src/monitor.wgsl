// First 32 bytes match reference::Settings. Source, Resolve and target use code
// values throughout, with no sRGB hardware transfer function.
struct Settings {
    profile: u32,
    sensitivity: u32,
    peak_color: u32,
    false_color: u32,
    zebra: u32,
    white: u32,
    black: u32,
    flip: u32,
    crop: vec4u,
    composite: vec4u,
}

@group(0) @binding(1) var lut: texture_3d<f32>;
@group(0) @binding(2) var lut_sampler: sampler;
@group(0) @binding(3) var<uniform> s: Settings;

@vertex
fn vs_main(@builtin(vertex_index) n: u32) -> @builtin(position) vec4f {
    let uv = vec2f(f32((n << 1u) & 2u), f32(n & 2u));
    return vec4f(uv * 2.0 - 1.0, 0.0, 1.0);
}

fn primary(p: vec2u) -> vec3f {
    let rgb = sample_rgb(p);
    if s.profile == 0u {
        return rgb;
    }
    if s.profile == 3u {
        let coord = (rgb * 32.0 + 0.5) / 33.0;
        return saturate(textureSampleLevel(lut, lut_sampler, coord, 0.0).rgb);
    }
    let pivot = vec3f(0.335);
    var contrast = (rgb - pivot) * 1.3 + pivot;
    if s.profile == 1u {
        let low = rgb <= pivot;
        let scale = select(1.0 - pivot, pivot, low);
        let t = scale * pow(select(1.0 - rgb, rgb, low) / scale, vec3f(1.3));
        contrast = select(1.0 - t, t, low);
    }
    let y = dot(contrast, vec3f(0.2126, 0.7152, 0.0722));
    return saturate(mix(vec3f(y), contrast, 1.22));
}

// Match the original RGBA8 intermediate without a second full-frame render.
// Peaking needs fractional luma, while exposure tools use rounded luma codes.
fn luma(rgb: vec3f) -> f32 {
    return dot(round(rgb * 255.0), vec3f(13933.0, 46871.0, 4732.0)) / 65536.0;
}

fn palette(code: u32) -> vec3f {
    if code < 8u { return vec3f(124, 40, 175); }
    if code < 26u { return vec3f(36, 94, 226); }
    if code >= 249u { return vec3f(220, 37, 52); }
    if code >= 230u { return vec3f(213, 196, 52); }
    if code >= 145u && code <= 164u { return vec3f(210, 133, 146); }
    if code >= 102u && code <= 118u { return vec3f(49, 155, 101); }
    return vec3f(f32(code));
}

@fragment
fn fs_main(@builtin(position) pos: vec4f) -> @location(0) vec4f {
    let size = source_size();
    let screen = vec2u(pos.xy);
    var p = vec2u(select(screen.x, size.x - 1u - screen.x, s.flip != 0u), screen.y);
    if s.crop.z != 0u {
        let span = vec2f(size);
        let point = vec2f(s.crop.xy) * span + (vec2f(p) + 0.5 - span * 0.5) * f32(s.crop.z);
        p = vec2u(clamp(point / 65536.0,vec2f(0.0),span - 1.0));
    }
    let src = grade(p);
    // Explicit rounding keeps RGBA8 output identical to the compute histogram.
    // UNORM store conversion alone can round half codes differently on Intel Arc.
    let displayed = round(src * 255.0) / 255.0;
    var matte = 1.0;
    if s.composite.x > 0u {
        matte = saturate((displayed.g - max(displayed.r,displayed.b) - f32(s.composite.x)/100.0)*12.0);
    }
    if s.sensitivity == 0u && s.false_color == 0u && s.white > 100u &&
       s.black > 100u && s.zebra > 100u {
        return vec4f(displayed, matte);
    }
    let y = luma(src);
    let code = u32(y + 0.5);
    if s.black <= 100u && code * 100u <= s.black * 255u {
        return vec4f(vec3f(20, 79, 255) / 255.0, matte);
    }
    if s.white <= 100u && code * 100u >= s.white * 255u {
        return vec4f(vec3f(255, 18, 26) / 255.0, matte);
    }
    if s.sensitivity != 0u {
        let last = size - vec2u(1);
        let dx = abs(y - luma(grade(min(p + vec2u(1, 0), last))));
        let dy = abs(y - luma(grade(min(p + vec2u(0, 1), last))));
        if dx + dy > 105.0 - f32(min(s.sensitivity, 100u)) {
            var tint = vec3f(86, 255, 86);
            if s.peak_color == 0u { tint = vec3f(255, 45, 46); }
            if s.peak_color == 2u { tint = vec3f(23, 216, 255); }
            return vec4f(tint / 255.0, matte);
        }
    }
    // WebGL's fragment coordinates run from the bottom left.
    if s.zebra <= 100u && code * 100u >= s.zebra * 255u &&
       ((screen.x + size.y - screen.y) & 15u) < 7u {
        return vec4f(0.06, 0.06, 0.06, matte);
    }
    if s.false_color != 0u {
        return vec4f(palette(code) / 255.0, matte);
    }
    return vec4f(displayed, matte);
}
