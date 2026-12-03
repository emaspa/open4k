// Planar/packed YUV or RGB → gamma-encoded RGB (rgba16float), with colour
// adjustments and optional HDR (PQ/HLG) → SDR tone mapping.

struct Params {
    size: vec2<u32>,      // output (luma) size in pixels
    format: u32,          // 0 NV12, 1 YUY2, 2 UYVY, 3 I420, 4 P010, 5 RGBA, 6 BGRA
    matrix: u32,          // 0 BT.601, 1 BT.709, 2 BT.2020
    full_range: u32,
    transfer: u32,        // 0 SDR, 1 PQ, 2 HLG
    tonemap: u32,         // 1 = map HDR to SDR
    _pad0: u32,
    adjust: vec4<f32>,    // brightness, contrast, saturation, gamma
    hdr: vec4<f32>,       // source peak nits, SDR reference white nits, unused, unused
};

@group(0) @binding(0) var<uniform> p: Params;
@group(0) @binding(1) var plane0: texture_2d<f32>;
@group(0) @binding(2) var plane1: texture_2d<f32>;
@group(0) @binding(3) var plane2: texture_2d<f32>;
@group(0) @binding(4) var out_rgb: texture_storage_2d<rgba16float, write>;

fn load(t: texture_2d<f32>, c: vec2<i32>) -> vec4<f32> {
    let d = vec2<i32>(textureDimensions(t)) - vec2<i32>(1);
    return textureLoad(t, clamp(c, vec2<i32>(0), d), 0);
}

// Bilinear 4:2:0 chroma at luma pixel `xy` (centre-sited approximation).
fn chroma420(t: texture_2d<f32>, xy: vec2<i32>) -> vec4<f32> {
    let pos = (vec2<f32>(xy) + 0.5) * 0.5 - 0.5;
    let base = vec2<i32>(floor(pos));
    let f = pos - floor(pos);
    let a = load(t, base);
    let b = load(t, base + vec2<i32>(1, 0));
    let c = load(t, base + vec2<i32>(0, 1));
    let d = load(t, base + vec2<i32>(1, 1));
    return mix(mix(a, b, f.x), mix(c, d, f.x), f.y);
}

fn ycbcr_to_rgb(yuv_in: vec3<f32>) -> vec3<f32> {
    var y = yuv_in.x;
    var cb = yuv_in.y - 0.5;
    var cr = yuv_in.z - 0.5;
    if (p.full_range == 0u) {
        y = (yuv_in.x - 16.0 / 255.0) * (255.0 / 219.0);
        cb = (yuv_in.y - 128.0 / 255.0) * (255.0 / 224.0);
        cr = (yuv_in.z - 128.0 / 255.0) * (255.0 / 224.0);
    }
    var kr = 0.2126;
    var kb = 0.0722;
    if (p.matrix == 0u) { kr = 0.299; kb = 0.114; }
    if (p.matrix == 2u) { kr = 0.2627; kb = 0.0593; }
    let kg = 1.0 - kr - kb;
    let r = y + 2.0 * (1.0 - kr) * cr;
    let b = y + 2.0 * (1.0 - kb) * cb;
    let g = (y - kr * r - kb * b) / kg;
    return vec3<f32>(r, g, b);
}

fn pq_eotf(e: vec3<f32>) -> vec3<f32> {
    // SMPTE ST 2084 → linear, 1.0 = 10000 nits
    let m1 = 0.1593017578125;
    let m2 = 78.84375;
    let c1 = 0.8359375;
    let c2 = 18.8515625;
    let c3 = 18.6875;
    let ep = pow(max(e, vec3<f32>(0.0)), vec3<f32>(1.0 / m2));
    return pow(max(ep - c1, vec3<f32>(0.0)) / (c2 - c3 * ep), vec3<f32>(1.0 / m1));
}

fn hlg_inv_oetf(e: vec3<f32>) -> vec3<f32> {
    let a = 0.17883277;
    let b = 0.28466892;
    let c = 0.55991073;
    let lo = e * e / 3.0;
    let hi = (exp((e - c) / a) + b) / 12.0;
    return select(hi, lo, e <= vec3<f32>(0.5));
}

