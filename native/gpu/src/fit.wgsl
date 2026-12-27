// Fit the graded, annotated frame after the pixel-sized focus and exposure tests.
struct Vertex {
    @builtin(position) position: vec4f,
    @location(0) uv: vec2f,
}
@group(0) @binding(0) var frame: texture_2d<f32>;
@group(0) @binding(1) var linear_filter: sampler;

@vertex
fn vertex(@builtin(vertex_index) n: u32) -> Vertex {
    let v = vec2f(f32(n & 2u), f32((n << 1u) & 2u));
    return Vertex(vec4f(v * 2.0 - 1.0, 0.0, 1.0), vec2f(v.x, 1.0 - v.y));
}

@fragment
fn pixel(v: Vertex) -> @location(0) vec4f {
    return textureSampleLevel(frame, linear_filter, v.uv, 0.0);
}
