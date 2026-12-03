//! Per-source-frame stage for temporal upscalers and vendor frame generation.
//!
//! DLSS and FSR 3 must run exactly once per captured frame (they keep a
//! history), and DLSS / FSR 3 frame generation produce their in-between
//! frames at fixed phases from two upscaled frames. So when either is in
//! use, every captured frame is upscaled to the output size as it arrives,
//! the generated frames are made right after, and repaints only pick a
//! frame and sharpen it.
//!
//! The output size comes from the last repaint (`Processor::target`).

use super::{ngx, Processor, Tex, RGB_FORMAT};
use crate::config::{EnhanceSettings, FrameGenEngine, Upscaler};

pub(super) struct Temporal {
    pub size: (u32, u32),
    pub src: (u32, u32),
    /// Upscaled real frames, indexed like `Processor::slots`.
    real: Vec<Tex>,
    real_seq: [Option<u64>; 3],
    /// Generated frames between the older and the newest real frame.
    gen_frames: Vec<Tex>,
    gen_count: u32,
    gen_for: Option<u64>,
    /// Built-in interpolation at output size (temporal upscaler + built-in frame generation).
    pub mid: Tex,
    dlss: Option<ngx::Dlss>,
    dlss_failed: bool,
    dlssg: Option<ngx::DlssG>,
    dlssg_failed: bool,
    /// The DLSS frame generator has seen at least one frame since a reset.
    dlssg_primed: bool,
    #[cfg(feature = "fsr3")]
    fsr3_up: Option<super::fsr3::Fsr3Upscaler>,
    #[cfg(feature = "fsr3")]
    fsr3_fg: Option<super::fsr3::Fsr3FrameGen>,
    /// The upscaler's history matches the frame before the newest one.
    up_primed: bool,
}

/// Which frame a repaint shows.
pub(super) enum Pick<'a> {
    Frame(&'a Tex),
    /// Built-in interpolation between two upscaled frames at phase t.
    Interp { older: usize, newest: usize, t: f32 },
}

/// A texture that DLSS / FSR 3 write with raw Vulkan commands. wgpu can't see
/// those writes, and it zero-fills a texture it believes was never written
/// right before its first read, wiping the vendor output. Writing zeros
/// through the queue once marks it initialised. (An encoder clear_texture
/// does not survive the raw writes; a queue write does.)
fn external_tex(device: &wgpu::Device, queue: &wgpu::Queue, label: &str, (w, h): (u32, u32)) -> Tex {
    let tex = Tex::storage(device, label, w, h, RGB_FORMAT);
    let bpr = w * 8;
    let strip = (256 * 1024 / bpr).clamp(1, h);
    let zeros = vec![0u8; (bpr * strip) as usize];
    let mut y = 0;
    while y < h {
        let rows = strip.min(h - y);
        queue.write_texture(
            wgpu::TexelCopyTextureInfo { texture: &tex.texture, mip_level: 0, origin: wgpu::Origin3d { x: 0, y, z: 0 }, aspect: wgpu::TextureAspect::All },
            &zeros[..(bpr * rows) as usize],
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(bpr), rows_per_image: None },
            wgpu::Extent3d { width: w, height: rows, depth_or_array_layers: 1 },
        );
        y += rows;
    }
    tex
}

impl Temporal {
    fn new(device: &wgpu::Device, queue: &wgpu::Queue, src: (u32, u32), size: (u32, u32)) -> Self {
        let real = (0..3).map(|i| external_tex(device, queue, &format!("real{i}"), size)).collect();
        Self {
            size,
            src,
            real,
            real_seq: [None; 3],
            gen_frames: Vec::new(),
            gen_count: 0,
            gen_for: None,
            mid: Tex::storage(device, "interp-out", size.0, size.1, RGB_FORMAT),
            dlss: None,
            dlss_failed: false,
            dlssg: None,
            dlssg_failed: false,
            dlssg_primed: false,
            #[cfg(feature = "fsr3")]
            fsr3_up: None,
            #[cfg(feature = "fsr3")]
            fsr3_fg: None,
            up_primed: false,
        }
    }

