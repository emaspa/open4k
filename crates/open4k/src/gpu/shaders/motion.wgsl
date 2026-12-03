// Hierarchical block-matching motion estimation.
//
// One invocation per grid cell. A cell covers an 8x8 window centred on
// (cell * stride + stride/2) in level pixels. The result is the displacement
// (in level pixels) that maps the window in frame A onto frame B, plus its
// matching cost.  Coarse-level vectors seed the search at finer levels.

struct Params {
    grid: vec2<u32>,
    coarse_grid: vec2<u32>,
    level_size: vec2<f32>,
    stride: f32,
    lambda: f32,
    radius: i32,
    has_coarse: u32,
    _pad: vec2<u32>,
};

@group(0) @binding(0) var<uniform> p: Params;
@group(0) @binding(1) var tex_a: texture_2d<f32>;
@group(0) @binding(2) var tex_b: texture_2d<f32>;
@group(0) @binding(3) var coarse: texture_2d<f32>;
@group(0) @binding(4) var samp: sampler;
@group(0) @binding(5) var out_flow: texture_storage_2d<rgba16float, write>;

const WIN: i32 = 8;

var<private> block_a: array<f32, 64>;
var<private> centre: vec2<f32>;

fn sample_b(px: vec2<f32>) -> f32 {
    return textureSampleLevel(tex_b, samp, px / p.level_size, 0.0).r;
}

fn sad(mv: vec2<f32>) -> f32 {
    var s = 0.0;
    for (var j = 0; j < WIN; j++) {
        for (var i = 0; i < WIN; i++) {
            let off = vec2<f32>(f32(i) - 3.5, f32(j) - 3.5);
            s += abs(block_a[j * WIN + i] - sample_b(centre + off + mv));
        }
    }
    return s / 64.0;
}

// Coarse prediction at a fine-level pixel position, scaled to fine-level px.
fn coarse_at(px: vec2<f32>) -> vec2<f32> {
    let cpx = px * 0.5;
    let cell = (cpx - 0.5 * p.stride) / p.stride;
    let uv = (cell + 0.5) / vec2<f32>(p.coarse_grid);
    return textureSampleLevel(coarse, samp, uv, 0.0).xy * 2.0;
}

@compute @workgroup_size(8, 8, 1)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    if (gid.x >= p.grid.x || gid.y >= p.grid.y) { return; }
    centre = (vec2<f32>(gid.xy) + 0.5) * p.stride;

    for (var j = 0; j < WIN; j++) {
        for (var i = 0; i < WIN; i++) {
            let off = vec2<f32>(f32(i) - 3.5, f32(j) - 3.5);
            block_a[j * WIN + i] = textureSampleLevel(tex_a, samp, (centre + off) / p.level_size, 0.0).r;
        }
    }

    // Candidate predictors.
    var pred = vec2<f32>(0.0);
    var best = vec2<f32>(0.0);
    var best_cost = sad(best);
    if (p.has_coarse == 1u) {
        pred = coarse_at(centre);
        let s = p.stride;
        // Coarse vectors at the cell and at 1× / 3× coarse spacing in eight
        // directions, so motion of neighbouring regions (e.g. background
        // next to a moving object) is always among the candidates.
        let dirs = array<vec2<f32>, 8>(
            vec2<f32>(1.0, 0.0), vec2<f32>(-1.0, 0.0), vec2<f32>(0.0, 1.0), vec2<f32>(0.0, -1.0),
            vec2<f32>(0.7, 0.7), vec2<f32>(-0.7, -0.7), vec2<f32>(0.7, -0.7), vec2<f32>(-0.7, 0.7),
        );
        for (var k = 0; k < 17; k++) {
            var c: vec2<f32>;
            if (k == 0) {
                c = pred;
            } else {
                let d = dirs[(k - 1) % 8];
                let dist = select(6.0, 2.0, k <= 8) * s;
                c = coarse_at(centre + d * dist);
            }
            c = round(c);
            let cost = sad(c) + p.lambda * min(length(c - pred), 4.0);
            if (cost < best_cost) { best_cost = cost; best = c; }
        }
    }

    // Full-pel search around the best predictor.
    let centre_mv = best;
    let r = p.radius;
    for (var dy = -r; dy <= r; dy++) {
        for (var dx = -r; dx <= r; dx++) {
            if (dx == 0 && dy == 0) { continue; }
            let c = centre_mv + vec2<f32>(f32(dx), f32(dy));
            let cost = sad(c) + p.lambda * min(length(c - pred), 4.0);
            if (cost < best_cost) { best_cost = cost; best = c; }
        }
    }

    // Half-pel then quarter-pel refinement.
    var step = 0.5;
    for (var it = 0; it < 2; it++) {
        let base = best;
        for (var dy = -1; dy <= 1; dy++) {
            for (var dx = -1; dx <= 1; dx++) {
                if (dx == 0 && dy == 0) { continue; }
                let c = base + vec2<f32>(f32(dx), f32(dy)) * step;
                let cost = sad(c) + p.lambda * min(length(c - pred), 4.0);
                if (cost < best_cost) { best_cost = cost; best = c; }
            }
        }
        step *= 0.5;
    }

    textureStore(out_flow, vec2<i32>(gid.xy), vec4<f32>(best, best_cost, 1.0));
}

