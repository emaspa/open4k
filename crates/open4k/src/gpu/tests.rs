//! Headless GPU tests: run real frames through the compute pipeline and
//! check the output numerically. Skipped (with a message) without a GPU.

use std::time::Instant;

use super::readback::Readback;
use super::*;
use crate::config::{ColorSettings, EnhanceSettings, FrameGen, Upscaler};

pub(crate) fn headless_device() -> Option<(wgpu::Device, wgpu::Queue)> {
    match device::create(false) {
        Ok(g) => Some((g.device, g.queue)),
        Err(e) => {
            eprintln!("no GPU: {e:#}");
            None
        }
    }
}

fn hash(i: i64, j: i64, seed: u32) -> f32 {
    let mut h = (i as u32).wrapping_mul(374761393) ^ (j as u32).wrapping_mul(668265263) ^ seed.wrapping_mul(2246822519);
    h = (h ^ (h >> 13)).wrapping_mul(1274126177);
    ((h ^ (h >> 16)) & 0xffff) as f32 / 65535.0
}

/// Multi-octave value noise in [0, 1] at continuous position (x, y).
pub(super) fn value_noise(x: f32, y: f32, seed: u32) -> f32 {
    let mut acc = 0.0;
    let mut norm = 0.0;
    for (o, cell) in [32.0f32, 16.0, 8.0, 4.0].into_iter().enumerate() {
        let (fx, fy) = (x / cell, y / cell);
        let (ix, iy) = (fx.floor(), fy.floor());
        let (tx, ty) = (fx - ix, fy - iy);
        let s = seed + o as u32 * 101;
        let (ix, iy) = (ix as i64, iy as i64);
        let a = hash(ix, iy, s) * (1.0 - tx) + hash(ix + 1, iy, s) * tx;
        let b = hash(ix, iy + 1, s) * (1.0 - tx) + hash(ix + 1, iy + 1, s) * tx;
        let amp = cell / 32.0;
        acc += (a * (1.0 - ty) + b * ty) * amp;
        norm += amp;
    }
    acc / norm
}

/// NV12 frame: textured background panned by `pan`, plus a brighter
/// textured square whose top-left corner is at (sx, sy).
pub(super) fn nv12_scene(w: u32, h: u32, sx: u32, sy: u32, size: u32, pan: (f32, f32)) -> (Vec<u8>, Vec<u8>) {
    let mut y = vec![0u8; (w * h) as usize];
    for j in 0..h {
        for i in 0..w {
            let v = value_noise(i as f32 - pan.0, j as f32 - pan.1, 1);
            y[(j * w + i) as usize] = (40.0 + v * 70.0) as u8;
        }
    }
    for j in sy..(sy + size).min(h) {
        for i in sx..(sx + size).min(w) {
            let v = value_noise((i - sx) as f32, (j - sy) as f32, 7);
            y[(j * w + i) as usize] = (195.0 + v * 55.0) as u8;
        }
    }
    (y, vec![128u8; (w * h / 2) as usize])
}

fn nv12_square(w: u32, h: u32, sx: u32, sy: u32, size: u32) -> (Vec<u8>, Vec<u8>) {
    nv12_scene(w, h, sx, sy, size, (0.0, 0.0))
}

pub(super) fn frame<'a>(w: u32, h: u32, y: &'a [u8], uv: &'a [u8]) -> FrameData<'a> {
    FrameData {
        format: PixFmt::Nv12,
        width: w,
        height: h,
        planes: vec![(y, w), (uv, w)],
        colorimetry: Colorimetry { matrix: Matrix::Bt709, full_range: true, transfer: Transfer::Sdr },
    }
}

pub(super) fn read_final(p: &mut Processor) -> super::readback::Image {
    let tex = p.final_texture().unwrap();
    let mut rb: Readback<()> = Readback::new(p.device(), tex.width, tex.height, 1);
    let mut enc = p.device().create_command_encoder(&Default::default());
    assert!(rb.enqueue(&mut enc, tex, ()));
    p.queue().submit([enc.finish()]);
    rb.after_submit();
    rb.collect(p.device(), true).pop().unwrap().1
}