    fn ensure_gen(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, n: u32) {
        while self.gen_frames.len() < n as usize {
            let i = self.gen_frames.len();
            self.gen_frames.push(external_tex(device, queue, &format!("gen{i}"), self.size));
        }
    }
}

impl Processor {
    /// Whether the per-source-frame stage is in charge for these settings.
    pub(super) fn temporal_mode(&self, enhance: &EnhanceSettings) -> bool {
        enhance.upscaler.is_temporal() || (enhance.framegen.enabled() && enhance.framegen_engine.is_vendor())
    }

    /// Generated frames per real frame wanted from a vendor engine.
    fn vendor_count(&self, enhance: &EnhanceSettings) -> u32 {
        if !enhance.framegen.enabled() || !enhance.framegen_engine.is_vendor() {
            return 0;
        }
        let want = self.vendor_frames.max(1);
        match enhance.framegen_engine {
            FrameGenEngine::Dlss => want.min(ngx::info().mfg_max.max(1)),
            FrameGenEngine::Fsr3 => 1,
            FrameGenEngine::Builtin => 0,
        }
    }

    /// Run the per-source-frame stage for the frame just converted into
    /// `newest`. Consumes `enc` (which already holds the conversion and
    /// motion work) and returns everything to submit, in order.
    pub(super) fn temporal_stage(
        &mut self,
        mut enc: wgpu::CommandEncoder,
        newest: usize,
        older: Option<usize>,
        enhance: &EnhanceSettings,
    ) -> Vec<wgpu::CommandBuffer> {
        let Some(size) = self.target else { return vec![enc.finish()] };
        let src = (self.slots[newest].rgb.width, self.slots[newest].rgb.height);
        if self.temporal.as_ref().is_none_or(|t| t.size != size || t.src != src) {
            self.temporal = Some(Temporal::new(&self.device, &self.queue, src, size));
        }
        let mut cmds = Vec::new();
        let seq = self.slots[newest].meta.map(|m| m.seq);
        let frame_ms = self.frame_ms;
        let has_motion = self.motion_valid && older.is_some();
        let older_seq = older.and_then(|o| self.slots[o].meta.map(|m| m.seq));
        let mut temporal = self.temporal.take().unwrap();
        // The upscaler's history is only continuous if it processed the
        // frame right before this one.
        let continuous = has_motion && older.is_some_and(|o| temporal.real_seq[o].is_some() && temporal.real_seq[o] == older_seq);

        // ---- Upscale the real frame -------------------------------------
        let mut up_note = String::new();
        let upscaling = size.0 > src.0 || size.1 > src.1;
        let mut used = enhance.upscaler;
        if enhance.upscaler != Upscaler::Dlss {
            temporal.dlss = None;
        }
        #[cfg(feature = "fsr3")]
        if enhance.upscaler != Upscaler::Fsr3 {
            temporal.fsr3_up = None;
        }
        if enhance.upscaler == Upscaler::Dlss {
            if !upscaling {
                used = Upscaler::Lanczos;
                up_note = "DLSS off: output isn't larger than the source".into();
            } else if temporal.dlss.is_none() && !temporal.dlss_failed {
                match ngx::dlss_quality_for(src, size) {
                    Some(q) => match ngx::Dlss::new(&self.device, src, size, q) {
                        Ok((d, create)) => {
                            cmds.push(std::mem::replace(&mut enc, self.device.create_command_encoder(&Default::default())).finish());
                            cmds.push(create);
                            temporal.dlss = Some(d);
                            temporal.up_primed = false;
                        }
                        Err(e) => {
                            temporal.dlss_failed = true;
                            self.report(format!("DLSS unavailable: {e:#}"));
                        }
                    },
                    None => {
                        temporal.dlss_failed = true;
                        let why = ngx::info().error.unwrap_or_else(|| format!("{}×{} to {}×{} is outside the scale range DLSS accepts", src.0, src.1, size.0, size.1));
                        self.report(format!("DLSS unavailable: {why}"));
                    }
                }
            }
            if temporal.dlss.is_none() {
                used = Upscaler::Fsr1;
                if up_note.is_empty() {
                    up_note = "DLSS unavailable, using FSR 1".into();
                }
            }
        }
        #[cfg(feature = "fsr3")]
        if enhance.upscaler == Upscaler::Fsr3 {
            if !upscaling {
                used = Upscaler::Lanczos;
                up_note = "FSR 3 off: output isn't larger than the source".into();
            } else if temporal.fsr3_up.is_none() {
                match super::fsr3::Fsr3Upscaler::new(&self.device, src, size) {
                    Ok(u) => {
                        temporal.fsr3_up = Some(u);
                        temporal.up_primed = false;
                    }
                    Err(e) => {
                        self.report(format!("FSR 3 unavailable: {e:#}"));
                        used = Upscaler::Fsr1;
                    }
                }
            }
        }
        #[cfg(not(feature = "fsr3"))]
        if enhance.upscaler == Upscaler::Fsr3 {
            used = Upscaler::Fsr1;
            up_note = "FSR 3 isn't part of this build, using FSR 1".into();
        }

        let out_idx = newest;
        match used {
            Upscaler::Dlss => {
                let d = temporal.dlss.as_ref().unwrap();
                let (mv, depth) = (self.mv.as_ref().unwrap(), self.depth.as_ref().unwrap());
                let color = &self.slots[newest].rgb;
                let out = &temporal.real[out_idx];
                ngx::prepare(&mut enc, &[&color.texture, &mv.texture, &depth.texture], &[&out.texture]);
                cmds.push(std::mem::replace(&mut enc, self.device.create_command_encoder(&Default::default())).finish());
                let reset = !(temporal.up_primed && continuous);
                match d.encode(
                    (&color.texture, &color.view),
                    (&mv.texture, &mv.view),
                    (&depth.texture, &depth.view),
                    (&out.texture, &out.view),
                    reset,
                    frame_ms,
                ) {
                    Ok(c) => {
                        cmds.push(c);
                        temporal.up_primed = true;
                        self.stats.upscaler_note = format!("DLSS {:?} {}×{} to {}×{}", d.quality, src.0, src.1, size.0, size.1);
                    }
                    Err(e) => {
                        self.report(format!("{e:#}"));
                        temporal.dlss = None;
                        temporal.dlss_failed = true;
                        self.encode_scale(&mut enc, &self.slots[newest].rgb.view, src, &temporal.real[out_idx], Upscaler::Fsr1);
                    }
                }
            }
            #[cfg(feature = "fsr3")]
            Upscaler::Fsr3 => {
                let u = temporal.fsr3_up.as_mut().unwrap();
                let reset = !(temporal.up_primed && continuous);
                u.encode(
                    &self.device,
                    &self.queue,
                    &mut enc,
                    super::fsr3::Fsr3UpscaleInputs {
                        color: &self.slots[newest].rgb.view,
                        mv: &self.mv.as_ref().unwrap().view,
                        depth: None,
                        output: &temporal.real[out_idx].view,
                        reset,
                        sharpness: None,
                        frame_time_ms: frame_ms,
                    },
                );
                temporal.up_primed = true;
                self.stats.upscaler_note = format!("FSR 3 {}×{} to {}×{}", src.0, src.1, size.0, size.1);
            }
            other => {
                self.encode_scale(&mut enc, &self.slots[newest].rgb.view, src, &temporal.real[out_idx], other);
                temporal.up_primed = false;
                self.stats.upscaler_note = if up_note.is_empty() { String::new() } else { up_note.clone() };
            }
        }
        if !up_note.is_empty() {
            self.stats.upscaler_note = up_note;
        }
        temporal.real_seq[out_idx] = seq;

        // ---- Vendor frame generation ------------------------------------
        let count = self.vendor_count(enhance);
        if enhance.framegen_engine != FrameGenEngine::Dlss || count == 0 {
            temporal.dlssg = None;
            temporal.dlssg_primed = false;
        }
        #[cfg(feature = "fsr3")]
        if enhance.framegen_engine != FrameGenEngine::Fsr3 || count == 0 {
            temporal.fsr3_fg = None;
        }
        temporal.gen_count = 0;
        temporal.gen_for = None;
        if count > 0 {
            temporal.ensure_gen(&self.device, &self.queue, count);
            match enhance.framegen_engine {
                FrameGenEngine::Dlss => self.dlssg_stage(&mut temporal, &mut enc, &mut cmds, out_idx, count, continuous, seq),
                #[cfg(feature = "fsr3")]
                FrameGenEngine::Fsr3 => {
                    if temporal.fsr3_fg.is_none() {
                        match super::fsr3::Fsr3FrameGen::new(&self.device, size, src) {
                            Ok(f) => temporal.fsr3_fg = Some(f),
                            Err(e) => self.report(format!("FSR 3 frame generation unavailable: {e:#}")),
                        }
                    }
                    if let Some(f) = temporal.fsr3_fg.as_mut() {
                        f.encode(
                            &self.device,
                            &self.queue,
                            &mut enc,
                            super::fsr3::Fsr3FrameGenInputs {
                                current: &temporal.real[out_idx].view,
                                mv: &self.mv.as_ref().unwrap().view,
                                depth: None,
                                output: &temporal.gen_frames[0].view,
                                reset: !continuous,
                                frame_time_ms: frame_ms,
                            },
                        );
                        if continuous {
                            temporal.gen_count = 1;
                            temporal.gen_for = seq;
                        }
                        self.stats.framegen_note = "FSR 3 frame generation 2×".into();
                    }
                }
                _ => {
                    self.stats.framegen_note = "FSR 3 frame generation isn't part of this build".into();
                }
            }
        } else {
            self.stats.framegen_note.clear();
        }

        cmds.push(enc.finish());
        self.temporal = Some(temporal);
        cmds
    }

