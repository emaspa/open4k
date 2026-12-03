// Dense motion vectors for DLSS / FSR 3, from the block motion field.
//
// The input field is the backward field (newest frame → older frame) at
// motion-level resolution, one vector per block. Upscalers and frame
// generators want one vector per source pixel, in source pixels, pointing
// from the pixel in the current frame to where it was in the previous frame.
//
// Each pixel picks the best of the smooth (bilinear) vector and the four
// surrounding block vectors by comparing a 3×3 patch of the current frame
// with the previous frame at the displaced position, which keeps object
// edges sharp instead of blending foreground and background motion.

struct Params {
    size: vec2<u32>,
    grid: vec2<u32>,
    level_size: vec2<f32>,
    stride: f32,
    _pad: f32,
};

@group(0) @binding(0) var<uniform> p: Params;
@group(0) @binding(1) var cur: texture_2d<f32>;
@group(0) @binding(2) var prev: texture_2d<f32>;
@group(0) @binding(3) var flow: texture_2d<f32>;
@group(0) @binding(4) var samp: sampler;
@group(0) @binding(5) var dst: texture_storage_2d<rg32float, write>;

fn field(px: vec2<f32>) -> vec2<f32> {
    let cell = (px - 0.5 * p.stride) / p.stride;
    let uv = (cell + 0.5) / vec2<f32>(p.grid);
    return textureSampleLevel(flow, samp, uv, 0.0).xy;
}

fn load_field(c: vec2<i32>) -> vec2<f32> {
    return textureLoad(flow, clamp(c, vec2<i32>(0), vec2<i32>(p.grid) - vec2<i32>(1)), 0).xy;
}

@compute @workgroup_size(16, 8, 1)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    if (gid.x >= p.size.x || gid.y >= p.size.y) { return; }
    let size = vec2<f32>(p.size);
    let uv = (vec2<f32>(gid.xy) + 0.5) / size;
    let px = uv * p.level_size;
    let cellf = (px - 0.5 * p.stride) / p.stride;
    let c00 = vec2<i32>(floor(cellf));

    var cands: array<vec2<f32>, 5>;
    cands[0] = field(px);
    cands[1] = load_field(c00);
    cands[2] = load_field(c00 + vec2<i32>(1, 0));
    cands[3] = load_field(c00 + vec2<i32>(0, 1));
    cands[4] = load_field(c00 + vec2<i32>(1, 1));

    let texel = 1.0 / size;
    var best = cands[0];
    var best_err = 1e9;
    for (var k = 0; k < 5; k++) {
        let v_uv = cands[k] / p.level_size;
        var err = 0.0;
        for (var j = -1; j <= 1; j++) {
            for (var i = -1; i <= 1; i++) {
                let o = vec2<f32>(f32(i), f32(j)) * texel * 2.0;
                let a = textureSampleLevel(cur, samp, uv + o, 0.0).rgb;
                let b = textureSampleLevel(prev, samp, uv + v_uv + o, 0.0).rgb;
                err += dot(abs(a - b), vec3<f32>(0.3333));
            }
        }
        if (k == 0) { err -= 0.02; } // prefer the smooth field when equivalent
        if (err < best_err) {
            best_err = err;
            best = cands[k];
        }
    }
    let mv = best * (size / p.level_size);
    textureStore(dst, vec2<i32>(gid.xy), vec4<f32>(mv, 0.0, 0.0));
}
