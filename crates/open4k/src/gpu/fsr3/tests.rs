//! Headless FSR 3 tests on real frames. Skipped (with a message) without a
//! GPU. Run with `--nocapture` to see the numbers.

use std::time::Instant;

use super::*;
use crate::config::{ColorSettings, EnhanceSettings, Matrix, Transfer, Upscaler};
use crate::gpu::tests::{headless_device, read_rgba16f};
use crate::gpu::{Colorimetry, FrameData, FrameMeta, PixFmt, Processor, Tex};

fn device() -> Option<(wgpu::Device, wgpu::Queue)> {
    let (device, queue) = headless_device()?;
    if !supported(&device) {
        eprintln!("device can't run FSR 3, skipping");
        return None;
    }
    Some((device, queue))
}

// ---------------------------------------------------------------- scene --

fn hash(i: i64, j: i64, seed: u32) -> f32 {
    let mut h = (i as u32).wrapping_mul(374761393) ^ (j as u32).wrapping_mul(668265263) ^ seed.wrapping_mul(2246822519);
    h = (h ^ (h >> 13)).wrapping_mul(1274126177);
    ((h ^ (h >> 16)) & 0xffff) as f32 / 65535.0
}

/// Bilinear value noise with `cell`-pixel lattice.
fn noise(x: f32, y: f32, cell: f32, seed: u32) -> f32 {
    let (fx, fy) = (x / cell, y / cell);
    let (ix, iy) = (fx.floor(), fy.floor());
    let (tx, ty) = (fx - ix, fy - iy);
    let (ix, iy) = (ix as i64, iy as i64);
    let a = hash(ix, iy, seed) * (1.0 - tx) + hash(ix + 1, iy, seed) * tx;
    let b = hash(ix, iy + 1, seed) * (1.0 - tx) + hash(ix + 1, iy + 1, seed) * tx;
    a * (1.0 - ty) + b * ty
}

/// Grey-level scene with detail down to ~2 display pixels: fine noise,
/// coarse noise and hard-edged blocks. `(x, y)` in display pixels.
fn texture(x: f32, y: f32, seed: u32) -> f32 {
    let fine = noise(x, y, 2.5, seed);
    let coarse = noise(x, y, 23.0, seed + 1);
    let block = if ((x / 16.0).floor() as i64 + (y / 16.0).floor() as i64) & 1 == 0 { 0.15 } else { 0.0 };
    0.15 + 0.35 * fine + 0.3 * coarse + block
}

/// Scene at frame `t`: background panning by `bg_v` px/frame, a square of
/// `size` px moving by `obj_v` px/frame. Returns (value, motion of the
/// surface at that point in px/frame).
#[derive(Clone, Copy)]
struct Scene {
    bg_v: (f32, f32),
    obj_v: (f32, f32),
    obj_start: (f32, f32),
    size: f32,
    /// Background contrast (kept below the object's brightness where a
    /// test thresholds on it).
    bg_scale: f32,
}

impl Scene {
    fn sample(&self, x: f32, y: f32, t: f32) -> (f32, (f32, f32)) {
        let ox = self.obj_start.0 + self.obj_v.0 * t;
        let oy = self.obj_start.1 + self.obj_v.1 * t;
        if x >= ox && x < ox + self.size && y >= oy && y < oy + self.size {
            ((0.75 + 0.25 * noise(x - ox, y - oy, 3.0, 7)).min(1.0), self.obj_v)
        } else {
            ((texture(x - self.bg_v.0 * t, y - self.bg_v.1 * t, 1) * self.bg_scale).min(1.0), self.bg_v)
        }
    }

    /// Point-sampled at display pixel centres, in parallel.
    fn render(&self, w: u32, h: u32, t: f32) -> (Vec<f32>, Vec<(f32, f32)>) {
        let mut v = vec![0f32; (w * h) as usize];
        let mut m = vec![(0f32, 0f32); (w * h) as usize];
        let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4);
        let rows = (h as usize).div_ceil(threads);
        std::thread::scope(|s| {
            for (i, (vc, mc)) in v.chunks_mut(rows * w as usize).zip(m.chunks_mut(rows * w as usize)).enumerate() {
                s.spawn(move || {
                    for (k, (vv, mm)) in vc.iter_mut().zip(mc.iter_mut()).enumerate() {
                        let y = (i * rows + k / w as usize) as f32 + 0.5;
                        let x = (k % w as usize) as f32 + 0.5;
                        (*vv, *mm) = self.sample(x, y, t);
                    }
                });
            }
        });
        (v, m)
    }
}