pub(super) fn dump(img: &super::readback::Image, name: &str) {
    if let Ok(dir) = std::env::var("OPEN4K_DUMP") {
        let path = std::path::Path::new(&dir).join(format!("{name}.png"));
        image::save_buffer(&path, &img.rgba, img.width, img.height, image::ExtendedColorType::Rgba8).unwrap();
    }
}

/// Centroid (x) of bright pixels.
pub(super) fn bright_centroid(img: &super::readback::Image) -> Option<(f32, f32)> {
    let (mut sx, mut sy, mut n) = (0f64, 0f64, 0f64);
    for y in 0..img.height {
        for x in 0..img.width {
            let v = img.rgba[((y * img.width + x) * 4) as usize];
            if v > 160 {
                sx += x as f64;
                sy += y as f64;
                n += 1.0;
            }
        }
    }
    (n > 0.0).then(|| ((sx / n) as f32, (sy / n) as f32))
}

#[test]
fn convert_and_scale_all_modes() {
    let Some((device, queue)) = headless_device() else {
        eprintln!("no GPU adapter, skipping");
        return;
    };
    let mut p = Processor::new(device, queue);
    let (w, h) = (320, 180);
    let (y, uv) = nv12_square(w, h, 100, 60, 40);
    let meta = FrameMeta { arrival: Instant::now(), seq: 0, clock_ns: None };
    let mut enh = EnhanceSettings::default();
    p.push_frame(&frame(w, h, &y, &uv), meta, &ColorSettings::default(), &enh);
    for up in Upscaler::ALL {
        enh.upscaler = up;
        for size in [(640, 360), (1280, 720), (160, 90), (320, 180)] {
            assert!(p.render(None, size, &enh));
            let img = read_final(&mut p);
            assert_eq!((img.width, img.height), size);
            let (cx, cy) = bright_centroid(&img).expect("square visible");
            let sx = size.0 as f32 / w as f32;
            // square centre is at (120, 80) in source pixels
            assert!((cx - 120.0 * sx).abs() < 3.0 * sx.max(1.0), "{up:?} {size:?}: cx={cx}");
            assert!((cy - 80.0 * sx).abs() < 3.0 * sx.max(1.0), "{up:?} {size:?}: cy={cy}");
            // background grey ≈ 60–77 full-range luma
            let bg = img.rgba[(4 * (5 * img.width + 5)) as usize];
            assert!((30..=120).contains(&bg), "{up:?}: background {bg}");
        }
    }
}

#[test]
fn frame_generation_places_object_midway() {
    let Some((device, queue)) = headless_device() else {
        eprintln!("no GPU adapter, skipping");
        return;
    };
    let mut p = Processor::new(device, queue);
    let (w, h) = (640, 360);
    let mut enh = EnhanceSettings { framegen: FrameGen::X2, upscaler: Upscaler::Bilinear, sharpness: 0.0, ..Default::default() };
    let color = ColorSettings::default();
    let (y0, uv0) = nv12_scene(w, h, 200, 150, 48, (0.0, 0.0));
    let (y1, uv1) = nv12_scene(w, h, 240, 166, 48, (10.0, 4.0)); // moved +40, +16, background pans too
    p.push_frame(&frame(w, h, &y0, &uv0), FrameMeta { arrival: Instant::now(), seq: 0, clock_ns: None }, &color, &enh);
    p.push_frame(&frame(w, h, &y1, &uv1), FrameMeta { arrival: Instant::now(), seq: 1, clock_ns: None }, &color, &enh);
    assert!(p.has_motion());
    enh.show_motion = true;
    assert!(p.render(Some(0.5), (w, h), &enh));
    dump(&read_final(&mut p), "flow");
    enh.show_motion = false;

    for (t, ex, ey) in [(0.5f32, 244.0f32, 182.0f32), (0.25, 234.0, 178.0), (0.75, 254.0, 186.0)] {
        assert!(p.render(Some(t), (w, h), &enh));
        let img = read_final(&mut p);
        dump(&img, &format!("interp_{t}"));
        let (cx, cy) = bright_centroid(&img).unwrap();
        eprintln!("t={t}: centroid ({cx:.1}, {cy:.1}), expected ({ex}, {ey})");
        assert!((cx - ex).abs() < 3.0 && (cy - ey).abs() < 3.0, "t={t}: got ({cx}, {cy}) want ({ex}, {ey})");
    }


    // Without frame generation the newest frame is shown.
    enh.framegen = FrameGen::Off;
    assert!(p.render(None, (w, h), &enh));
    let (cx, _) = bright_centroid(&read_final(&mut p)).unwrap();
    assert!((cx - 263.5).abs() < 2.0, "newest frame centroid {cx}");
}

