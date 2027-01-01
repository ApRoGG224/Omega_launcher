struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) rgba: vec4<f32>,
    @location(2) @interpolate(flat) material: u32,
}

@group(0) @binding(0) var skin: texture_2d<f32>;
@group(0) @binding(1) var cape: texture_2d<f32>;

@vertex
fn vertex_main(
    @location(0) position: vec4<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) rgba: vec4<f32>,
    @location(3) material: u32,
) -> VertexOutput {
    return VertexOutput(position, uv, rgba, material);
}

fn nearest_texel(tex: texture_2d<f32>, uv: vec2<f32>) -> vec4<f32> {
    let last = vec2<i32>(textureDimensions(tex)) - vec2<i32>(1);
    let pos = clamp(vec2<i32>(floor(uv)), vec2<i32>(0), last);
    return textureLoad(tex, pos, 0);
}

@fragment
fn fragment_main(in: VertexOutput) -> @location(0) vec4<f32> {
    var rgba = in.rgba;
    if in.material == 0u {
        rgba *= nearest_texel(skin, in.uv);
    } else if in.material == 1u {
        rgba *= nearest_texel(cape, in.uv);
    }
    if rgba.a < 24.0 / 255.0 {
        discard;
    }
    return rgba;
}
