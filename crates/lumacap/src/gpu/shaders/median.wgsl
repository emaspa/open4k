// 3x3 component-wise median filter on a block-motion field.

struct Params {
    grid: vec2<u32>,
    _pad: vec2<u32>,
};

@group(0) @binding(0) var<uniform> mp: Params;
@group(0) @binding(1) var flow_in: texture_2d<f32>;
@group(0) @binding(2) var flow_out: texture_storage_2d<rgba16float, write>;

fn med3(a: f32, b: f32, c: f32) -> f32 {
    return max(min(a, b), min(max(a, b), c));
}

fn median9(v: array<f32, 9>) -> f32 {
    // median of medians approximation of 3x3 (exact for many inputs, robust enough here)
    let r0 = med3(v[0], v[1], v[2]);
    let r1 = med3(v[3], v[4], v[5]);
    let r2 = med3(v[6], v[7], v[8]);
    return med3(r0, r1, r2);
}

@compute @workgroup_size(8, 8, 1)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    if (gid.x >= mp.grid.x || gid.y >= mp.grid.y) { return; }
    let d = vec2<i32>(mp.grid) - vec2<i32>(1);
    var xs: array<f32, 9>;
    var ys: array<f32, 9>;
    var cost = 0.0;
    var k = 0;
    for (var j = -1; j <= 1; j++) {
        for (var i = -1; i <= 1; i++) {
            let c = clamp(vec2<i32>(gid.xy) + vec2<i32>(i, j), vec2<i32>(0), d);
            let f = textureLoad(flow_in, c, 0);
            xs[k] = f.x;
            ys[k] = f.y;
            k++;
        }
    }
    let centre = textureLoad(flow_in, vec2<i32>(gid.xy), 0);
    textureStore(flow_out, vec2<i32>(gid.xy), vec4<f32>(median9(xs), median9(ys), centre.z, 1.0));
}
