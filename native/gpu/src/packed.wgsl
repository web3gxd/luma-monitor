// Tightly packed little-endian RGBA8. SIZE is fixed at pipeline creation.
@group(0) @binding(0) var<storage, read> pixels: array<u32>;

fn source_size() -> vec2u {
    return SIZE;
}

fn sample_rgb(p: vec2u) -> vec3f {
    return unpack4x8unorm(pixels[p.y * SIZE.x + p.x]).rgb;
}
