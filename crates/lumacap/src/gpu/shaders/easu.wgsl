// AMD FidelityFX Super Resolution 1.0 — EASU (Edge Adaptive Spatial Upsampling).
// WGSL port of ffx_fsr1.h (FsrEasuF, 32-bit path).
//
// Copyright (c) 2021 Advanced Micro Devices, Inc. All rights reserved.
// Licensed under the MIT License; see THIRD_PARTY_NOTICES.md.

struct Params {
    con0: vec4<f32>,
    con1: vec4<f32>,
    con2: vec4<f32>,
    con3: vec4<f32>,
    out_size: vec2<u32>,
    _pad: vec2<u32>,
};

@group(0) @binding(0) var<uniform> p: Params;
@group(0) @binding(1) var src: texture_2d<f32>;
@group(0) @binding(2) var samp: sampler;
@group(0) @binding(3) var dst: texture_storage_2d<rgba16float, write>;

fn gather_r(uv: vec2<f32>) -> vec4<f32> { return textureGather(0, src, samp, uv); }
fn gather_g(uv: vec2<f32>) -> vec4<f32> { return textureGather(1, src, samp, uv); }
fn gather_b(uv: vec2<f32>) -> vec4<f32> { return textureGather(2, src, samp, uv); }

fn prx_lo_rcp(a: f32) -> f32 { return 1.0 / a; }
fn prx_lo_rsq(a: f32) -> f32 { return inverseSqrt(a); }

fn easu_tap(
    ac: ptr<function, vec3<f32>>, aw: ptr<function, f32>,
    off: vec2<f32>, dir: vec2<f32>, len: vec2<f32>, lob: f32, clp: f32, c: vec3<f32>,
) {
    var v = vec2<f32>(off.x * dir.x + off.y * dir.y, off.x * (-dir.y) + off.y * dir.x);
    v *= len;
    var d2 = v.x * v.x + v.y * v.y;
    d2 = min(d2, clp);
    var wb = (2.0 / 5.0) * d2 - 1.0;
    var wa = lob * d2 - 1.0;
    wb *= wb;
    wa *= wa;
    wb = (25.0 / 16.0) * wb - (25.0 / 16.0 - 1.0);
    let w = wb * wa;
    *ac += c * w;
    *aw += w;
}

fn easu_set(
    dir: ptr<function, vec2<f32>>, len: ptr<function, f32>, w: f32,
    la: f32, lb: f32, lc: f32, ld: f32, le: f32,
) {
    let dc = ld - lc;
    let cb = lc - lb;
    var lenx = max(abs(dc), abs(cb));
    lenx = prx_lo_rcp(lenx);
    let dirx = ld - lb;
    (*dir).x += dirx * w;
    lenx = clamp(abs(dirx) * lenx, 0.0, 1.0);
    lenx *= lenx;
    *len += lenx * w;
    let ec = le - lc;
    let ca = lc - la;
    var leny = max(abs(ec), abs(ca));
    leny = prx_lo_rcp(leny);
    let diry = le - la;
    (*dir).y += diry * w;
    leny = clamp(abs(diry) * leny, 0.0, 1.0);
    leny *= leny;
    *len += leny * w;
}

