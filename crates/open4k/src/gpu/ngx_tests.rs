//! Headless DLSS tests: upscaling quality against a high-resolution ground
//! truth, and DLSS frame generation placing a moving object correctly.
//! Skipped without an NVIDIA RTX GPU or without the DLSS libraries.

use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use super::tests::{bright_centroid, dump, frame, nv12_scene, read_final, value_noise};
use super::*;
use crate::config::{ColorSettings, EnhanceSettings, FrameGen, FrameGenEngine, Upscaler};

/// NGX isn't thread-safe and initialises once per process: share one device
/// and run the NGX tests one at a time.
fn ngx_device() -> Option<(wgpu::Device, wgpu::Queue)> {
    static DEV: OnceLock<Option<(wgpu::Device, wgpu::Queue)>> = OnceLock::new();
    DEV.get_or_init(|| {
        let g = device::create(true).ok()?;
        let info = ngx::init(&g.device, g.caps.ngx_extensions);
        info.error.is_none().then_some((g.device, g.queue))
    })
    .clone()
}

static SERIAL: Mutex<()> = Mutex::new(());

/// High-resolution test image: non-periodic detail down to 2 px at 1080p
/// (finer than 540p can hold), plus hard-edged shapes. Periodic patterns are
/// avoided on purpose: block matching can't tell their phase apart.
fn hires_luma(x: f32, y: f32, pan: (f32, f32)) -> f32 {
    let (x, y) = (x - pan.0, y - pan.1);
    let fine = value_noise(x * 2.0, y * 2.0, 3);
    let coarse = value_noise(x * 0.25, y * 0.25, 5);
    let disc = {
        let (dx, dy) = (x - 900.0, y - 520.0);
        if dx * dx + dy * dy < 160.0 * 160.0 { 1.0 } else { 0.0 }
    };
    let bar = if (x - 400.0).abs() < 3.0 || (y - 300.0).abs() < 2.0 { 1.0 } else { 0.0 };
    (0.15 + 0.5 * fine * coarse.mul_add(0.8, 0.4) + 0.2 * disc + 0.4 * bar).clamp(0.0, 1.0)
}

/// Render the scene at (w, h) covering the 1920×1080 reference frame, box
/// filtering each output pixel over its footprint.
fn render_scene(w: u32, h: u32, pan: (f32, f32)) -> Vec<u8> {
    let s = 1920.0 / w as f32;
    let taps = (s.ceil() as u32).max(1) * 2;
    let mut out = vec![0u8; (w * h) as usize];
    for j in 0..h {
        for i in 0..w {
            let mut acc = 0.0;
            for b in 0..taps {
                for a in 0..taps {
                    let x = (i as f32 + (a as f32 + 0.5) / taps as f32) * s;
                    let y = (j as f32 + (b as f32 + 0.5) / taps as f32) * s;
                    acc += hires_luma(x, y, pan);
                }
            }
            out[(j * w + i) as usize] = (16.0 + 219.0 * acc / (taps * taps) as f32).round() as u8;
        }
    }
    out
}

fn psnr(img: &super::readback::Image, truth: &[u8], border: u32) -> f64 {
    let (w, h) = (img.width, img.height);
    let mut se = 0f64;
    let mut n = 0f64;
    for y in border..h - border {
        for x in border..w - border {
            let got = img.rgba[((y * w + x) * 4) as usize] as f64;
            // Limited-range luma 16..235 → full-range RGB.
            let want = ((truth[(y * w + x) as usize] as f64 - 16.0) * 255.0 / 219.0).clamp(0.0, 255.0);
            se += (got - want) * (got - want);
            n += 1.0;
        }
    }
    10.0 * (255.0f64 * 255.0 / (se / n)).log10()
}

fn read_rg32f(device: &wgpu::Device, queue: &wgpu::Queue, tex: &Tex) -> Vec<[f32; 2]> {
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
            let f = |i: usize| f32::from_le_bytes(data[o + i..o + i + 4].try_into().unwrap());
            out.push([f(0), f(4)]);
        }
    }
    out
}