/// 2×2 box downsample, quantised to 8 bits like a capture would be.
fn downsample(v: &[f32], w: u32, h: u32) -> Vec<f32> {
    let (rw, rh) = (w / 2, h / 2);
    let mut out = vec![0f32; (rw * rh) as usize];
    for y in 0..rh {
        for x in 0..rw {
            let i = |dx: u32, dy: u32| v[((2 * y + dy) * w + 2 * x + dx) as usize];
            let s = (i(0, 0) + i(1, 0) + i(0, 1) + i(1, 1)) * 0.25;
            out[(y * rw + x) as usize] = (s * 255.0).round() / 255.0;
        }
    }
    out
}

fn psnr(a: &[f32], b: &[f32]) -> f64 {
    let mse = a.iter().zip(b).map(|(x, y)| ((x - y) as f64).powi(2)).sum::<f64>() / a.len() as f64;
    10.0 * (1.0 / mse).log10()
}

fn bilinear(v: &[f32], w: u32, h: u32, ow: u32, oh: u32) -> Vec<f32> {
    let mut out = vec![0f32; (ow * oh) as usize];
    for y in 0..oh {
        for x in 0..ow {
            let sx = ((x as f32 + 0.5) * w as f32 / ow as f32 - 0.5).clamp(0.0, (w - 1) as f32);
            let sy = ((y as f32 + 0.5) * h as f32 / oh as f32 - 0.5).clamp(0.0, (h - 1) as f32);
            let (x0, y0) = (sx.floor() as u32, sy.floor() as u32);
            let (x1, y1) = ((x0 + 1).min(w - 1), (y0 + 1).min(h - 1));
            let (tx, ty) = (sx - x0 as f32, sy - y0 as f32);
            let p = |x: u32, y: u32| v[(y * w + x) as usize];
            let a = p(x0, y0) * (1.0 - tx) + p(x1, y0) * tx;
            let b = p(x0, y1) * (1.0 - tx) + p(x1, y1) * tx;
            out[(y * ow + x) as usize] = a * (1.0 - ty) + b * ty;
        }
    }
    out
}

// ------------------------------------------------------------ textures --

fn f16(v: f32) -> u16 {
    super::upscaler::half_bits(v)
}

fn texture2d(device: &wgpu::Device, label: &str, (w, h): (u32, u32), format: wgpu::TextureFormat, usage: wgpu::TextureUsages) -> Tex {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage,
        view_formats: &[],
    });
    let view = texture.create_view(&Default::default());
    Tex { texture, view, width: w, height: h }
}

fn input_tex(device: &wgpu::Device, label: &str, size: (u32, u32), format: wgpu::TextureFormat) -> Tex {
    texture2d(device, label, size, format, wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::COPY_SRC)
}

fn output_tex(device: &wgpu::Device, label: &str, size: (u32, u32)) -> Tex {
    texture2d(
        device,
        label,
        size,
        wgpu::TextureFormat::Rgba16Float,
        wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC,
    )
}

fn upload(queue: &wgpu::Queue, tex: &Tex, bytes: &[u8], bpp: u32) {
    queue.write_texture(
        tex.texture.as_image_copy(),
        bytes,
        wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(tex.width * bpp), rows_per_image: None },
        wgpu::Extent3d { width: tex.width, height: tex.height, depth_or_array_layers: 1 },
    );
}

fn upload_grey(queue: &wgpu::Queue, tex: &Tex, v: &[f32]) {
    let mut bytes = Vec::with_capacity(v.len() * 8);
    for &x in v {
        let h = f16(x).to_le_bytes();
        for c in 0..4 {
            bytes.extend_from_slice(if c == 3 { &[0x00, 0x3c] } else { &h });
        }
    }
    upload(queue, tex, &bytes, 8);
}

/// Motion vectors for a frame whose surface moved by `m` display px since the
/// previous frame: previous − current, in render pixels (`scale` = render/display).
fn upload_mv(queue: &wgpu::Queue, tex: &Tex, m: &[(f32, f32)], scale: f32) {
    let mut bytes = Vec::with_capacity(m.len() * 8);
    for &(x, y) in m {
        bytes.extend_from_slice(&(-x * scale).to_le_bytes());
        bytes.extend_from_slice(&(-y * scale).to_le_bytes());
    }
    upload(queue, tex, &bytes, 8);
}

