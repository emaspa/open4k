// Motion-compensated frame synthesis at phase t in (0, 1).
//
// `vt` is the bilateral field at time t (displacement frame0 → frame1 of the
// content at each output position). F01 / F10 decide which side is visible:
// content being covered is only valid in frame0, revealed content only in
// frame1. Where neither side is trustworthy the nearest real frame is used.

struct Params {
    out_size: vec2<u32>,
    grid: vec2<u32>,
    level_size: vec2<f32>,
    t: f32,
    stride: f32,
    tau: f32,
    cost_tau: f32,
    debug: u32,
    _pad: u32,
};

@group(0) @binding(0) var<uniform> p: Params;
@group(0) @binding(1) var img0: texture_2d<f32>;
@group(0) @binding(2) var img1: texture_2d<f32>;
@group(0) @binding(3) var flow01: texture_2d<f32>;
@group(0) @binding(4) var flow10: texture_2d<f32>;
@group(0) @binding(5) var samp: sampler;
@group(0) @binding(6) var dst: texture_storage_2d<rgba16float, write>;
@group(0) @binding(7) var vt_field: texture_2d<f32>;

// Field value at motion-level pixel position px.
fn field(f: texture_2d<f32>, px: vec2<f32>) -> vec4<f32> {
    let cell = (px - 0.5 * p.stride) / p.stride;
    let uv = (cell + 0.5) / vec2<f32>(p.grid);
    return textureSampleLevel(f, samp, uv, 0.0);
}

fn load_field(f: texture_2d<f32>, c: vec2<i32>) -> vec2<f32> {
    return textureLoad(f, clamp(c, vec2<i32>(0), vec2<i32>(p.grid) - vec2<i32>(1)), 0).xy;
}

fn hsv2rgb(h: f32, s: f32, v: f32) -> vec3<f32> {
    let k = vec3<f32>(1.0, 2.0 / 3.0, 1.0 / 3.0);
    let q = abs(fract(vec3<f32>(h) + k) * 6.0 - 3.0);
    return v * mix(vec3<f32>(1.0), clamp(q - 1.0, vec3<f32>(0.0), vec3<f32>(1.0)), s);
}

@compute @workgroup_size(16, 8, 1)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    if (gid.x >= p.out_size.x || gid.y >= p.out_size.y) { return; }
    let uv = (vec2<f32>(gid.xy) + 0.5) / vec2<f32>(p.out_size);
    let px = uv * p.level_size;
    let t = p.t;
    let vt = field(vt_field, px);
    let v = vt.xy;

    if (p.debug == 1u) {
        let mag = length(v);
        let ang = atan2(v.y, v.x) / 6.2831853 + 0.5;
        let c = hsv2rgb(ang, clamp(mag / 16.0, 0.0, 1.0), 1.0);
        let base = textureSampleLevel(img0, samp, uv, 0.0).rgb;
        textureStore(dst, vec2<i32>(gid.xy), vec4<f32>(mix(base, c, 0.6), 1.0));
        return;
    }

    // Per-pixel vector selection: the four surrounding block vectors plus
    // the smooth (bilinear) one. Picking per pixel keeps object boundaries
    // sharp instead of smearing between foreground and background motion.
    let cellf = (px - 0.5 * p.stride) / p.stride;
    let c00 = vec2<i32>(floor(cellf));
    var cands: array<vec2<f32>, 5>;
    cands[0] = v;
    cands[1] = load_field(vt_field, c00);
    cands[2] = load_field(vt_field, c00 + vec2<i32>(1, 0));
    cands[3] = load_field(vt_field, c00 + vec2<i32>(0, 1));
    cands[4] = load_field(vt_field, c00 + vec2<i32>(1, 1));

    var best_err = 1e9;
    var col = vec3<f32>(0.0);
    var conf = 0.0;
    for (var k = 0; k < 5; k++) {
        let cv = cands[k];
        let p0 = px - t * cv;
        let p1 = px + (1.0 - t) * cv;
        let c0 = textureSampleLevel(img0, samp, p0 / p.level_size, 0.0).rgb;
        let c1 = textureSampleLevel(img1, samp, p1 / p.level_size, 0.0).rgb;
        // Does the content at p0 in frame0 really move by cv? (else it's covered / revealed)
        let e0 = length(field(flow01, p0).xy - cv);
        let e1 = length(-field(flow10, p1).xy - cv);
        let k0 = 1.0 / (1.0 + (e0 / p.tau) * (e0 / p.tau));
        let k1 = 1.0 / (1.0 + (e1 / p.tau) * (e1 / p.tau));
        let in0 = select(0.05, 1.0, all(p0 >= vec2<f32>(0.0)) && all(p0 <= p.level_size));
        let in1 = select(0.05, 1.0, all(p1 >= vec2<f32>(0.0)) && all(p1 <= p.level_size));
        let vis0 = k0 * in0;
        let vis1 = k1 * in1;
        let diff = dot(abs(c0 - c1), vec3<f32>(0.3333));
        // Both visible: colours must agree. One visible: trust that side.
        let err_both = diff + (2.0 - vis0 - vis1) * 0.25;
        let err_one = min(1.0 - vis0, 1.0 - vis1) * 0.6 + 0.04;
        var err = min(err_both, err_one);
        if (k == 0) { err -= 0.01; } // prefer the smooth field when equivalent
        if (err < best_err) {
            best_err = err;
            let w0 = (1.0 - t) * (vis0 + 0.02);
            let w1 = t * (vis1 + 0.02);
            col = (c0 * w0 + c1 * w1) / (w0 + w1);
            let match_conf = 1.0 / (1.0 + diff / p.cost_tau);
            conf = clamp(max(vis0, vis1) * mix(1.0, match_conf, min(vis0, vis1)) * 1.6, 0.0, 1.0);
        }
    }

    let nearest = select(
        textureSampleLevel(img1, samp, uv, 0.0).rgb,
        textureSampleLevel(img0, samp, uv, 0.0).rgb,
        t < 0.5,
    );
    col = mix(nearest, col, conf);
    textureStore(dst, vec2<i32>(gid.xy), vec4<f32>(col, 1.0));
}
