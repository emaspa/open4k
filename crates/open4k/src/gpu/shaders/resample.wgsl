// General resampler: nearest, bilinear, Catmull-Rom bicubic and Lanczos-3,
// with kernel widening for downscaling and anti-ringing for upscaling.

struct Params {
    out_size: vec2<u32>,
    in_size: vec2<u32>,
    mode: u32,        // 0 nearest, 1 bilinear, 2 bicubic, 3 lanczos3
    anti_ring: u32,
    _pad: vec2<u32>,
};

@group(0) @binding(0) var<uniform> p: Params;
@group(0) @binding(1) var src: texture_2d<f32>;
@group(0) @binding(2) var samp: sampler;
@group(0) @binding(3) var dst: texture_storage_2d<rgba16float, write>;

const PI: f32 = 3.14159265;

fn sinc(x: f32) -> f32 {
    if (abs(x) < 1e-5) { return 1.0; }
    let a = PI * x;
    return sin(a) / a;
}

fn kernel(x: f32) -> f32 {
    let ax = abs(x);
    if (p.mode == 2u) {
        // Catmull-Rom
        if (ax < 1.0) { return 1.5 * ax * ax * ax - 2.5 * ax * ax + 1.0; }
        if (ax < 2.0) { return -0.5 * ax * ax * ax + 2.5 * ax * ax - 4.0 * ax + 2.0; }
        return 0.0;
    }
    if (ax >= 3.0) { return 0.0; }
    return sinc(x) * sinc(x / 3.0);
}

fn ld(c: vec2<i32>) -> vec3<f32> {
    let d = vec2<i32>(p.in_size) - vec2<i32>(1);
    return textureLoad(src, clamp(c, vec2<i32>(0), d), 0).rgb;
}

@compute @workgroup_size(16, 8, 1)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    if (gid.x >= p.out_size.x || gid.y >= p.out_size.y) { return; }
    let uv = (vec2<f32>(gid.xy) + 0.5) / vec2<f32>(p.out_size);
    var col: vec3<f32>;
    if (p.mode == 0u) {
        col = ld(vec2<i32>(floor(uv * vec2<f32>(p.in_size))));
    } else if (p.mode == 1u) {
        col = textureSampleLevel(src, samp, uv, 0.0).rgb;
    } else {
        let scale = vec2<f32>(p.in_size) / vec2<f32>(p.out_size);
        let widen = max(scale, vec2<f32>(1.0));          // >1 when downscaling
        var support = 3.0;
        if (p.mode == 2u) { support = 2.0; }
        let radius = min(ceil(support * widen), vec2<f32>(12.0));
        let pos = uv * vec2<f32>(p.in_size) - 0.5;
        let base = floor(pos);
        var acc = vec3<f32>(0.0);
        var wsum = 0.0;
        var mn = vec3<f32>(1e9);
        var mx = vec3<f32>(-1e9);
        let ry = i32(radius.y);
        let rx = i32(radius.x);
        for (var j = -ry + 1; j <= ry; j++) {
            let dy = (base.y + f32(j) - pos.y) / widen.y;
            let wy = kernel(dy);
            if (wy == 0.0) { continue; }
            for (var i = -rx + 1; i <= rx; i++) {
                let dx = (base.x + f32(i) - pos.x) / widen.x;
                let w = kernel(dx) * wy;
                if (w == 0.0) { continue; }
                let c = ld(vec2<i32>(i32(base.x) + i, i32(base.y) + j));
                acc += c * w;
                wsum += w;
                if (abs(i) <= 1 && abs(j) <= 1 && i >= 0 && j >= 0) {
                    mn = min(mn, c);
                    mx = max(mx, c);
                }
            }
        }
        col = acc / max(wsum, 1e-6);
        if (p.anti_ring == 1u && widen.x <= 1.0 && widen.y <= 1.0) {
            col = clamp(col, mn, mx);
        }
    }
    textureStore(dst, vec2<i32>(gid.xy), vec4<f32>(col, 1.0));
}
