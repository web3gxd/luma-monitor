// Same 520×210 grid and two-row footprint as drawWave in web/image.js.
@group(0) @binding(0) var<storage, read> bins: array<u32>;
@group(0) @binding(1) var grid: texture_2d<f32>;
@group(0) @binding(2) var chart: texture_storage_2d<rgba8unorm, write>;

@compute @workgroup_size(8, 8)
fn paint(@builtin(global_invocation_id) id: vec3u) {
    if id.x >= 520u || id.y >= 210u { return; }
    var color = round(textureLoad(grid, id.xy, 0).rgb * 255.0);
    if id.x < 480u && id.y >= 7u && id.y < 205u {
        let p = 1024u + id.y * 520u + id.x;
        let n = min(255u, bins[p]) + min(255u, bins[p - 520u]);
        color += vec3f(28.0, 48.0, 41.0) * (f32(n) / 32.0);
    }
    textureStore(chart, id.xy, vec4f(round(color) / 255.0, 1.0));
}
