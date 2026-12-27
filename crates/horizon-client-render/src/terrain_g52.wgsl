
// The RG DS's own terrain path (Mali-G52, one core), appended to terrain.wgsl. The
// general path hands eleven varyings from each vertex and searches the packs' emissive
// layers there; this one hands three and drops what this console never has on (HDR,
// packs' lights). Unlike the settled pipelines it also draws sections that are still
// fading in, so walking does not move the whole scene to the slow shader.
struct G52Out {
    @builtin(position) clip: vec4<f32>,
    // xy: the UV; zw: how far into the environmental and render-distance fog, unclamped,
    // so that it is still linear over the face and exact at each pixel.
    @location(0) uv_fog: vec4<f32>,
    // rgb: tint and light; a: the section's fade-in.
    @location(1) color: vec4<f32>,
    @location(2) @interpolate(flat) layer: u32,
}
@vertex fn vs_g52(
    @location(0) position: vec3<f32>, @location(1) uv: vec2<u32>,
    @location(2) layer: u32, @location(3) color: vec4<f32>, @location(4) light: vec2<u32>,
    @location(5) origin: vec4<f32>) -> G52Out {
    let pos = position + origin.xyz;
    let spherical = length(pos);
    let cylindrical = max(length(pos.xz), abs(pos.y));
    let block = max(f32(light.y), dynamic_block_light(pos));
    var out: G52Out;
    out.clip = globals.view_proj * vec4(pos, 1.0);
    out.uv_fog = vec4(terrain_uv(uv, origin.w),
        (spherical - globals.fog.x) / max(globals.fog.y - globals.fog.x, 1e-4),
        (cylindrical - globals.fog.z) / max(globals.fog.w - globals.fog.z, 1e-4));
    out.color = vec4(color.rgb * sample_lightmap(f32(light.x) / 16.0, block / 16.0).rgb,
        mix(1.0, instance_visibility(origin.w), clamp((spherical - 16.0) / 16.0, 0.0, 1.0)));
    out.layer = layer;
    return out;
}
fn g52_fog(rgb: vec3<f32>, fog: vec2<f32>) -> vec3<f32> {
    let f = clamp(max(fog.x, fog.y), 0.0, 1.0);
    return mix(rgb, globals.fog_color.rgb, f * globals.fog_color.a);
}
fn g52_finish(texel: vec3<f32>, in: G52Out) -> vec4<f32> {
    let color = mix(globals.fog_color.rgb, texel * in.color.rgb, in.color.a);
    return vec4(g52_fog(color, in.uv_fog.zw), 1.0);
}
@fragment fn fs_g52_opaque(in: G52Out) -> @location(0) vec4<f32> {
    return g52_finish(sprite(in.uv_fog.xy, in.layer & 0x7fffu).rgb, in);
}
@fragment fn fs_g52_cutout(in: G52Out) -> @location(0) vec4<f32> {
    let texel = sprite(in.uv_fog.xy, stalk_layer(in.layer, in.uv_fog.y));
    if texel.a < 0.5 && (in.layer & 0x8000u) == 0u { discard; }
    return g52_finish(texel.rgb * stalk_shade(in.layer, in.uv_fog.y), in);
}
@fragment fn fs_g52_translucent(in: G52Out) -> @location(0) vec4<f32> {
    let texel = sprite(in.uv_fog.xy, in.layer & 0x7fffu);
    let color = mix(globals.fog_color * vec4(1.0, 1.0, 1.0, texel.a),
        texel * vec4(in.color.rgb, 1.0), in.color.a);
    if color.a < 0.01 { discard; }
    return vec4(g52_fog(color.rgb, in.uv_fog.zw), color.a);
}
