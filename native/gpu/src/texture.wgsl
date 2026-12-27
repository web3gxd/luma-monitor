@group(0) @binding(0) var frame: texture_2d<f32>;

fn source_size() -> vec2u {
    return textureDimensions(frame);
}

fn sample_rgb(p: vec2u) -> vec3f {
    return textureLoad(frame, p, 0).rgb;
}
