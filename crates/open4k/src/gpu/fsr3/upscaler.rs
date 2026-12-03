//! FSR 3 temporal upscaler: host side of `ffx_fsr3upscaler.cpp`
//! (FidelityFX SDK 7539ae8) on top of [`super::exec`].

use bytemuck::{Pod, Zeroable};

use super::exec::{Exec, Image, Res, Shader, mip_count, v};
use super::{Camera, Fsr3UpscaleInputs, spd_setup, spv};

use wgpu::TextureFormat as F;

/// `Fsr3UpscalerConstants` (ffx_fsr3upscaler_private.h).
#[repr(C)]
#[derive(Clone, Copy, Default, Pod, Zeroable)]
struct Constants {
    render_size: [i32; 2],
    previous_frame_render_size: [i32; 2],
    upscale_size: [i32; 2],
    previous_frame_upscale_size: [i32; 2],
    max_render_size: [i32; 2],
    max_upscale_size: [i32; 2],
    device_to_view_depth: [f32; 4],
    jitter_offset: [f32; 2],
    previous_frame_jitter_offset: [f32; 2],
    motion_vector_scale: [f32; 2],
    downscale_factor: [f32; 2],
    motion_vector_jitter_cancellation: [f32; 2],
    tan_half_fov: f32,
    jitter_phase_count: f32,
    delta_time: f32,
    delta_pre_exposure: f32,
    view_space_to_meters_factor: f32,
    frame_index: f32,
    velocity_factor: f32,
    reactiveness_scale: f32,
    shading_change_scale: f32,
    accumulation_added_per_frame: f32,
    min_disocclusion_accumulation: f32,
}

/// `Fsr3UpscalerSpdConstants`.
#[repr(C)]
#[derive(Clone, Copy, Default, Pod, Zeroable)]
struct SpdConstants {
    mips: u32,
    num_work_groups: u32,
    work_group_offset: [u32; 2],
    render_size: [u32; 2],
}

/// RCAS constants (`FsrRcasCon`).
#[repr(C)]
#[derive(Clone, Copy, Default, Pod, Zeroable)]
struct RcasConstants {
    config: [u32; 4],
}

struct Shaders {
    prepare_inputs: Shader,
    luma_pyramid: Shader,
    shading_change_pyramid: Shader,
    shading_change: Shader,
    prepare_reactivity: Shader,
    luma_instability: Shader,
    accumulate: Shader,
    accumulate_sharpen: Shader,
    rcas: Shader,
}

/// FSR 3 temporal upscaler.
///
/// Inputs per [`Fsr3UpscaleInputs`]; one `encode` per submitted command
/// buffer (constants for a call are uploaded with `queue.write_buffer`).
pub struct Fsr3Upscaler {
    exec: Exec,
    sh: Shaders,
    render: (u32, u32),
    display: (u32, u32),
    accumulation: [Image; 2],
    luma: [Image; 2],
    intermediate: Image, // farthest depth, then luma instability
    shading_change: Image,
    new_locks: Image,
    upscaled: [Image; 2],
    spd_mips: Image,
    farthest_depth_mip1: Image,
    luma_history: [Image; 2],
    spd_atomic: Image,
    dilated_reactive: Image,
    default_reactivity: Image,
    default_exposure: Image,
    frame_info: Image,
    dilated_depth: Image,
    dilated_mvs: Image,
    reconstructed_prev_depth: Image,
    constant_depth: Image,
    constants: Constants,
    resource_frame: u32,
    first: bool,
}