fn srgb_oetf(l: vec3<f32>) -> vec3<f32> {
    let x = clamp(l, vec3<f32>(0.0), vec3<f32>(1.0));
    let lo = x * 12.92;
    let hi = 1.055 * pow(x, vec3<f32>(1.0 / 2.4)) - 0.055;
    return select(hi, lo, x <= vec3<f32>(0.0031308));
}

fn hdr_to_sdr(rgb_in: vec3<f32>) -> vec3<f32> {
    let ref_white = max(p.hdr.y, 1.0);
    var lin: vec3<f32>;
    if (p.transfer == 1u) {
        lin = pq_eotf(rgb_in) * (10000.0 / ref_white);
    } else {
        // HLG: scene light with a 1000-nit nominal display, system gamma 1.2.
        let scene = hlg_inv_oetf(rgb_in);
        let ys = dot(scene, vec3<f32>(0.2627, 0.6780, 0.0593));
        lin = scene * pow(max(ys, 1e-6), 0.2) * (1000.0 / ref_white);
    }
    // BT.2020 → BT.709 primaries
    let m = mat3x3<f32>(
        vec3<f32>(1.6605, -0.1246, -0.0182),
        vec3<f32>(-0.5876, 1.1329, -0.1006),
        vec3<f32>(-0.0728, -0.0083, 1.1187),
    );
    lin = max(m * lin, vec3<f32>(0.0));
    // Extended Reinhard on luminance, white point at source peak.
    let peak = max(p.hdr.x / ref_white, 1.0);
    let l = dot(lin, vec3<f32>(0.2126, 0.7152, 0.0722));
    let lo = l * (1.0 + l / (peak * peak)) / (1.0 + l);
    lin = lin * (lo / max(l, 1e-6));
    return srgb_oetf(lin);
}

@compute @workgroup_size(16, 8, 1)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    if (gid.x >= p.size.x || gid.y >= p.size.y) { return; }
    let xy = vec2<i32>(gid.xy);
    var rgb: vec3<f32>;
    switch p.format {
        case 0u, 4u: { // NV12 / P010: Y + interleaved CbCr
            let y = load(plane0, xy).r;
            let c = chroma420(plane1, xy);
            rgb = ycbcr_to_rgb(vec3<f32>(y, c.r, c.g));
        }
        case 1u, 2u: { // YUY2 (Y0 U Y1 V) / UYVY (U Y0 V Y1), one texel = 2 pixels
            let t = load(plane0, vec2<i32>(xy.x / 2, xy.y));
            var y: f32;
            var u: f32;
            var v: f32;
            let odd = (xy.x & 1) == 1;
            if (p.format == 1u) {
                y = select(t.r, t.b, odd);
                u = t.g;
                v = t.a;
            } else {
                y = select(t.g, t.a, odd);
                u = t.r;
                v = t.b;
            }
            if (odd) { // interpolate chroma between this pair and the next
                let n = load(plane0, vec2<i32>(xy.x / 2 + 1, xy.y));
                if (p.format == 1u) { u = 0.5 * (u + n.g); v = 0.5 * (v + n.a); }
                else { u = 0.5 * (u + n.r); v = 0.5 * (v + n.b); }
            }
            rgb = ycbcr_to_rgb(vec3<f32>(y, u, v));
        }
        case 3u: { // I420
            let y = load(plane0, xy).r;
            let u = chroma420(plane1, xy).r;
            let v = chroma420(plane2, xy).r;
            rgb = ycbcr_to_rgb(vec3<f32>(y, u, v));
        }
        case 6u: {
            rgb = load(plane0, xy).bgr;
        }
        default: {
            rgb = load(plane0, xy).rgb;
        }
    }

    if (p.transfer != 0u && p.tonemap == 1u) {
        rgb = hdr_to_sdr(clamp(rgb, vec3<f32>(0.0), vec3<f32>(1.0)));
    }

    // brightness / contrast / saturation / gamma
    rgb = (rgb - 0.5) * p.adjust.y + 0.5 + p.adjust.x;
    let luma = dot(rgb, vec3<f32>(0.2126, 0.7152, 0.0722));
    rgb = mix(vec3<f32>(luma), rgb, p.adjust.z);
    rgb = pow(clamp(rgb, vec3<f32>(0.0), vec3<f32>(1.0)), vec3<f32>(p.adjust.w));
    textureStore(out_rgb, xy, vec4<f32>(rgb, 1.0));
}