pub(crate) fn f16_to_f32(h: u16) -> f32 {
    let s = ((h >> 15) & 1) as u32;
    let e = ((h >> 10) & 0x1f) as i32;
    let m = (h & 0x3ff) as u32;
    let v = if e == 0 {
        (m as f32) * 2f32.powi(-24)
    } else if e == 31 {
        f32::INFINITY
    } else {
        (1.0 + m as f32 / 1024.0) * 2f32.powi(e - 15)
    };
    if s == 1 { -v } else { v }
}

/// Read an rgba16float texture back as f32 RGBA.
pub(crate) fn read_rgba16f(device: &wgpu::Device, queue: &wgpu::Queue, tex: &Tex) -> Vec<[f32; 4]> {
    let bpr = (tex.width * 8).next_multiple_of(256);
    let buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: (bpr * tex.height) as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut enc = device.create_command_encoder(&Default::default());
    enc.copy_texture_to_buffer(
        tex.texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo { buffer: &buf, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(bpr), rows_per_image: None } },
        wgpu::Extent3d { width: tex.width, height: tex.height, depth_or_array_layers: 1 },
    );
    queue.submit([enc.finish()]);
    buf.slice(..).map_async(wgpu::MapMode::Read, |_| {});
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    let data = buf.slice(..).get_mapped_range().unwrap();
    let mut out = Vec::new();
    for y in 0..tex.height {
        for x in 0..tex.width {
            let o = (y * bpr + x * 8) as usize;
            let mut px = [0f32; 4];
            for c in 0..4 {
                px[c] = f16_to_f32(u16::from_le_bytes([data[o + c * 2], data[o + c * 2 + 1]]));
            }
            out.push(px);
        }
    }
    out
}

#[test]
#[ignore = "diagnostic: prints motion fields"]
fn dump_motion_fields_along_object_row() {
    let Some((device, queue)) = headless_device() else { return };
    let mut p = Processor::new(device, queue);
    let (w, h) = (640, 360);
    let enh = EnhanceSettings { framegen: FrameGen::X2, upscaler: Upscaler::Bilinear, sharpness: 0.0, ..Default::default() };
    let color = ColorSettings::default();
    let (y0, uv0) = nv12_scene(w, h, 200, 150, 48, (0.0, 0.0));
    let (y1, uv1) = nv12_scene(w, h, 240, 166, 48, (10.0, 4.0));
    p.push_frame(&frame(w, h, &y0, &uv0), FrameMeta { arrival: Instant::now(), seq: 0, clock_ns: None }, &color, &enh);
    p.push_frame(&frame(w, h, &y1, &uv1), FrameMeta { arrival: Instant::now(), seq: 1, clock_ns: None }, &color, &enh);
    p.render(Some(0.5), (w, h), &enh);
    let m = p.motion.as_ref().unwrap();
    let gw = m.fwd.width as usize;
    let fwd = read_rgba16f(p.device(), p.queue(), &m.fwd);
    let bwd = read_rgba16f(p.device(), p.queue(), &m.bwd);
    let vt = read_rgba16f(p.device(), p.queue(), &m.vt);
    let row = 182 / 4;
    eprintln!("   x |      F01        |      F10        |   Vt (sad)");
    for gx in (184 / 4)..(304 / 4) {
        let i = row * gw + gx;
        eprintln!(
            "{:4} | {:6.1} {:6.1}   | {:6.1} {:6.1}   | {:6.1} {:6.1} ({:.3})",
            gx * 4 + 2, fwd[i][0], fwd[i][1], bwd[i][0], bwd[i][1], vt[i][0], vt[i][1], vt[i][2]
        );
    }
}

