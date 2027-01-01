struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) rgba: vec4<f32>,
    @location(2) @interpolate(flat) material: u32,
}

@group(0) @binding(0) var skin: texture_2d<f32>;
@group(0) @binding(1) var cape: texture_2d<f32>;

struct Pose {
    joints: array<mat4x4<f32>, 18>,
    tint: vec4<f32>,
    projection: vec4<f32>,
}

@group(0) @binding(2) var<uniform> pose: Pose;

@vertex
fn vertex_main(
    @builtin(vertex_index) index: u32,
    @location(0) a: vec3<f32>,
    @location(1) b: vec3<f32>,
    @location(2) c: vec3<f32>,
    @location(3) d: vec3<f32>,
    @location(4) joints: vec4<u32>,
    @location(5) uv: vec4<f32>,
    @location(6) color: vec4<f32>,
    @location(7) material: u32,
    @location(8) double_sided: u32,
) -> VertexOutput {
    let p0 = (pose.joints[joints.x] * vec4(a, 1.0)).xyz;
    let p1 = (pose.joints[joints.y] * vec4(b, 1.0)).xyz;
    let p2 = (pose.joints[joints.z] * vec4(c, 1.0)).xyz;
    let p3 = (pose.joints[joints.w] * vec4(d, 1.0)).xyz;
    let normal = normalize(cross(p3 - p0, p1 - p0));
    let facing = dot(normal, -p0);
    if double_sided == 0u && facing <= 0.0 {
        return VertexOutput(vec4(0.0, 0.0, -1.0, 1.0), vec2(0.0), vec4(0.0), material);
    }
    let light = normalize(vec3(0.42, 0.72, 0.55));
    let intensity = max(0.0, dot(select(normal, -normal, facing < 0.0), light));
    let shade = 0.64 + intensity * 0.42;
    let corner = array(0u, 1u, 2u, 0u, 2u, 3u)[index];
    let point = array(p0, p1, p2, p3)[corner];
    let texel = array(uv.xy, uv.zy, uv.zw, uv.xw)[corner];
    let depth = max(-point.z, 0.2);
    let position = vec4(point.xy * pose.projection.xy, depth - 0.2, depth);
    let rgba = color * pose.tint * vec4(shade, shade, shade, 1.0);
    return VertexOutput(position, texel, rgba, material);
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