fn limited_frame<'a>(w: u32, h: u32, y: &'a [u8], uv: &'a [u8]) -> FrameData<'a> {
    let mut f = frame(w, h, y, uv);
    f.colorimetry.full_range = false;
    f
}

#[test]
fn dlss_upscaling_is_aligned_and_sharp() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let Some((device, queue)) = ngx_device() else {
        eprintln!("DLSS not available, skipping");
        return;
    };
    let (lw, lh) = (960, 540);
    let (hw, hh) = (1920, 1080);
    let frames = 24;
    // Sub-pixel pan per frame so successive frames sample different phases.
    let pan_at = |k: u32| (k as f32 * 1.37, k as f32 * 0.61);
    let uv = vec![128u8; (lw * lh / 2) as usize];
    let low: Vec<Vec<u8>> = (0..frames).map(|k| render_scene(lw, lh, pan_at(k))).collect();
    let truth = render_scene(hw, hh, pan_at(frames - 1));

    let color = ColorSettings::default();
    let mut results = Vec::new();
    for up in [Upscaler::Dlss, Upscaler::Fsr1, Upscaler::Lanczos, Upscaler::Bilinear] {
        let mut p = Processor::new(device.clone(), queue.clone());
        let enh = EnhanceSettings { upscaler: up, sharpness: 0.0, framegen: FrameGen::Off, ..Default::default() };
        let t0 = Instant::now();
        for (k, y) in low.iter().enumerate() {
            let meta = FrameMeta { arrival: t0 + Duration::from_millis(16 * k as u64), seq: k as u64, clock_ns: None };
            p.push_frame(&limited_frame(lw, lh, y, &uv), meta, &color, &enh);
            assert!(p.render(None, (hw, hh), &enh));
        }
        if up == Upscaler::Dlss {
            let mv = read_rg32f(&device, &queue, p.mv.as_ref().unwrap());
            let (dx, dy) = (pan_at(frames - 1).0 - pan_at(frames - 2).0, pan_at(frames - 1).1 - pan_at(frames - 2).1);
            let want = (-dx * lw as f32 / hw as f32, -dy * lh as f32 / hh as f32);
            let n = mv.len() as f32;
            let mean = mv.iter().fold((0.0, 0.0), |a, v| (a.0 + v[0] / n, a.1 + v[1] / n));
            let rms = (mv.iter().map(|v| (v[0] - want.0).powi(2) + (v[1] - want.1).powi(2)).sum::<f32>() / n).sqrt();
            eprintln!("motion vectors: mean ({:.3}, {:.3}), want ({:.3}, {:.3}), rms error {rms:.3} px", mean.0, mean.1, want.0, want.1);
            assert!(rms < 0.25, "exported motion vectors off by {rms:.3} px rms");
        }
        let img = read_final(&mut p);
        dump(&img, &format!("upscale_{up:?}"));
        let db = psnr(&img, &truth, 24);
        eprintln!("{up:?}: {db:.2} dB  {}", p.stats.upscaler_note);
        if up == Upscaler::Dlss {
            assert!(p.stats.upscaler_note.starts_with("DLSS"), "DLSS did not run: {}", p.stats.upscaler_note);
        }
        results.push((up, db));
    }
    // Without camera jitter DLSS only gains detail from the content's own
    // sub-pixel motion, so it isn't guaranteed to beat FSR 1 on every scene.
    // It must be aligned (a misregistered image scores below bilinear) and at
    // least as good as Lanczos.
    let db = |u: Upscaler| results.iter().find(|r| r.0 == u).unwrap().1;
    assert!(db(Upscaler::Dlss) > db(Upscaler::Bilinear) + 1.0, "DLSS {:.2} dB vs bilinear {:.2} dB", db(Upscaler::Dlss), db(Upscaler::Bilinear));
    assert!(db(Upscaler::Dlss) > db(Upscaler::Lanczos) - 0.5, "DLSS {:.2} dB vs Lanczos {:.2} dB", db(Upscaler::Dlss), db(Upscaler::Lanczos));
}