impl Fsr3Upscaler {
    pub fn new(device: &wgpu::Device, render: (u32, u32), display: (u32, u32)) -> anyhow::Result<Self> {
        super::check_device(device)?;
        let s = |name, bytes| Shader::load(device, name, bytes);
        let sh = Shaders {
            prepare_inputs: s("fsr3up_prepare_inputs", spv::FSR3UP_PREPARE_INPUTS)?,
            luma_pyramid: s("fsr3up_luma_pyramid", spv::FSR3UP_LUMA_PYRAMID)?,
            shading_change_pyramid: s("fsr3up_shading_change_pyramid", spv::FSR3UP_SHADING_CHANGE_PYRAMID)?,
            shading_change: s("fsr3up_shading_change", spv::FSR3UP_SHADING_CHANGE)?,
            prepare_reactivity: s("fsr3up_prepare_reactivity", spv::FSR3UP_PREPARE_REACTIVITY)?,
            luma_instability: s("fsr3up_luma_instability", spv::FSR3UP_LUMA_INSTABILITY)?,
            accumulate: s("fsr3up_accumulate", spv::FSR3UP_ACCUMULATE)?,
            accumulate_sharpen: s("fsr3up_accumulate_sharpen", spv::FSR3UP_ACCUMULATE_SHARPEN)?,
            rcas: s("fsr3up_rcas", spv::FSR3UP_RCAS)?,
        };
        let r = render;
        let d = display;
        let half = (r.0 / 2, r.1 / 2);
        let img = |label, size, format, mips| Image::new(device, label, size, format, mips);
        Ok(Self {
            exec: Exec::new(device),
            sh,
            render,
            display,
            accumulation: [img("fsr3 accumulation 1", r, F::R8Unorm, 1), img("fsr3 accumulation 2", r, F::R8Unorm, 1)],
            luma: [img("fsr3 luma 1", r, F::R16Float, 1), img("fsr3 luma 2", r, F::R16Float, 1)],
            intermediate: img("fsr3 intermediate fp16", r, F::R16Float, 1),
            shading_change: img("fsr3 shading change", half, F::R8Unorm, 1),
            new_locks: img("fsr3 new locks", d, F::R8Unorm, 1),
            upscaled: [img("fsr3 upscaled 1", d, F::Rgba16Float, 1), img("fsr3 upscaled 2", d, F::Rgba16Float, 1)],
            spd_mips: img("fsr3 spd mips", half, F::Rg16Float, mip_count(half.0, half.1)),
            farthest_depth_mip1: img("fsr3 farthest depth mip1", half, F::R16Float, 1),
            luma_history: [img("fsr3 luma history 1", r, F::Rgba16Float, 1), img("fsr3 luma history 2", r, F::Rgba16Float, 1)],
            spd_atomic: img("fsr3 spd atomic", (1, 1), F::R32Uint, 1),
            dilated_reactive: img("fsr3 dilated reactive masks", r, F::Rgba8Unorm, 1),
            default_reactivity: img("fsr3 default reactivity", (1, 1), F::R8Unorm, 1),
            default_exposure: img("fsr3 default exposure", (1, 1), F::Rg32Float, 1),
            frame_info: img("fsr3 frame info", (1, 1), F::Rgba32Float, 1),
            dilated_depth: img("fsr3 dilated depth", r, F::R32Float, 1),
            dilated_mvs: img("fsr3 dilated motion vectors", r, F::Rg16Float, 1),
            reconstructed_prev_depth: img("fsr3 reconstructed previous nearest depth", r, F::R32Uint, 1),
            constant_depth: img("fsr3 constant depth", r, F::R32Float, 1),
            constants: Constants {
                velocity_factor: 1.0,
                reactiveness_scale: 1.0,
                shading_change_scale: 1.0,
                accumulation_added_per_frame: 1.0 / 3.0,
                min_disocclusion_accumulation: -1.0 / 3.0,
                ..Default::default()
            },
            resource_frame: 0,
            first: true,
        })
    }

    pub fn render_size(&self) -> (u32, u32) {
        self.render
    }

    #[cfg(test)]
    pub(super) fn debug_images(&self) -> Vec<(&'static str, &wgpu::Texture)> {
        vec![
            ("dilated_depth", &self.dilated_depth.texture),
            ("dilated_mvs", &self.dilated_mvs.texture),
            ("reconstructed_prev_depth", &self.reconstructed_prev_depth.texture),
            ("luma0", &self.luma[0].texture),
            ("luma1", &self.luma[1].texture),
            ("intermediate", &self.intermediate.texture),
            ("farthest_depth_mip1", &self.farthest_depth_mip1.texture),
            ("shading_change", &self.shading_change.texture),
            ("accumulation0", &self.accumulation[0].texture),
            ("accumulation1", &self.accumulation[1].texture),
            ("dilated_reactive", &self.dilated_reactive.texture),
            ("new_locks", &self.new_locks.texture),
            ("upscaled0", &self.upscaled[0].texture),
            ("upscaled1", &self.upscaled[1].texture),
            ("luma_history0", &self.luma_history[0].texture),
            ("frame_info", &self.frame_info.texture),
            ("spd_mips", &self.spd_mips.texture),
            ("constant_depth", &self.constant_depth.texture),
        ]
    }

    pub fn display_size(&self) -> (u32, u32) {
        self.display
    }

