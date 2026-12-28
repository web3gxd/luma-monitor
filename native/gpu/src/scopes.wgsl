// Appended to monitor.wgsl. Sample the full graded source before screen assists.
// The histogram-only binding exposes precisely the first 1024 words.
@group(0) @binding(4) var<storage, read_write> bins: array<atomic<u32>>;

@compute @workgroup_size(16, 8)
fn cs_main(@builtin(global_invocation_id) id: vec3u) {
    let p = ((id.xy * 2u + vec2u(1)) * source_size()) / vec2u(512, 288);
    let rgb = vec3u(round(grade(p) * 255.0));
    // Mobile overlay requests only graded RGBA samples, never the full texture.
    if arrayLength(&bins) == 36864u {
        atomicStore(&bins[id.y * 256u + id.x], rgb.x | (rgb.y << 8u) | (rgb.z << 16u) | 0xff000000u);
        return;
    }
    let y = (13933u * rgb.r + 46871u * rgb.g + 4732u * rgb.b + 32768u) >> 16u;
    atomicAdd(&bins[rgb.r], 1u);
    atomicAdd(&bins[256u + rgb.g], 1u);
    atomicAdd(&bins[512u + rgb.b], 1u);
    atomicAdd(&bins[768u + y], 1u);
    if arrayLength(&bins) == 1024u {
        return;
    }

    // Chart 520x210. Keep 40 columns for labels and a 7-row vertical inset.
    // Horizontal coverage uses 32 substeps as in web/image.js::drawWave.
    let scaled = id.x * 480u;
    let column = scaled / 256u;
    let f = ((scaled % 256u) * 32u + 128u) / 256u;
    let row = 7u + ((255u - y) * 196u + 127u) / 255u;
    let base = 1024u + row * 520u + column;
    atomicAdd(&bins[base], 32u - f);
    atomicAdd(&bins[base + 1u], 32u);
    atomicAdd(&bins[base + 2u], f);
}