    #[allow(clippy::too_many_arguments)]
    fn dlssg_stage(
        &mut self,
        temporal: &mut Temporal,
        enc: &mut wgpu::CommandEncoder,
        cmds: &mut Vec<wgpu::CommandBuffer>,
        out_idx: usize,
        count: u32,
        continuous: bool,
        seq: Option<u64>,
    ) {
        if temporal.dlssg.is_none() && !temporal.dlssg_failed {
            if !ngx::info().dlssg {
                temporal.dlssg_failed = true;
                let why = ngx::info().error.unwrap_or_else(|| "needs an RTX 40 or newer GPU".into());
                self.report(format!("DLSS frame generation unavailable: {why}"));
            } else {
                match ngx::DlssG::new(&self.device, temporal.size, RGB_FORMAT, temporal.src) {
                    Ok((g, create)) => {
                        cmds.push(std::mem::replace(enc, self.device.create_command_encoder(&Default::default())).finish());
                        cmds.push(create);
                        temporal.dlssg = Some(g);
                        temporal.dlssg_primed = false;
                    }
                    Err(e) => {
                        temporal.dlssg_failed = true;
                        self.report(format!("DLSS frame generation unavailable: {e:#}"));
                    }
                }
            }
        }
        let Some(g) = temporal.dlssg.as_ref() else {
            self.stats.framegen_note = "DLSS frame generation unavailable".into();
            return;
        };
        let (mv, depth) = (self.mv.as_ref().unwrap(), self.depth.as_ref().unwrap());
        let bb = &temporal.real[out_idx];
        let outs: Vec<&wgpu::Texture> = temporal.gen_frames[..count as usize].iter().map(|t| &t.texture).collect();
        ngx::prepare(enc, &[&bb.texture, &mv.texture, &depth.texture], &outs);
        cmds.push(std::mem::replace(enc, self.device.create_command_encoder(&Default::default())).finish());
        let reset = !(temporal.dlssg_primed && continuous);
        for k in 1..=count {
            let out = &temporal.gen_frames[k as usize - 1];
            match g.encode(
                (&bb.texture, &bb.view),
                (&depth.texture, &depth.view),
                (&mv.texture, &mv.view),
                (&out.texture, &out.view),
                reset,
                count,
                k,
            ) {
                Ok(c) => cmds.push(c),
                Err(e) => {
                    self.report(format!("{e:#}"));
                    temporal.dlssg = None;
                    temporal.dlssg_failed = true;
                    return;
                }
            }
        }
        temporal.dlssg_primed = true;
        if !reset {
            temporal.gen_count = count;
            temporal.gen_for = seq;
        }
        self.stats.framegen_note = format!("DLSS frame generation {}×", count + 1);
    }