/// Render-resolution motion: the motion of the surface at each render
/// pixel's centre.
fn render_motion(scene: &Scene, rw: u32, rh: u32, t: f32, scale: f32) -> Vec<(f32, f32)> {
    let mut m = Vec::with_capacity((rw * rh) as usize);
    for y in 0..rh {
        for x in 0..rw {
            m.push(scene.sample((x as f32 + 0.5) / scale, (y as f32 + 0.5) / scale, t).1);
        }
    }
    m
}

fn grey(px: &[[f32; 4]]) -> Vec<f32> {
    px.iter().map(|p| p[0]).collect()
}

// --------------------------------------------------------------- tests --

#[test]
fn shaders_reflect() {
    for (name, bytes) in spv::ALL {
        let r = reflect::reflect(&reflect::words(bytes)).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert!(!r.bindings.is_empty(), "{name}: no bindings");
        assert!(r.local_size.iter().all(|&s| s > 0), "{name}");
        for b in &r.bindings {
            assert!(!b.name.starts_with("binding"), "{name}: unnamed binding {}", b.binding);
        }
    }
    let r = reflect::reflect(&reflect::words(spv::FSR3UP_ACCUMULATE)).unwrap();
    assert_eq!(r.local_size, [8, 8, 1]);
    let cb = r.bindings.iter().find(|b| b.name == "cbFSR3Upscaler").unwrap();
    // Last member (minDisocclusionAccumulation) at offset 144: the 148-byte C struct.
    assert_eq!(cb.kind, reflect::Kind::Uniform { size: 160 });
    let r = reflect::reflect(&reflect::words(spv::FI_INTERPOLATION)).unwrap();
    let counters = r.bindings.iter().find(|b| b.name == "r_counters").unwrap();
    assert_eq!(counters.kind, reflect::Kind::StorageBuffer { read_only: true });
}

/// Upload a grey render frame as NV12 and run it through our Processor's
/// FSR 1 path (EASU, no RCAS) to 1920×1080.
fn processor_fsr1(device: &wgpu::Device, queue: &wgpu::Queue, v: &[f32], w: u32, h: u32, out: (u32, u32)) -> Vec<f32> {
    let mut p = Processor::new(device.clone(), queue.clone());
    let y: Vec<u8> = v.iter().map(|x| (x * 255.0).round() as u8).collect();
    let uv = vec![128u8; (w * h / 2) as usize];
    let frame = FrameData {
        format: PixFmt::Nv12,
        width: w,
        height: h,
        planes: vec![(&y, w), (&uv, w)],
        colorimetry: Colorimetry { matrix: Matrix::Bt709, full_range: true, transfer: Transfer::Sdr },
    };
    let enh = EnhanceSettings { upscaler: Upscaler::Fsr1, sharpness: 0.0, ..Default::default() };
    p.push_frame(&frame, FrameMeta { arrival: Instant::now(), seq: 0, clock_ns: None }, &ColorSettings::default(), &enh);
    assert!(p.render(None, out, &enh));
    let tex = p.final_texture().unwrap();
    assert_eq!((tex.width, tex.height), out);
    let mut rb: crate::gpu::readback::Readback<()> = crate::gpu::readback::Readback::new(device, tex.width, tex.height, 1);
    let mut enc = device.create_command_encoder(&Default::default());
    assert!(rb.enqueue(&mut enc, tex, ()));
    queue.submit([enc.finish()]);
    rb.after_submit();
    let img = rb.collect(device, true).pop().unwrap().1;
    img.rgba.chunks(4).map(|c| c[0] as f32 / 255.0).collect()
}

