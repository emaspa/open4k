// Luma extraction / 2x pyramid reduction for motion estimation.
// `downsample_rgb`: RGB source → luma at an arbitrary smaller size (box filter).
// `reduce`: luma level N → level N+1 (2x2 average via one bilinear tap).

struct Params {
    out_size: vec2<u32>,
    taps: u32,          // box taps per axis for downsample_rgb
    _pad: u32,
};

@group(0) @binding(0) var<uniform> p: Params;
@group(0) @binding(1) var src: texture_2d<f32>;
@group(0) @binding(2) var samp: sampler;
@group(0) @binding(3) var dst: texture_storage_2d<rgba16float, write>;

@compute @workgroup_size(16, 8, 1)
fn downsample_rgb(@builtin(global_invocation_id) gid: vec3<u32>) {
    if (gid.x >= p.out_size.x || gid.y >= p.out_size.y) { return; }
    let inv = 1.0 / vec2<f32>(p.out_size);
    let n = max(p.taps, 1u);
    var acc = 0.0;
    for (var j = 0u; j < n; j++) {
        for (var i = 0u; i < n; i++) {
            let sub = (vec2<f32>(f32(i), f32(j)) + 0.5) / f32(n);
            let uv = (vec2<f32>(gid.xy) + sub) * inv;
            let c = textureSampleLevel(src, samp, uv, 0.0).rgb;
            acc += dot(c, vec3<f32>(0.2126, 0.7152, 0.0722));
        }
    }
    let l = acc / f32(n * n);
    textureStore(dst, vec2<i32>(gid.xy), vec4<f32>(l, 0.0, 0.0, 1.0));
}

@compute @workgroup_size(16, 8, 1)
fn reduce(@builtin(global_invocation_id) gid: vec3<u32>) {
    if (gid.x >= p.out_size.x || gid.y >= p.out_size.y) { return; }
    let uv = (vec2<f32>(gid.xy) + 0.5) / vec2<f32>(p.out_size);
    let l = textureSampleLevel(src, samp, uv, 0.0).r;
    textureStore(dst, vec2<i32>(gid.xy), vec4<f32>(l, 0.0, 0.0, 1.0));
}