/// FSR 3 upscaling and FSR 3 frame generation through the app's temporal
/// stage: 320×180 upscaled to 640×360, an object moving +20, +8 source px per
/// frame (+40, +16 at output size).
#[test]
fn fsr3_through_processor_places_generated_frame_midway() {
    use crate::config::FrameGenEngine;
    let Some((device, queue)) = headless_device() else { return };
    if !fsr3::supported(&device) {
        eprintln!("FSR 3 not supported on this device, skipping");
        return;
    }
    let (w, h) = (320, 180);
    let (ow, oh) = (640, 360);
    let mut p = Processor::new(device, queue);
    p.set_vendor_frames(1);
    let enh = EnhanceSettings {
        upscaler: Upscaler::Fsr3,
        sharpness: 0.0,
        framegen: FrameGen::X2,
        framegen_engine: FrameGenEngine::Fsr3,
        ..Default::default()
    };
    let color = ColorSettings::default();
    let t0 = Instant::now();
    let n = 6u32;
    for k in 0..n {
        let (y, uv) = nv12_scene(w, h, 40 + 20 * k, 40 + 8 * k, 24, (5.0 * k as f32, 2.0 * k as f32));
        let meta = FrameMeta { arrival: t0 + std::time::Duration::from_millis(33 * k as u64), seq: k as u64, clock_ns: None };
        p.push_frame(&frame(w, h, &y, &uv), meta, &color, &enh);
        assert!(p.render(None, (ow, oh), &enh));
    }
    assert!(p.stats.upscaler_note.starts_with("FSR 3"), "upscaler note: {}", p.stats.upscaler_note);
    assert!(p.stats.framegen_note.starts_with("FSR 3"), "frame generation note: {}", p.stats.framegen_note);
    // Object centres at output size for the last two frames.
    let centre = |k: u32| (2.0 * (40.0 + 20.0 * k as f32 + 12.0), 2.0 * (40.0 + 8.0 * k as f32 + 12.0));
    let (older, newest) = (centre(n - 2), centre(n - 1));
    for (phase, want) in [(None, newest), (Some(0.0), older), (Some(0.5), ((older.0 + newest.0) / 2.0, (older.1 + newest.1) / 2.0))] {
        assert!(p.render(phase, (ow, oh), &enh));
        let img = read_final(&mut p);
        dump(&img, &format!("fsr3_proc_{phase:?}"));
        let (cx, cy) = bright_centroid(&img).expect("object visible");
        let err = ((cx - want.0).powi(2) + (cy - want.1).powi(2)).sqrt();
        // A cross-fade also centres on the midpoint but leaves only the
        // overlap of the two squares bright; a real in-between frame keeps
        // the whole 48×48 object.
        let bright = img.rgba.chunks(4).filter(|p| p[0] > 160).count();
        eprintln!("FSR 3 phase {phase:?}: centroid ({cx:.1}, {cy:.1}), expected ({}, {}), error {err:.1} px, {bright} bright px", want.0, want.1);
        assert!(err < 4.0, "phase {phase:?}: got ({cx}, {cy}) want {want:?}");
        assert!(bright > 1800, "phase {phase:?}: only {bright} bright pixels, looks like a cross-fade");
    }
}