#[test]
fn upscaler_stays_near_bilinear_on_moving_scene() {
    let Some((device, queue)) = device() else { return };
    let (dw, dh) = (1920u32, 1080u32);
    let (rw, rh) = (960u32, 540u32);
    let scene = Scene { bg_v: (1.37, 0.61), obj_v: (-3.3, 2.1), obj_start: (1100.0, 300.0), size: 260.0, bg_scale: 1.0 };
    let mut fsr = Fsr3Upscaler::new(&device, (rw, rh), (dw, dh)).unwrap();
    let color = input_tex(&device, "color", (rw, rh), wgpu::TextureFormat::Rgba16Float);
    let mv = input_tex(&device, "mv", (rw, rh), wgpu::TextureFormat::Rg32Float);
    let out = output_tex(&device, "out", (dw, dh));

    const FRAMES: u32 = 16;
    let mut last_render = Vec::new();
    let mut truth = Vec::new();
    let mut history = Vec::new();
    for f in 0..FRAMES {
        let t = f as f32;
        let (full, _) = scene.render(dw, dh, t);
        let low = downsample(&full, dw, dh);
        upload_grey(&queue, &color, &low);
        upload_mv(&queue, &mv, &render_motion(&scene, rw, rh, t, 0.5), 0.5);
        let mut enc = device.create_command_encoder(&Default::default());
        fsr.encode(
            &device,
            &queue,
            &mut enc,
            Fsr3UpscaleInputs {
                color: &color.view,
                mv: &mv.view,
                depth: None,
                output: &out.view,
                reset: f == 0,
                sharpness: None,
                frame_time_ms: 16.7,
            },
        );
        queue.submit([enc.finish()]);
        if f == 0 || f == 3 || f == FRAMES - 1 {
            let px = read_rgba16f(&device, &queue, &out);
            assert!(px.iter().all(|p| p.iter().all(|c| c.is_finite())), "frame {f}: NaN/inf in output");
            history.push((f, psnr(&grey(&px), &full)));
        }
        if f == FRAMES - 1 {
            last_render = low;
            truth = full;
        }
    }
    let fsr3 = history.last().unwrap().1;
    let bil = psnr(&bilinear(&last_render, rw, rh, dw, dh), &truth);
    let fsr1 = psnr(&processor_fsr1(&device, &queue, &last_render, rw, rh, (dw, dh)), &truth);
    eprintln!("960x540 -> 1920x1080, {FRAMES} frames, exact motion vectors:");
    for (f, p) in &history {
        eprintln!("  FSR 3 frame {f}: {p:.2} dB");
    }
    eprintln!("  bilinear: {bil:.2} dB   FSR 1 (Processor): {fsr1:.2} dB   FSR 3: {fsr3:.2} dB");
    // Without jitter (video has none) FSR 3 has little extra detail to
    // accumulate, so this only checks it is in the same league as a spatial
    // upscale; the numbers above are the result.
    assert!(fsr3 > bil - 2.0, "FSR 3 {fsr3:.2} dB is far below bilinear {bil:.2} dB");
}

/// Same geometry as gpu::tests::frame_generation_places_object_midway.
/// Run `frames` frames of `scene` through frame generation and return the
/// centroid of the bright (object) pixels in the last interpolated frame
/// (between frames `frames - 2` and `frames - 1`) and how many there are. A
/// 48×48 object interpolated correctly has ~2304; a cross-fade of the two
/// frames leaves only their overlap bright.
fn framegen_centroid(device: &wgpu::Device, queue: &wgpu::Queue, scene: &Scene, frames: u32, with_mv: bool) -> (f32, f32, u32) {
    let (w, h) = (640u32, 360u32);
    let mut fg = Fsr3FrameGen::new(device, (w, h), (w, h)).unwrap();
    let current = input_tex(device, "current", (w, h), wgpu::TextureFormat::Rgba16Float);
    let mv = input_tex(device, "mv", (w, h), wgpu::TextureFormat::Rg32Float);
    let out = output_tex(device, "out", (w, h));
    let mut px = Vec::new();
    for f in 0..frames {
        let (v, m) = scene.render(w, h, f as f32);
        upload_grey(queue, &current, &v);
        let m = if with_mv && f > 0 { m } else { vec![(0.0, 0.0); m.len()] };
        upload_mv(queue, &mv, &m, 1.0);
        let mut enc = device.create_command_encoder(&Default::default());
        fg.encode(
            device,
            queue,
            &mut enc,
            Fsr3FrameGenInputs { current: &current.view, mv: &mv.view, depth: None, output: &out.view, reset: f == 0, frame_time_ms: 16.7 },
        );
        queue.submit([enc.finish()]);
        px = read_rgba16f(device, queue, &out);
        let bad = px.iter().filter(|p| !p.iter().all(|c| c.is_finite())).count();
        assert_eq!(bad, 0, "frame {f}: {bad} non-finite pixels in frame-gen output");
    }
    let (mut sx, mut sy, mut n) = (0f64, 0f64, 0f64);
    for y in 0..h {
        for x in 0..w {
            if px[(y * w + x) as usize][0] > 0.72 {
                sx += x as f64;
                sy += y as f64;
                n += 1.0;
            }
        }
    }
    assert!(n > 0.0, "no object in the interpolated frame");
    ((sx / n) as f32, (sy / n) as f32, n as u32)
}