    /// The frame to show at `phase` from the temporal stage's output, if it
    /// has one for the current frames at `size`.
    pub(super) fn temporal_pick(&self, phase: Option<f32>, size: (u32, u32), enhance: &EnhanceSettings) -> Option<Pick<'_>> {
        let t = self.temporal.as_ref()?;
        let newest = self.newest?;
        if t.size != size || t.real_seq[newest].is_none() || t.real_seq[newest] != self.slots[newest].meta.map(|m| m.seq) {
            return None;
        }
        let real_newest = Pick::Frame(&t.real[newest]);
        let Some(phase) = phase else { return Some(real_newest) };
        let older = self.older.filter(|&o| t.real_seq[o].is_some() && t.real_seq[o] == self.slots[o].meta.map(|m| m.seq));
        if enhance.framegen_engine.is_vendor() {
            if t.gen_count == 0 || t.gen_for != self.slots[newest].meta.map(|m| m.seq) {
                return Some(real_newest);
            }
            let n = t.gen_count + 1;
            let k = ((phase * n as f32) + 1e-3).floor().clamp(0.0, n as f32) as u32;
            return Some(match k {
                0 => older.map(|o| Pick::Frame(&t.real[o])).unwrap_or(real_newest),
                k if k >= n => real_newest,
                k => Pick::Frame(&t.gen_frames[k as usize - 1]),
            });
        }
        // Built-in interpolation between the two upscaled frames.
        match older {
            Some(o) if self.motion_valid && phase > 0.001 && phase < 0.999 => Some(Pick::Interp { older: o, newest, t: phase }),
            Some(o) if phase <= 0.001 => Some(Pick::Frame(&t.real[o])),
            _ => Some(real_newest),
        }
    }

    /// Resolve a pick to a texture, running built-in interpolation if needed.
    pub(super) fn temporal_source(&mut self, enc: &mut wgpu::CommandEncoder, phase: Option<f32>, size: (u32, u32), enhance: &EnhanceSettings) -> Option<TemporalSel> {
        match self.temporal_pick(phase, size, enhance)? {
            Pick::Frame(tex) => {
                let t = self.temporal.as_ref().unwrap();
                let idx = t.real.iter().position(|r| std::ptr::eq(r, tex)).map(TemporalSel::Real);
                let gen_idx = t.gen_frames.iter().position(|g| std::ptr::eq(g, tex)).map(TemporalSel::Gen);
                if let (Some(_), Some(p)) = (gen_idx, phase) {
                    self.stats.interpolated += 1;
                    self.stats.last_phase = p;
                }
                idx.or(gen_idx)
            }
            Pick::Interp { older, newest, t } => {
                let tm = self.temporal.as_ref().unwrap();
                self.encode_interp_views(enc, older, newest, &tm.real[older].view, &tm.real[newest].view, &tm.mid, t, false);
                self.stats.interpolated += 1;
                self.stats.last_phase = t;
                Some(TemporalSel::Mid)
            }
        }
    }

    pub(super) fn temporal_tex(&self, sel: TemporalSel) -> &Tex {
        let t = self.temporal.as_ref().unwrap();
        match sel {
            TemporalSel::Real(i) => &t.real[i],
            TemporalSel::Gen(i) => &t.gen_frames[i],
            TemporalSel::Mid => &t.mid,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) enum TemporalSel {
    Real(usize),
    Gen(usize),
    Mid,
}

