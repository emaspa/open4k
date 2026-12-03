// Occlusion-aware repair of a block-motion field.
//
// A vector v at cell x of field A (frame a → frame b) is reliable when the
// reverse field B maps x+v back to x. Unreliable vectors belong to content
// that is covered in frame b (or revealed, for the reverse field); block
// matching cannot find it, so it is refilled from reliable neighbours. The
// neighbour chosen is the one moving most differently from the occluder,
// which is the content at the same position in frame b (−B(x)): covered
// content moves with the background, not with whatever covers it.

struct Params {
    grid: vec2<u32>,
    stride: f32,
    threshold: f32,     // fwd/bwd mismatch (motion-level px) above which a vector is unreliable
    radius: i32,        // search radius in cells
    _p0: u32,
    _p1: u32,
    _p2: u32,
};

@group(0) @binding(0) var<uniform> p: Params;
@group(0) @binding(1) var field_a: texture_2d<f32>;
@group(0) @binding(2) var field_b: texture_2d<f32>;
@group(0) @binding(3) var out_field: texture_storage_2d<rgba16float, write>;

fn load(f: texture_2d<f32>, c: vec2<i32>) -> vec4<f32> {
    return textureLoad(f, clamp(c, vec2<i32>(0), vec2<i32>(p.grid) - vec2<i32>(1)), 0);
}

// Cell containing motion-level pixel position px.
fn cell_of(px: vec2<f32>) -> vec2<i32> {
    return vec2<i32>(floor(px / p.stride));
}

fn mismatch(c: vec2<i32>, v: vec2<f32>) -> f32 {
    let px = (vec2<f32>(c) + 0.5) * p.stride;
    let back = load(field_b, cell_of(px + v)).xy;
    return length(v + back);
}

@compute @workgroup_size(8, 8, 1)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    if (gid.x >= p.grid.x || gid.y >= p.grid.y) { return; }
    let c = vec2<i32>(gid.xy);
    let a = load(field_a, c);
    if (mismatch(c, a.xy) <= p.threshold) {
        textureStore(out_field, c, vec4<f32>(a.xyz, 1.0));
        return;
    }
    let occluder = -load(field_b, c).xy;
    var best = a.xy;
    var best_score = -1.0;
    let dirs = array<vec2<i32>, 8>(
        vec2<i32>(1, 0), vec2<i32>(-1, 0), vec2<i32>(0, 1), vec2<i32>(0, -1),
        vec2<i32>(1, 1), vec2<i32>(-1, -1), vec2<i32>(1, -1), vec2<i32>(-1, 1),
    );
    for (var d = 0; d < 8; d++) {
        for (var s = 1; s <= p.radius; s++) {
            let n = c + dirs[d] * s;
            if (any(n < vec2<i32>(0)) || any(n >= vec2<i32>(p.grid))) { break; }
            let v = load(field_a, n).xy;
            if (mismatch(n, v) <= p.threshold) {
                // First reliable cell along this ray. Prefer the nearest one
                // that does not move with the occluder.
                let diff = length(v - occluder);
                if (diff > max(3.0, 0.2 * length(occluder))) {
                    let score = 1000.0 - f32(s) * 10.0 - length(vec2<f32>(dirs[d])) + diff * 0.001;
                    if (score > best_score) { best_score = score; best = v; }
                }
                break;
            }
        }
    }
    textureStore(out_field, c, vec4<f32>(best, a.z, 0.0));
}