#[test]
fn framegen_places_object_midway() {
    let Some((device, queue)) = device() else { return };
    // Same geometry as gpu::tests::frame_generation_places_object_midway:
    // object top-left (200,150) -> (240,166), size 48, centre midway (244, 182).
    let jump = Scene { bg_v: (10.0, 4.0), obj_v: (40.0, 16.0), obj_start: (200.0, 150.0), size: 48.0, bg_scale: 0.6 };
    let (ex, ey) = (244.0f32, 182.0f32);
    let (cx, cy, n) = framegen_centroid(&device, &queue, &jump, 2, true);
    let err = ((cx - ex).powi(2) + (cy - ey).powi(2)).sqrt();
    eprintln!("FSR 3 frame gen, 2 frames, exact motion vectors: centroid ({cx:.1}, {cy:.1}), expected ({ex}, {ey}), error {err:.2} px, {n} object px (48x48 = 2304)");
    assert!(err < 3.0, "object at ({cx}, {cy}), want ({ex}, {ey})");
    assert!(n > 1600, "only {n} object pixels: a cross-fade, not an interpolation");

    // Steady motion over 12 frames, so optical flow has history (frame
    // interpolation ignores it for the first 10 frames after a reset).
    let steady = Scene { bg_v: (3.0, 1.2), obj_v: (12.0, 5.0), obj_start: (150.0, 120.0), size: 48.0, bg_scale: 0.6 };
    let t = 10.5f32;
    let (ex, ey) = (150.0 + 12.0 * t + 23.5, 120.0 + 5.0 * t + 23.5);
    for with_mv in [true, false] {
        let (cx, cy, n) = framegen_centroid(&device, &queue, &steady, 12, with_mv);
        let err = ((cx - ex).powi(2) + (cy - ey).powi(2)).sqrt();
        let what = if with_mv { "exact motion vectors" } else { "zero motion vectors (optical flow only)" };
        eprintln!("FSR 3 frame gen, 12 frames, {what}: centroid ({cx:.1}, {cy:.1}), expected ({ex}, {ey}), error {err:.2} px, {n} object px");
        if with_mv {
            assert!(err < 3.0 && n > 1600);
        }
    }
}

struct GpuTimer {
    set: wgpu::QuerySet,
    resolve: wgpu::Buffer,
    read: wgpu::Buffer,
    period: f32,
}

impl GpuTimer {
    fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Option<Self> {
        let need = wgpu::Features::TIMESTAMP_QUERY | wgpu::Features::TIMESTAMP_QUERY_INSIDE_ENCODERS;
        if !device.features().contains(need) {
            return None;
        }
        Some(Self {
            set: device.create_query_set(&wgpu::QuerySetDescriptor { label: None, ty: wgpu::QueryType::Timestamp, count: 2 }),
            resolve: device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size: 16,
                usage: wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            }),
            read: device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size: 16,
                usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            period: queue.get_timestamp_period(),
        })
    }

    fn ms(&self, device: &wgpu::Device) -> f32 {
        self.read.slice(..).map_async(wgpu::MapMode::Read, |_| {});
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let t: [u64; 2] = {
            let d = self.read.slice(..).get_mapped_range().unwrap();
            bytemuck::pod_read_unaligned(&d[..16])
        };
        self.read.unmap();
        (t[1].saturating_sub(t[0])) as f32 * self.period / 1e6
    }
}

/// Median GPU (or wall, without timestamp queries) time of `run`.
fn time(device: &wgpu::Device, queue: &wgpu::Queue, mut run: impl FnMut(&mut wgpu::CommandEncoder)) -> (f32, &'static str) {
    let timer = GpuTimer::new(device, queue);
    let mut samples = Vec::new();
    for i in 0..30 {
        let mut enc = device.create_command_encoder(&Default::default());
        if let Some(t) = &timer {
            enc.write_timestamp(&t.set, 0);
        }
        run(&mut enc);
        if let Some(t) = &timer {
            enc.write_timestamp(&t.set, 1);
            enc.resolve_query_set(&t.set, 0..2, &t.resolve, 0);
            enc.copy_buffer_to_buffer(&t.resolve, 0, &t.read, 0, 16);
        }
        let start = Instant::now();
        queue.submit([enc.finish()]);
        let ms = match &timer {
            Some(t) => t.ms(device),
            None => {
                device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
                start.elapsed().as_secs_f32() * 1000.0
            }
        };
        if i >= 5 {
            samples.push(ms);
        }
    }
    samples.sort_by(f32::total_cmp);
    (samples[samples.len() / 2], if timer.is_some() { "GPU" } else { "wall" })
}