/// Frames of the moving-object scene from the built-in interpolation test,
/// continued for `n` frames: the square moves +40, +16 per frame and the
/// background pans +10, +4.
fn moving_object(w: u32, h: u32, n: u32) -> Vec<(Vec<u8>, Vec<u8>)> {
    (0..n).map(|k| nv12_scene(w, h, 120 + 40 * k, 100 + 16 * k, 48, (10.0 * k as f32, 4.0 * k as f32))).collect()
}

fn run_dlssg(mult: FrameGen, checks: &[(f32, f32, f32)]) {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let Some((device, queue)) = ngx_device() else {
        eprintln!("DLSS not available, skipping");
        return;
    };
    if !ngx::info().dlssg {
        eprintln!("DLSS frame generation not available, skipping");
        return;
    }
    let want = mult.multiplier().unwrap();
    if want > ngx::info().mfg_max + 1 {
        eprintln!("{want}× needs multi-frame generation, skipping");
        return;
    }
    let (w, h) = (640, 360);
    let mut p = Processor::new(device, queue);
    p.set_vendor_frames(want - 1);
    let enh = EnhanceSettings {
        upscaler: Upscaler::Bilinear,
        sharpness: 0.0,
        framegen: mult,
        framegen_engine: FrameGenEngine::Dlss,
        ..Default::default()
    };
    let color = ColorSettings::default();
    let frames = moving_object(w, h, 6);
    let t0 = Instant::now();
    for (k, (y, uv)) in frames.iter().enumerate() {
        let meta = FrameMeta { arrival: t0 + Duration::from_millis(33 * k as u64), seq: k as u64, clock_ns: None };
        p.push_frame(&frame(w, h, y, uv), meta, &color, &enh);
        assert!(p.render(None, (w, h), &enh));
    }
    assert!(p.stats.framegen_note.starts_with("DLSS"), "frame generation note: {}", p.stats.framegen_note);
    // The last two real frames have the square's top-left at
    // (120+40·4, 100+16·4) and (120+40·5, 100+16·5); its centre is +24.
    // Real frames: the newest, and the older one at phase 0.
    for (phase, ex, ey) in [(None, 344.0f32, 204.0f32), (Some(0.0), 304.0, 188.0)] {
        assert!(p.render(phase, (w, h), &enh));
        let img = read_final(&mut p);
        let c = bright_centroid(&img);
        eprintln!("real frame {phase:?}: centroid {c:?}, expected ({ex}, {ey})");
        let (cx, cy) = c.expect("real frame visible");
        assert!((cx - ex).abs() < 2.0 && (cy - ey).abs() < 2.0);
    }
    for &(t, ex, ey) in checks {
        assert!(p.render(Some(t), (w, h), &enh));
        let img = read_final(&mut p);
        dump(&img, &format!("dlssg_{want}x_{t}"));
        let (cx, cy) = bright_centroid(&img).expect("object visible");
        let err = ((cx - ex).powi(2) + (cy - ey).powi(2)).sqrt();
        eprintln!("DLSS FG {want}× t={t}: centroid ({cx:.1}, {cy:.1}), expected ({ex}, {ey}), error {err:.1} px");
        // DLSS-G doesn't space multi-frame output exactly linearly; allow a
        // few pixels on a 43 px move.
        assert!(err < 6.0, "t={t}: got ({cx}, {cy}) want ({ex}, {ey})");
    }
}

#[test]
fn dlss_framegen_2x_places_object_midway() {
    // Between centres (304, 188) and (344, 204).
    run_dlssg(FrameGen::X2, &[(0.5, 324.0, 196.0)]);
}

#[test]
fn dlss_framegen_4x_places_objects_evenly() {
    run_dlssg(FrameGen::X4, &[(0.25, 314.0, 192.0), (0.5, 324.0, 196.0), (0.75, 334.0, 200.0)]);
}
