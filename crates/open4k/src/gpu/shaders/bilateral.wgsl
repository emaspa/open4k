// Bilateral (symmetric) motion estimation at intermediate time t.
//
// For each block of the frame being generated, find the vector v such that
// frame0 at (x - t·v) matches frame1 at (x + (1-t)·v). Candidates come from
// the forward (F01) and negated backward (F10) fields, followed through the
// motion trajectory, so large motions of small objects are tracked.

struct Params {
    grid: vec2<u32>,
    level_size: vec2<f32>,
    stride: f32,
    t: f32,
    lambda: f32,
    _pad: f32,
};

@group(0) @binding(0) var<uniform> p: Params;
@group(0) @binding(1) var luma0: texture_2d<f32>;
@group(0) @binding(2) var luma1: texture_2d<f32>;
@group(0) @binding(3) var flow01: texture_2d<f32>;
@group(0) @binding(4) var flow10: texture_2d<f32>;
@group(0) @binding(5) var samp: sampler;
@group(0) @binding(6) var out_flow: texture_storage_2d<rgba16float, write>;

var<private> centre: vec2<f32>;

fn field(f: texture_2d<f32>, px: vec2<f32>) -> vec2<f32> {
    let cell = (px - 0.5 * p.stride) / p.stride;
    let uv = (cell + 0.5) / vec2<f32>(p.grid);
    return textureSampleLevel(f, samp, uv, 0.0).xy;
}

// Distance (motion-level px) between candidate v and the motion that the
// source frames themselves report at the positions v points to. Content that
// is visible on at least one side must agree with that side's own field.
fn consistency(v: vec2<f32>) -> f32 {
    let e0 = length(field(flow01, centre - p.t * v) - v);
    let e1 = length(-field(flow10, centre + (1.0 - p.t) * v) - v);
    return min(min(e0, e1), 24.0);
}

fn sad(v: vec2<f32>) -> f32 {
    let a = centre - p.t * v;
    let b = centre + (1.0 - p.t) * v;
    var s = 0.0;
    for (var j = 0; j < 8; j++) {
        for (var i = 0; i < 8; i++) {
            let off = vec2<f32>(f32(i) - 3.5, f32(j) - 3.5);
            let la = textureSampleLevel(luma0, samp, (a + off) / p.level_size, 0.0).r;
            let lb = textureSampleLevel(luma1, samp, (b + off) / p.level_size, 0.0).r;
            s += abs(la - lb);
        }
    }
    return s / 64.0;
}

fn cost(v: vec2<f32>) -> f32 {
    return sad(v) + p.lambda * consistency(v);
}

@compute @workgroup_size(8, 8, 1)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    if (gid.x >= p.grid.x || gid.y >= p.grid.y) { return; }
    centre = (vec2<f32>(gid.xy) + 0.5) * p.stride;
    let t = p.t;

    var cands: array<vec2<f32>, 12>;
    // Forward field followed along the trajectory: x = x0 + t·v → x0 = x - t·v.
    var v = field(flow01, centre);
    cands[0] = v;
    v = field(flow01, centre - t * v);
    cands[1] = v;
    v = field(flow01, centre - t * v);
    cands[2] = v;
    // Backward field: x1 = x + (1-t)·v, v = -F10(x1).
    var w = -field(flow10, centre);
    cands[3] = w;
    w = -field(flow10, centre + (1.0 - t) * w);
    cands[4] = w;
    w = -field(flow10, centre + (1.0 - t) * w);
    cands[5] = w;
    let s = p.stride * 2.0;
    cands[6] = field(flow01, centre + vec2<f32>(s, 0.0));
    cands[7] = field(flow01, centre - vec2<f32>(s, 0.0));
    cands[8] = field(flow01, centre + vec2<f32>(0.0, s));
    cands[9] = field(flow01, centre - vec2<f32>(0.0, s));
    cands[10] = vec2<f32>(0.0);
    cands[11] = 0.5 * (cands[2] + cands[5]);

    var best = cands[0];
    var best_cost = 1e9;
    for (var k = 0; k < 12; k++) {
        let c = cost(cands[k]);
        if (c < best_cost) { best_cost = c; best = cands[k]; }
    }
    // Local refinement.
    var step = 1.0;
    for (var it = 0; it < 3; it++) {
        let base = best;
        for (var dy = -1; dy <= 1; dy++) {
            for (var dx = -1; dx <= 1; dx++) {
                if (dx == 0 && dy == 0) { continue; }
                let c = base + vec2<f32>(f32(dx), f32(dy)) * step;
                let cc = cost(c);
                if (cc < best_cost) { best_cost = cc; best = c; }
            }
        }
        step *= 0.5;
    }
    textureStore(out_flow, vec2<i32>(gid.xy), vec4<f32>(best, sad(best), 1.0));
}