#[test]
fn timings_4k() {
    let Some((device, queue)) = device() else { return };
    let (dw, dh) = (3840u32, 2160u32);
    let (rw, rh) = (1920u32, 1080u32);
    let color = input_tex(&device, "color", (rw, rh), wgpu::TextureFormat::Rgba16Float);
    let mv = input_tex(&device, "mv", (rw, rh), wgpu::TextureFormat::Rg32Float);
    let out = output_tex(&device, "out", (dw, dh));
    let scene = Scene { bg_v: (1.37, 0.61), obj_v: (-3.3, 2.1), obj_start: (500.0, 300.0), size: 200.0, bg_scale: 1.0 };
    let (v, m) = scene.render(rw, rh, 0.0);
    upload_grey(&queue, &color, &v);
    upload_mv(&queue, &mv, &m, 1.0);

    let mut up = Fsr3Upscaler::new(&device, (rw, rh), (dw, dh)).unwrap();
    let mut first = true;
    let (up_ms, kind) = time(&device, &queue, |enc| {
        let inputs = Fsr3UpscaleInputs {
            color: &color.view,
            mv: &mv.view,
            depth: None,
            output: &out.view,
            reset: std::mem::take(&mut first),
            sharpness: None,
            frame_time_ms: 16.7,
        };
        up.encode(&device, &queue, enc, inputs);
    });
    let mut first = true;
    let (sharp_ms, _) = time(&device, &queue, |enc| {
        let inputs = Fsr3UpscaleInputs {
            color: &color.view,
            mv: &mv.view,
            depth: None,
            output: &out.view,
            reset: std::mem::take(&mut first),
            sharpness: Some(0.5),
            frame_time_ms: 16.7,
        };
        up.encode(&device, &queue, enc, inputs);
    });

    let current = input_tex(&device, "current", (dw, dh), wgpu::TextureFormat::Rgba16Float);
    let (v4, _) = scene.render(dw, dh, 0.0);
    upload_grey(&queue, &current, &v4);
    let mut fg = Fsr3FrameGen::new(&device, (dw, dh), (rw, rh)).unwrap();
    let mut first = true;
    let (fg_ms, _) = time(&device, &queue, |enc| {
        let inputs = Fsr3FrameGenInputs {
            current: &current.view,
            mv: &mv.view,
            depth: None,
            output: &out.view,
            reset: std::mem::take(&mut first),
            frame_time_ms: 16.7,
        };
        fg.encode(&device, &queue, enc, inputs);
    });
    eprintln!("{kind} time per frame (median of 25): FSR 3 upscale 1080p->4K {up_ms:.2} ms, with RCAS {sharp_ms:.2} ms; frame gen 4K {fg_ms:.2} ms");
}

/// Read mip 0 of any colour texture and decode every channel to f32.
fn read_any(device: &wgpu::Device, queue: &wgpu::Queue, tex: &wgpu::Texture) -> (usize, Vec<f32>) {
    use wgpu::TextureFormat as F;
    let format = tex.format();
    let bpp = format.block_copy_size(None).unwrap();
    let (w, h) = (tex.width(), tex.height());
    let bpr = (w * bpp).next_multiple_of(256);
    let buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: (bpr * h) as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut enc = device.create_command_encoder(&Default::default());
    enc.copy_texture_to_buffer(
        tex.as_image_copy(),
        wgpu::TexelCopyBufferInfo { buffer: &buf, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(bpr), rows_per_image: None } },
        wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
    );
    queue.submit([enc.finish()]);
    buf.slice(..).map_async(wgpu::MapMode::Read, |_| {});
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    let data = buf.slice(..).get_mapped_range().unwrap();
    let f16 = |b: &[u8]| crate::gpu::tests::f16_to_f32(u16::from_le_bytes([b[0], b[1]]));
    let (channels, size, dec): (usize, usize, &dyn Fn(&[u8]) -> f32) = match format {
        F::R8Unorm | F::Rg8Unorm | F::Rgba8Unorm => (bpp as usize, 1, &|b: &[u8]| b[0] as f32 / 255.0),
        F::R8Uint => (1, 1, &|b: &[u8]| b[0] as f32),
        F::R16Float | F::Rg16Float | F::Rgba16Float => (bpp as usize / 2, 2, &f16),
        F::Rg16Sint => (2, 2, &|b: &[u8]| i16::from_le_bytes([b[0], b[1]]) as f32),
        F::R32Float | F::Rg32Float | F::Rgba32Float => (bpp as usize / 4, 4, &|b: &[u8]| f32::from_le_bytes([b[0], b[1], b[2], b[3]])),
        F::R32Uint => (1, 4, &|b: &[u8]| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f32),
        f => panic!("read_any: {f:?}"),
    };
    let mut out = Vec::with_capacity((w * h) as usize * channels);
    for y in 0..h {
        for x in 0..w {
            let o = (y * bpr + x * bpp) as usize;
            for c in 0..channels {
                out.push(dec(&data[o + c * size..]));
            }
        }
    }
    (channels, out)
}