@compute @workgroup_size(16, 8, 1)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    if (gid.x >= p.out_size.x || gid.y >= p.out_size.y) { return; }
    var pp = vec2<f32>(gid.xy) * p.con0.xy + p.con0.zw;
    let fp = floor(pp);
    pp -= fp;
    let p0 = fp * p.con1.xy + p.con1.zw;
    let p1 = p0 + p.con2.xy;
    let p2 = p0 + p.con2.zw;
    let p3 = p0 + p.con3.xy;

    let bczz_r = gather_r(p0); let bczz_g = gather_g(p0); let bczz_b = gather_b(p0);
    let ijfe_r = gather_r(p1); let ijfe_g = gather_g(p1); let ijfe_b = gather_b(p1);
    let klhg_r = gather_r(p2); let klhg_g = gather_g(p2); let klhg_b = gather_b(p2);
    let zzon_r = gather_r(p3); let zzon_g = gather_g(p3); let zzon_b = gather_b(p3);

    let bczz_l = bczz_b * 0.5 + (bczz_r * 0.5 + bczz_g);
    let ijfe_l = ijfe_b * 0.5 + (ijfe_r * 0.5 + ijfe_g);
    let klhg_l = klhg_b * 0.5 + (klhg_r * 0.5 + klhg_g);
    let zzon_l = zzon_b * 0.5 + (zzon_r * 0.5 + zzon_g);

    let bl = bczz_l.x; let cl = bczz_l.y;
    let il = ijfe_l.x; let jl = ijfe_l.y; let fl = ijfe_l.z; let el = ijfe_l.w;
    let kl = klhg_l.x; let ll = klhg_l.y; let hl = klhg_l.z; let gl = klhg_l.w;
    let ol = zzon_l.z; let nl = zzon_l.w;

    var dir = vec2<f32>(0.0);
    var len = 0.0;
    easu_set(&dir, &len, (1.0 - pp.x) * (1.0 - pp.y), bl, el, fl, gl, jl);
    easu_set(&dir, &len, pp.x * (1.0 - pp.y), cl, fl, gl, hl, kl);
    easu_set(&dir, &len, (1.0 - pp.x) * pp.y, fl, il, jl, kl, nl);
    easu_set(&dir, &len, pp.x * pp.y, gl, jl, kl, ll, ol);

    let dir2 = dir * dir;
    var dirr = dir2.x + dir2.y;
    let zro = dirr < (1.0 / 32768.0);
    dirr = prx_lo_rsq(max(dirr, 1e-30));
    dirr = select(dirr, 1.0, zro);
    dir.x = select(dir.x, 1.0, zro);
    dir *= vec2<f32>(dirr);
    len = len * 0.5;
    len *= len;
    let stretch = (dir.x * dir.x + dir.y * dir.y) * prx_lo_rcp(max(abs(dir.x), abs(dir.y)));
    let len2 = vec2<f32>(1.0 + (stretch - 1.0) * len, 1.0 - 0.5 * len);
    let lob = 0.5 + ((1.0 / 4.0 - 0.04) - 0.5) * len;
    let clp = prx_lo_rcp(lob);

    let f = vec3<f32>(ijfe_r.z, ijfe_g.z, ijfe_b.z);
    let g = vec3<f32>(klhg_r.w, klhg_g.w, klhg_b.w);
    let j = vec3<f32>(ijfe_r.y, ijfe_g.y, ijfe_b.y);
    let k = vec3<f32>(klhg_r.x, klhg_g.x, klhg_b.x);
    let min4 = min(min(f, min(g, j)), k);
    let max4 = max(max(f, max(g, j)), k);

    var ac = vec3<f32>(0.0);
    var aw = 0.0;
    easu_tap(&ac, &aw, vec2<f32>(0.0, -1.0) - pp, dir, len2, lob, clp, vec3<f32>(bczz_r.x, bczz_g.x, bczz_b.x));
    easu_tap(&ac, &aw, vec2<f32>(1.0, -1.0) - pp, dir, len2, lob, clp, vec3<f32>(bczz_r.y, bczz_g.y, bczz_b.y));
    easu_tap(&ac, &aw, vec2<f32>(-1.0, 1.0) - pp, dir, len2, lob, clp, vec3<f32>(ijfe_r.x, ijfe_g.x, ijfe_b.x));
    easu_tap(&ac, &aw, vec2<f32>(0.0, 1.0) - pp, dir, len2, lob, clp, j);
    easu_tap(&ac, &aw, vec2<f32>(0.0, 0.0) - pp, dir, len2, lob, clp, f);
    easu_tap(&ac, &aw, vec2<f32>(-1.0, 0.0) - pp, dir, len2, lob, clp, vec3<f32>(ijfe_r.w, ijfe_g.w, ijfe_b.w));
    easu_tap(&ac, &aw, vec2<f32>(1.0, 1.0) - pp, dir, len2, lob, clp, k);
    easu_tap(&ac, &aw, vec2<f32>(2.0, 1.0) - pp, dir, len2, lob, clp, vec3<f32>(klhg_r.y, klhg_g.y, klhg_b.y));
    easu_tap(&ac, &aw, vec2<f32>(2.0, 0.0) - pp, dir, len2, lob, clp, vec3<f32>(klhg_r.z, klhg_g.z, klhg_b.z));
    easu_tap(&ac, &aw, vec2<f32>(1.0, 0.0) - pp, dir, len2, lob, clp, g);
    easu_tap(&ac, &aw, vec2<f32>(1.0, 2.0) - pp, dir, len2, lob, clp, vec3<f32>(zzon_r.z, zzon_g.z, zzon_b.z));
    easu_tap(&ac, &aw, vec2<f32>(0.0, 2.0) - pp, dir, len2, lob, clp, vec3<f32>(zzon_r.w, zzon_g.w, zzon_b.w));

    let pix = min(max4, max(min4, ac / aw));
    textureStore(dst, vec2<i32>(gid.xy), vec4<f32>(pix, 1.0));
}
