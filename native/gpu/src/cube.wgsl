// Two vec4 uniforms remain shared by the preview, peaking and scopes.
struct CubeSettings {
    low_and_strength: vec4f,
    scale_and_edge: vec4f,
}
@group(1) @binding(0) var imported: texture_3d<f32>;
@group(1) @binding(1) var<uniform> cube: CubeSettings;

fn grade(p: vec2u) -> vec3f {
    let rgb = primary(p);
    let strength = cube.low_and_strength.w;
    if strength == 0.0 { return rgb; }
    let pos = saturate((rgb - cube.low_and_strength.xyz) * cube.scale_and_edge.xyz);
    let edge = cube.scale_and_edge.w;
    let coord = (pos * (edge - 1.0) + 0.5) / edge;
    let color = textureSampleLevel(imported, lut_sampler, coord, 0.0).rgb;
    return saturate(mix(rgb, color, strength));
}