fn stats(name: &str, (channels, v): (usize, Vec<f32>)) {
    for c in 0..channels {
        let it = v.iter().skip(c).step_by(channels);
        let (mut lo, mut hi, mut sum, mut n, mut nan) = (f32::MAX, f32::MIN, 0f64, 0usize, 0usize);
        for &x in it {
            if !x.is_finite() {
                nan += 1;
                continue;
            }
            lo = lo.min(x);
            hi = hi.max(x);
            sum += x as f64;
            n += 1;
        }
        eprintln!("  {name}[{c}]: min {lo:.4} max {hi:.4} mean {:.4} non-finite {nan}", sum / n.max(1) as f64);
    }
}

#[test]
#[ignore = "diagnostic: dumps FSR 3 upscaler internals"]
fn upscaler_internals() {
    let Some((device, queue)) = device() else { return };
    let (dw, dh) = (640u32, 360u32);
    let (rw, rh) = (320u32, 180u32);
    let scene = Scene { bg_v: (2.0, 0.0), obj_v: (2.0, 0.0), obj_start: (300.0, 100.0), size: 80.0, bg_scale: 1.0 };
    let mut fsr = Fsr3Upscaler::new(&device, (rw, rh), (dw, dh)).unwrap();
    let color = input_tex(&device, "color", (rw, rh), wgpu::TextureFormat::Rgba16Float);
    let mv = input_tex(&device, "mv", (rw, rh), wgpu::TextureFormat::Rg32Float);
    let out = output_tex(&device, "out", (dw, dh));
    let show: Vec<u32> = std::env::var("FSR3_FRAMES").ok().map(|v| v.split(',').filter_map(|x| x.parse().ok()).collect()).unwrap_or(vec![0, 1, 2]);
    for f in 0..=*show.iter().max().unwrap() {
        let (full, _) = scene.render(dw, dh, f as f32);
        upload_grey(&queue, &color, &downsample(&full, dw, dh));
        upload_mv(&queue, &mv, &render_motion(&scene, rw, rh, f as f32, 0.5), 0.5);
        let mut enc = device.create_command_encoder(&Default::default());
        let inputs = Fsr3UpscaleInputs { color: &color.view, mv: &mv.view, depth: None, output: &out.view, reset: f == 0, sharpness: None, frame_time_ms: 16.7 };
        fsr.encode(&device, &queue, &mut enc, inputs);
        queue.submit([enc.finish()]);
        if !show.contains(&f) {
            continue;
        }
        eprintln!("frame {f}");
        stats("color", read_any(&device, &queue, &color.texture));
        stats("output", read_any(&device, &queue, &out.texture));
        for (name, tex) in fsr.debug_images() {
            stats(name, read_any(&device, &queue, tex));
        }
    }
}

#[test]
#[ignore = "diagnostic: runs a SPIR-V file from $FSR3_TEST_SPV through the executor"]
fn passthrough_smoke() {
    let Some((device, queue)) = device() else { return };
    let bytes = std::fs::read(std::env::var("FSR3_TEST_SPV").unwrap()).unwrap();
    let mut sh = exec::Shader::load(&device, "smoke", &bytes).unwrap();
    eprintln!("{:?}", sh.reflection());
    let mut ex = exec::Exec::new(&device);
    let input = input_tex(&device, "in", (16, 16), wgpu::TextureFormat::Rgba16Float);
    upload_grey(&queue, &input, &vec![0.5; 256]);
    let out = output_tex(&device, "out", (16, 16));
    #[repr(C)]
    #[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
    struct C {
        size: [i32; 2],
        value: f32,
        pad: f32,
    }
    let mut enc = device.create_command_encoder(&Default::default());
    let cb = ex.constants(&C { size: [16, 16], value: 0.75, pad: 0.0 });
    let table = [("cbT", exec::Res::Cb(cb)), ("r_in", exec::Res::View(&input.view)), ("rw_out", exec::Res::View(&out.view))];
    ex.dispatch(&mut enc, &mut sh, &table, (2, 2, 1));
    ex.flush(&queue);
    queue.submit([enc.finish()]);
    stats("out", read_any(&device, &queue, &out.texture));
}

