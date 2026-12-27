// The clouds of `clouds::Mesh::prepare_with(.., true)`: large quads of one plain colour, faded
// by the distance of each pixel (entity.wgsl works its fog out at the corners).
struct Globals {
    view_proj: mat4x4<f32>,
    fog_color: vec4<f32>,
    fog: vec4<f32>,
    sky_color: vec4<f32>,
    misc: vec4<f32>,
    inverse_view: mat4x4<f32>,
    sunrise: vec4<f32>,
    sun: vec4<f32>,
    // x: sky fog end, y: cloud fog end
    fog_ends: vec4<f32>,
}
struct CloudInfo {
    offset: vec4<f32>,
    colors: array<vec4<f32>, 4>,
}
@group(0) @binding(0) var<uniform> globals: Globals;
@group(1) @binding(0) var<uniform> cloud: CloudInfo;
struct Out {
    // The colour pass draws on the depths of the depth pass.
    @builtin(position) @invariant clip: vec4<f32>,
    @location(0) position: vec3<f32>,
    @location(1) @interpolate(flat) color: vec4<f32>,
}
@vertex fn vs_cloud(@location(0) position: vec3<f32>, @location(4) light: vec4<u32>) -> Out {
    var out: Out;
    out.position = position + cloud.offset.xyz;
    out.clip = globals.view_proj * vec4(out.position, 1.0);
    out.color = cloud.colors[light.x];
    return out;
}
// Only the nearest cloud of a pixel is blended, whatever order the quads come in.
@fragment fn fs_depth() -> @location(0) vec4<f32> {
    return vec4(0.0);
}
// clouds.fsh: alpha fades out towards the cloud fog end.
@fragment fn fs_cloud(in: Out) -> @location(0) vec4<f32> {
    let fog = clamp(length(in.position) / globals.fog_ends.y, 0.0, 1.0);
    return vec4(in.color.rgb, in.color.a * (1.0 - fog));
}