    /// Record one upscaled frame into `enc`. Submit `enc` before calling
    /// again.
    pub fn encode(&mut self, _device: &wgpu::Device, queue: &wgpu::Queue, enc: &mut wgpu::CommandEncoder, inputs: Fsr3UpscaleInputs<'_>) {
        let (rw, rh) = self.render;
        let (dw, dh) = self.display;
        let ex = &mut self.exec;
        let zero = [0u32; 4];
        let depth_one = [1.0f32.to_bits(); 4];

        if self.first {
            for i in 0..2 {
                ex.clear(enc, &self.accumulation[i], zero);
                ex.clear(enc, &self.luma[i], zero);
            }
            ex.clear(enc, &self.constant_depth, [Camera::CONSTANT_DEPTH.to_bits(); 4]);
        }
        let odd = self.resource_frame & 1 == 1;
        let (srv, uav) = if odd { (1, 0) } else { (0, 1) };
        let (cur_luma, prev_luma) = if odd { (1, 0) } else { (0, 1) };
        let reset = inputs.reset || self.first;
        self.first = false;

        // Constants (fsr3upscalerDispatch).
        let c = &mut self.constants;
        c.previous_frame_jitter_offset = c.jitter_offset;
        c.jitter_offset = [0.0, 0.0];
        c.previous_frame_render_size = c.render_size;
        c.render_size = [rw as i32, rh as i32];
        c.max_render_size = c.render_size;
        c.max_upscale_size = [dw as i32, dh as i32];
        let cam = Camera::for_render(self.render);
        c.tan_half_fov = cam.tan_half_fov_h();
        c.view_space_to_meters_factor = 1.0;
        c.device_to_view_depth = cam.device_to_view_depth();
        c.previous_frame_upscale_size = c.upscale_size;
        c.upscale_size = [dw as i32, dh as i32];
        c.downscale_factor = [rw as f32 / dw as f32, rh as f32 / dh as f32];
        c.delta_pre_exposure = 1.0;
        // Motion vectors are in render-resolution pixels.
        c.motion_vector_scale = [1.0 / rw as f32, 1.0 / rh as f32];
        let phases = (8.0 * (dw as f32 / rw as f32).powi(2)) as i32;
        if reset || c.jitter_phase_count == 0.0 {
            c.jitter_phase_count = phases as f32;
        } else {
            let delta = phases - c.jitter_phase_count as i32;
            c.jitter_phase_count += delta.signum() as f32;
        }
        c.delta_time = (inputs.frame_time_ms / 1000.0).clamp(0.0, 1.0);
        c.frame_index = if reset { 0.0 } else { c.frame_index + 1.0 };
        let constants = *c;

        let src = (rw.div_ceil(8), rh.div_ceil(8), 1);
        let dst = (dw.div_ceil(8), dh.div_ceil(8), 1);
        let shading = (((rw as f32 * 0.5) as u32).div_ceil(8), ((rh as f32 * 0.5) as u32).div_ceil(8), 1);

        if reset {
            ex.clear(enc, &self.accumulation[srv], zero);
            ex.clear(enc, &self.frame_info, [(-1.0f32).to_bits(), 1.0f32.to_bits(), 0, 0]);
        }
        ex.clear(enc, &self.reconstructed_prev_depth, depth_one);
        ex.clear(enc, &self.spd_atomic, zero);
        ex.clear(enc, &self.spd_mips, zero);

        let (groups, offset, num_groups, mips) = spd_setup([0, 0, rw, rh], None);
        let spd = SpdConstants { mips, num_work_groups: num_groups, work_group_offset: offset, render_size: [rw, rh] };
        let sharpen = inputs.sharpness.is_some();
        let rcas = RcasConstants { config: rcas_con(inputs.sharpness.unwrap_or(0.0)) };
        let cb_main = ex.constants(&constants);
        let cb_spd = ex.constants(&spd);
        let cb_rcas = ex.constants(&rcas);

        let depth = inputs.depth.unwrap_or(&self.constant_depth.view);
        let table: Vec<(&str, Res<'_>)> = vec![
            ("cbFSR3Upscaler", Res::Cb(cb_main)),
            ("cbSPD", Res::Cb(cb_spd)),
            ("cbRCAS", Res::Cb(cb_rcas)),
            ("r_input_color_jittered", Res::View(inputs.color)),
            ("r_input_motion_vectors", Res::View(inputs.mv)),
            ("r_input_depth", Res::View(depth)),
            ("r_input_exposure", v(&self.default_exposure)),
            ("r_reactive_mask", v(&self.default_reactivity)),
            ("r_transparency_and_composition_mask", v(&self.default_reactivity)),
            ("r_reconstructed_previous_nearest_depth", v(&self.reconstructed_prev_depth)),
            ("rw_reconstructed_previous_nearest_depth", v(&self.reconstructed_prev_depth)),
            ("r_dilated_motion_vectors", v(&self.dilated_mvs)),
            ("rw_dilated_motion_vectors", v(&self.dilated_mvs)),
            ("r_dilated_depth", v(&self.dilated_depth)),
            ("rw_dilated_depth", v(&self.dilated_depth)),
            ("r_internal_upscaled_color", v(&self.upscaled[srv])),
            ("rw_internal_upscaled_color", v(&self.upscaled[uav])),
            ("r_rcas_input", v(&self.upscaled[uav])),
            ("r_accumulation", v(&self.accumulation[srv])),
            ("rw_accumulation", v(&self.accumulation[uav])),
            ("r_luma_history", v(&self.luma_history[srv])),
            ("rw_luma_history", v(&self.luma_history[uav])),
            ("r_spd_mips", v(&self.spd_mips)),
            ("rw_spd_mip0", Res::View(self.spd_mips.mip(0))),
            ("rw_spd_mip1", Res::View(self.spd_mips.mip(1))),
            ("rw_spd_mip2", Res::View(self.spd_mips.mip(2))),
            ("rw_spd_mip3", Res::View(self.spd_mips.mip(3))),
            ("rw_spd_mip4", Res::View(self.spd_mips.mip(4))),
            ("rw_spd_mip5", Res::View(self.spd_mips.mip(5))),
            ("rw_spd_global_atomic", v(&self.spd_atomic)),
            ("r_dilated_reactive_masks", v(&self.dilated_reactive)),
            ("rw_dilated_reactive_masks", v(&self.dilated_reactive)),
            ("r_new_locks", v(&self.new_locks)),
            ("rw_new_locks", v(&self.new_locks)),
            ("r_farthest_depth", v(&self.intermediate)),
            ("rw_farthest_depth", v(&self.intermediate)),
            ("r_luma_instability", v(&self.intermediate)),
            ("rw_luma_instability", v(&self.intermediate)),
            ("r_farthest_depth_mip1", v(&self.farthest_depth_mip1)),
            ("rw_farthest_depth_mip1", v(&self.farthest_depth_mip1)),
            ("r_shading_change", v(&self.shading_change)),
            ("rw_shading_change", v(&self.shading_change)),
            ("r_current_luma", v(&self.luma[cur_luma])),
            ("rw_current_luma", v(&self.luma[cur_luma])),
            ("r_previous_luma", v(&self.luma[prev_luma])),
            ("r_frame_info", v(&self.frame_info)),
            ("rw_frame_info", v(&self.frame_info)),
            ("rw_upscaled_output", Res::View(inputs.output)),
        ];
        let sh = &mut self.sh;
        ex.dispatch(enc, &mut sh.prepare_inputs, &table, src);
        ex.dispatch(enc, &mut sh.luma_pyramid, &table, (groups[0], groups[1], 1));
        ex.dispatch(enc, &mut sh.shading_change_pyramid, &table, (groups[0], groups[1], 1));
        ex.dispatch(enc, &mut sh.shading_change, &table, shading);
        ex.dispatch(enc, &mut sh.prepare_reactivity, &table, src);
        ex.dispatch(enc, &mut sh.luma_instability, &table, src);
        if sharpen {
            ex.dispatch(enc, &mut sh.accumulate_sharpen, &table, dst);
            ex.dispatch(enc, &mut sh.rcas, &table, (dw.div_ceil(16), dh.div_ceil(16), 1));
        } else {
            ex.dispatch(enc, &mut sh.accumulate, &table, dst);
        }
        ex.flush(queue);
        self.resource_frame = (self.resource_frame + 1) % 16;
    }
}

/// `FsrRcasCon` with the FSR 3 sharpness remap: `sharpness` in [0, 1],
/// 1 = sharpest.
fn rcas_con(sharpness: f32) -> [u32; 4] {
    let stops = -2.0 * sharpness.clamp(0.0, 1.0) + 2.0;
    let s = (-stops).exp2();
    let h = half_bits(s) as u32;
    [s.to_bits(), h | (h << 16), 0, 0]
}

/// f32 -> IEEE half bits (round to nearest), for the packed RCAS constant.
pub(super) fn half_bits(v: f32) -> u16 {
    let b = v.to_bits();
    let sign = ((b >> 16) & 0x8000) as u16;
    let exp = ((b >> 23) & 0xff) as i32 - 127 + 15;
    let man = b & 0x7f_ffff;
    if exp <= 0 {
        return sign;
    }
    if exp >= 31 {
        return sign | 0x7c00;
    }
    let mut h = sign as u32 | ((exp as u32) << 10) | (man >> 13);
    if man & 0x1000 != 0 {
        h += 1;
    }
    h as u16
}