#[test]
#[ignore = "diagnostic: per-frame PSNR for a few motions"]
fn upscaler_psnr_curve() {
    let Some((device, queue)) = device() else { return };
    let (dw, dh) = (960u32, 540u32);
    let (rw, rh) = (480u32, 270u32);
    for (label, scene) in [
        ("static", Scene { bg_v: (0.0, 0.0), obj_v: (0.0, 0.0), obj_start: (500.0, 200.0), size: 130.0, bg_scale: 1.0 }),
        ("pan", Scene { bg_v: (1.37, 0.61), obj_v: (1.37, 0.61), obj_start: (500.0, 200.0), size: 130.0, bg_scale: 1.0 }),
        ("int pan", Scene { bg_v: (2.0, 0.0), obj_v: (2.0, 0.0), obj_start: (500.0, 200.0), size: 130.0, bg_scale: 1.0 }),
        ("half pan", Scene { bg_v: (1.0, 0.0), obj_v: (1.0, 0.0), obj_start: (500.0, 200.0), size: 130.0, bg_scale: 1.0 }),
        ("pan+object", Scene { bg_v: (1.37, 0.61), obj_v: (-3.3, 2.1), obj_start: (500.0, 200.0), size: 130.0, bg_scale: 1.0 }),
    ] {
        let mut fsr = Fsr3Upscaler::new(&device, (rw, rh), (dw, dh)).unwrap();
        let color = input_tex(&device, "color", (rw, rh), wgpu::TextureFormat::Rgba16Float);
        let mv = input_tex(&device, "mv", (rw, rh), wgpu::TextureFormat::Rg32Float);
        let out = output_tex(&device, "out", (dw, dh));
        let mut line = String::new();
        let mut shift_line = String::new();
        let mut prev_out: Option<Vec<f32>> = None;
        let mut bil = 0.0;
        for f in 0..16u32 {
            let (full, _) = scene.render(dw, dh, f as f32);
            let low = downsample(&full, dw, dh);
            upload_grey(&queue, &color, &low);
            upload_mv(&queue, &mv, &render_motion(&scene, rw, rh, f as f32, 0.5), 0.5);
            let mut enc = device.create_command_encoder(&Default::default());
            let inputs = Fsr3UpscaleInputs {
                color: &color.view,
                mv: &mv.view,
                depth: None,
                output: &out.view,
                reset: f == 0,
                sharpness: None,
                frame_time_ms: 16.7,
            };
            fsr.encode(&device, &queue, &mut enc, inputs);
            queue.submit([enc.finish()]);
            let o = grey(&read_rgba16f(&device, &queue, &out));
            let p = psnr(&o, &full);
            if label == "int pan" {
                if let Some(prev) = &prev_out {
                    // out(t) vs out(t-1) moved 2 px right, interior only.
                    let (mut a, mut b) = (Vec::new(), Vec::new());
                    for y in 8..dh - 8 {
                        for x in 80..dw - 8 {
                            a.push(o[(y * dw + x) as usize]);
                            b.push(prev[(y * dw + x - 2) as usize]);
                        }
                    }
                    shift_line += &format!(" {:.1}", psnr(&a, &b));
                }
                prev_out = Some(o.clone());
            }
            if let (Ok(dir), 15) = (std::env::var("OPEN4K_DUMP"), f) {
                let png = |v: &[f32], name: &str| {
                    let px: Vec<u8> = v.iter().map(|x| (x.clamp(0.0, 1.0) * 255.0) as u8).collect();
                    image::save_buffer(format!("{dir}/{name}.png"), &px, dw, dh, image::ExtendedColorType::L8).unwrap();
                };
                let tag = label.replace(' ', "_");
                png(&o, &format!("fsr3_{tag}_out"));
                png(&full, &format!("fsr3_{tag}_gt"));
                let err: Vec<f32> = o.iter().zip(&full).map(|(a, b)| 0.5 + (a - b) * 4.0).collect();
                png(&err, &format!("fsr3_{tag}_err"));
            }
            let interior = |v: &[f32]| -> Vec<f32> {
                (0..dh).flat_map(|y| (64..dw - 64).map(move |x| (y * dw + x) as usize)).map(|i| v[i]).collect()
            };
            let pi = psnr(&interior(&o), &interior(&full));
            line += &format!(" {p:.1}/{pi:.1}");
            bil = psnr(&bilinear(&low, rw, rh, dw, dh), &full);
        }
        eprintln!("{label:>10}: bilinear {bil:.1} | FSR 3 per frame:{line}");
        if !shift_line.is_empty() {
            eprintln!("            out(t) vs shifted out(t-1):{shift_line}");
        }
    }
}
