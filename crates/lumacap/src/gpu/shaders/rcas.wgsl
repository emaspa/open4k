// AMD FidelityFX Super Resolution 1.0 — RCAS (Robust Contrast Adaptive Sharpening).
// WGSL port of ffx_fsr1.h (FsrRcasF, 32-bit path, with denoise).
// Also performs the final store to the 8-bit presentation texture.
//
// Copyright (c) 2021 Advanced Micro Devices, Inc. All rights reserved.
// Licensed under the MIT License; see THIRD_PARTY_NOTICES.md.

struct Params {
    size: vec2<u32>,
    sharpness: f32,   // linear strength = exp2(-stops); 0 disables sharpening
    _pad: f32,
};

@group(0) @binding(0) var<uniform> p: Params;
@group(0) @binding(1) var src: texture_2d<f32>;
@group(0) @binding(2) var dst: texture_storage_2d<rgba8unorm, write>;

const RCAS_LIMIT: f32 = 0.25 - (1.0 / 16.0);

fn ld(c: vec2<i32>) -> vec3<f32> {
    let d = vec2<i32>(p.size) - vec2<i32>(1);
    return textureLoad(src, clamp(c, vec2<i32>(0), d), 0).rgb;
}

fn max3(a: vec3<f32>, b: vec3<f32>, c: vec3<f32>) -> vec3<f32> { return max(a, max(b, c)); }
fn min3(a: vec3<f32>, b: vec3<f32>, c: vec3<f32>) -> vec3<f32> { return min(a, min(b, c)); }

@compute @workgroup_size(16, 8, 1)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    if (gid.x >= p.size.x || gid.y >= p.size.y) { return; }
    let sp = vec2<i32>(gid.xy);
    let e = ld(sp);
    if (p.sharpness <= 0.0) {
        textureStore(dst, sp, vec4<f32>(clamp(e, vec3<f32>(0.0), vec3<f32>(1.0)), 1.0));
        return;
    }
    let b = ld(sp + vec2<i32>(0, -1));
    let d = ld(sp + vec2<i32>(-1, 0));
    let f = ld(sp + vec2<i32>(1, 0));
    let h = ld(sp + vec2<i32>(0, 1));

    let bl = b.b * 0.5 + (b.r * 0.5 + b.g);
    let dl = d.b * 0.5 + (d.r * 0.5 + d.g);
    let el = e.b * 0.5 + (e.r * 0.5 + e.g);
    let fl = f.b * 0.5 + (f.r * 0.5 + f.g);
    let hl = h.b * 0.5 + (h.r * 0.5 + h.g);

    var nz = 0.25 * bl + 0.25 * dl + 0.25 * fl + 0.25 * hl - el;
    let range = max(max(max(bl, dl), max(el, fl)), hl) - min(min(min(bl, dl), min(el, fl)), hl);
    nz = clamp(abs(nz) / max(range, 1e-6), 0.0, 1.0);
    nz = -0.5 * nz + 1.0;

    let mn4 = min(min3(b, d, f), h);
    let mx4 = max(max3(b, d, f), h);
    let peak = vec2<f32>(1.0, -4.0);
    let hit_min = min(mn4, e) / (4.0 * max(mx4, vec3<f32>(1e-6)));
    let hit_max = (peak.x - max(mx4, e)) / (4.0 * mn4 + peak.y);
    let lobe_rgb = max(-hit_min, hit_max);
    var lobe = max(-RCAS_LIMIT, min(max(lobe_rgb.r, max(lobe_rgb.g, lobe_rgb.b)), 0.0)) * p.sharpness;
    lobe *= nz;
    let rcp_l = 1.0 / (4.0 * lobe + 1.0);
    let pix = (lobe * b + lobe * d + lobe * h + lobe * f + e) * rcp_l;
    textureStore(dst, sp, vec4<f32>(clamp(pix, vec3<f32>(0.0), vec3<f32>(1.0)), 1.0));
}
