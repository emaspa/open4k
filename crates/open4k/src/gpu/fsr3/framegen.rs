//! FSR 3 frame generation: optical flow plus frame interpolation, host side
//! of `ffx_frameinterpolation.cpp` and the prepare/dispatch split of
//! `ffx_provider_fsr3framegeneration.cpp`.

use bytemuck::{Pod, Zeroable};

use super::exec::{Exec, Image, Res, Shader, mip_count, v};
use super::opticalflow::{self, OpticalFlow};
use super::{Camera, Fsr3FrameGenInputs, spd_setup, spv};

use wgpu::TextureFormat as F;

/// `FrameInterpolationConstants` (ffx_frameinterpolation_private.h).
#[repr(C)]
#[derive(Clone, Copy, Default, Pod, Zeroable)]
struct Constants {
    render_size: [i32; 2],
    display_size: [i32; 2],
    display_size_rcp: [f32; 2],
    camera_near: f32,
    camera_far: f32,
    color_rect_size: [i32; 2],
    mode: i32,
    reset: i32,
    device_to_view_depth: [f32; 4],
    delta_time: f32,
    hud_less_attached_factor: i32,
    distortion_field_size: [i32; 2],
    optical_flow_scale: [f32; 2],
    optical_flow_block_size: i32,
    dispatch_flags: u32,
    max_render_size: [i32; 2],
    optical_flow_half_res_mode: i32,
    num_instances: i32,
    interpolation_rect_base: [i32; 2],
    interpolation_rect_size: [i32; 2],
    debug_bar_color: [f32; 3],
    back_buffer_transfer_function: u32,
    min_max_luminance: [f32; 2],
    tan_half_fov: f32,
    _pad1: f32,
    jitter: [f32; 2],
    motion_vector_scale: [f32; 2],
    color_rect_base: [i32; 2],
    _pad2: [i32; 2],
}

/// `InpaintingPyramidConstants`.
#[repr(C)]
#[derive(Clone, Copy, Default, Pod, Zeroable)]
struct PyramidConstants {
    mips: u32,
    num_work_groups: u32,
    work_group_offset: [u32; 2],
}

struct Shaders {
    reconstruct_and_dilate: Shader,
    setup: Shader,
    reconstruct_previous_depth: Shader,
    game_motion_vector_field: Shader,
    game_vector_field_pyramid: Shader,
    optical_flow_vector_field: Shader,
    disocclusion_mask: Shader,
    interpolation: Shader,
    inpainting_pyramid: Shader,
    inpainting: Shader,
}

/// FSR 3 frame generation (optical flow + frame interpolation).
///
/// Each `encode` writes the frame halfway between the previous call's
/// `current` and this call's. The first call (and any `reset`) has no
/// history and outputs `current`.
pub struct Fsr3FrameGen {
    exec: Exec,
    sh: Shaders,
    of: OpticalFlow,
    display: (u32, u32),
    render: (u32, u32),
    dilated_depth: Image,
    dilated_mvs: Image,
    reconstructed_prev_depth: Image,
    reconstructed_interp_depth: Image,
    game_mv_x: Image,
    game_mv_y: Image,
    of_mv_x: Image,
    of_mv_y: Image,
    inpainting_pyramid: Image,
    inpainting_mask: Image,
    disocclusion_mask: Image,
    previous: Image,
    distortion: Image,
    constant_depth: Image,
    counters: wgpu::Buffer,
    constants: Constants,
    first: bool,
}

impl Fsr3FrameGen {
    pub fn new(device: &wgpu::Device, display: (u32, u32), render: (u32, u32)) -> anyhow::Result<Self> {
        super::check_device(device)?;
        let s = |name, bytes| Shader::load(device, name, bytes);
        let sh = Shaders {
            reconstruct_and_dilate: s("fi_reconstruct_and_dilate", spv::FI_RECONSTRUCT_AND_DILATE)?,
            setup: s("fi_setup", spv::FI_SETUP)?,
            reconstruct_previous_depth: s("fi_reconstruct_previous_depth", spv::FI_RECONSTRUCT_PREVIOUS_DEPTH)?,
            game_motion_vector_field: s("fi_game_motion_vector_field", spv::FI_GAME_MOTION_VECTOR_FIELD)?,
            game_vector_field_pyramid: s(
                "fi_compute_game_vector_field_inpainting_pyramid",
                spv::FI_COMPUTE_GAME_VECTOR_FIELD_INPAINTING_PYRAMID,
            )?,
            optical_flow_vector_field: s("fi_optical_flow_vector_field", spv::FI_OPTICAL_FLOW_VECTOR_FIELD)?,
            disocclusion_mask: s("fi_disocclusion_mask", spv::FI_DISOCCLUSION_MASK)?,
            interpolation: s("fi_interpolation", spv::FI_INTERPOLATION)?,
            inpainting_pyramid: s("fi_compute_inpainting_pyramid", spv::FI_COMPUTE_INPAINTING_PYRAMID)?,
            inpainting: s("fi_inpainting", spv::FI_INPAINTING)?,
        };
        let r = render;
        let d = display;
        let half = (d.0 / 2, d.1 / 2);
        let of_field = (d.0 / 8, d.1 / 8);
        let img = |label, size, format, mips| Image::new(device, label, size, format, mips);
        let (dw, dh) = (d.0 as i32, d.1 as i32);
        Ok(Self {
            exec: Exec::new(device),
            sh,
            of: OpticalFlow::new(device, display)?,
            display,
            render,
            dilated_depth: img("fi dilated depth", r, F::R32Float, 1),
            dilated_mvs: img("fi dilated motion vectors", r, F::Rg16Float, 1),
            reconstructed_prev_depth: img("fi reconstructed previous depth", r, F::R32Uint, 1),
            reconstructed_interp_depth: img("fi reconstructed interpolated depth", r, F::R32Uint, 1),
            game_mv_x: img("fi game mv field x", r, F::R32Uint, 1),
            game_mv_y: img("fi game mv field y", r, F::R32Uint, 1),
            of_mv_x: img("fi optical flow mv field x", of_field, F::R32Uint, 1),
            of_mv_y: img("fi optical flow mv field y", of_field, F::R32Uint, 1),
            inpainting_pyramid: img("fi inpainting pyramid", half, F::Rgba16Float, mip_count(half.0, half.1)),
            inpainting_mask: img("fi inpainting mask", d, F::R8Unorm, 1),
            disocclusion_mask: img("fi disocclusion mask", r, F::Rg8Unorm, 1),
            previous: img("fi previous interpolation source", d, F::Rgba16Float, 1),
            distortion: img("fi default distortion field", (1, 1), F::Rg8Unorm, 1),
            constant_depth: img("fi constant depth", r, F::R32Float, 1),
            counters: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("fi counters"),
                size: 8,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            constants: Constants {
                max_render_size: [r.0 as i32, r.1 as i32],
                interpolation_rect_size: [dw, dh],
                color_rect_size: [dw, dh],
                distortion_field_size: [1, 1],
                ..Default::default()
            },
            first: true,
        })
    }

    pub fn display_size(&self) -> (u32, u32) {
        self.display
    }

    pub fn render_size(&self) -> (u32, u32) {
        self.render
    }

    /// Record one interpolated frame into `enc`. `inputs.current` must be an
    /// Rgba16Float display-size texture with TEXTURE_BINDING | COPY_SRC;
    /// `inputs.output` Rgba16Float display-size with STORAGE_BINDING |
    /// TEXTURE_BINDING. Submit `enc` before calling again.
    pub fn encode(&mut self, _device: &wgpu::Device, queue: &wgpu::Queue, enc: &mut wgpu::CommandEncoder, inputs: Fsr3FrameGenInputs<'_>) {
        let (rw, rh) = self.render;
        let (dw, dh) = self.display;
        let ex = &mut self.exec;
        let reset = inputs.reset || self.first;
        if self.first {
            ex.clear(enc, &self.constant_depth, [Camera::CONSTANT_DEPTH.to_bits(); 4]);
        }
        self.first = false;
        let depth_one = [1.0f32.to_bits(); 4];
        let zero = [0u32; 4];

        // Optical flow on the presented colour.
        self.of.encode(ex, enc, inputs.current, reset);

        // Constants (ffxFrameInterpolationPrepare + Dispatch).
        let cam = Camera::for_render(self.render);
        let c = &mut self.constants;
        c.render_size = [rw as i32, rh as i32];
        c.display_size = [dw as i32, dh as i32];
        c.display_size_rcp = [1.0 / dw as f32, 1.0 / dh as f32];
        c.jitter = [0.0, 0.0];
        c.motion_vector_scale = [1.0 / rw as f32, 1.0 / rh as f32];
        c.mode = 0;
        c.reset = reset as i32;
        c.delta_time = inputs.frame_time_ms;
        c.hud_less_attached_factor = 0;
        c.optical_flow_scale = [1.0 / dw as f32, 1.0 / dh as f32];
        c.optical_flow_block_size = opticalflow::BLOCK_SIZE as i32;
        c.dispatch_flags = 0;
        c.camera_near = Camera::NEAR;
        c.camera_far = Camera::FAR;
        c.tan_half_fov = cam.tan_half_fov_h();
        c.device_to_view_depth = cam.device_to_view_depth();
        c.back_buffer_transfer_function = 0; // sRGB-encoded LDR
        let cb_fi = ex.constants(c);

        let (pg_render, po_render, pn_render, pm_render) = spd_setup([0, 0, rw, rh], None);
        let cb_game_pyramid = ex.constants(&PyramidConstants { mips: pm_render, num_work_groups: pn_render, work_group_offset: po_render });
        let (pg_display, po_display, pn_display, pm_display) = spd_setup([0, 0, dw, dh], None);
        let cb_pyramid =
            ex.constants(&PyramidConstants { mips: pm_display, num_work_groups: pn_display, work_group_offset: po_display });

        let depth = inputs.depth.unwrap_or(&self.constant_depth.view);
        let p = &self.inpainting_pyramid;
        let mut table: Vec<(&str, Res<'_>)> = vec![
            ("cbFI", Res::Cb(cb_fi)),
            ("cbInpaintingPyramid", Res::Cb(cb_pyramid)),
            ("r_input_depth", Res::View(depth)),
            ("r_input_motion_vectors", Res::View(inputs.mv)),
            ("r_input_distortion_field", v(&self.distortion)),
            ("r_dilated_depth", v(&self.dilated_depth)),
            ("rw_dilated_depth", v(&self.dilated_depth)),
            ("r_dilated_motion_vectors", v(&self.dilated_mvs)),
            ("rw_dilated_motion_vectors", v(&self.dilated_mvs)),
            ("r_reconstructed_depth_previous_frame", v(&self.reconstructed_prev_depth)),
            ("rw_reconstructed_depth_previous_frame", v(&self.reconstructed_prev_depth)),
            ("r_reconstructed_depth_interpolated_frame", v(&self.reconstructed_interp_depth)),
            ("rw_reconstructed_depth_interpolated_frame", v(&self.reconstructed_interp_depth)),
            ("r_previous_interpolation_source", v(&self.previous)),
            ("r_current_interpolation_source", Res::View(inputs.current)),
            ("r_present_backbuffer", Res::View(inputs.current)),
            ("r_disocclusion_mask", v(&self.disocclusion_mask)),
            ("rw_disocclusion_mask", v(&self.disocclusion_mask)),
            ("r_game_motion_vector_field_x", v(&self.game_mv_x)),
            ("rw_game_motion_vector_field_x", v(&self.game_mv_x)),
            ("r_game_motion_vector_field_y", v(&self.game_mv_y)),
            ("rw_game_motion_vector_field_y", v(&self.game_mv_y)),
            ("r_optical_flow_motion_vector_field_x", v(&self.of_mv_x)),
            ("rw_optical_flow_motion_vector_field_x", v(&self.of_mv_x)),
            ("r_optical_flow_motion_vector_field_y", v(&self.of_mv_y)),
            ("rw_optical_flow_motion_vector_field_y", v(&self.of_mv_y)),
            ("r_optical_flow", v(&self.of.vector)),
            ("r_optical_flow_scd", v(&self.of.scd)),
            ("r_output", Res::View(inputs.output)),
            ("rw_output", Res::View(inputs.output)),
            ("r_inpainting_mask", v(&self.inpainting_mask)),
            ("rw_inpainting_mask", v(&self.inpainting_mask)),
            ("r_inpainting_pyramid", Res::View(&p.view)),
            ("r_counters", Res::Buffer(&self.counters)),
            ("rw_counters", Res::Buffer(&self.counters)),
        ];
        const PYRAMID: [&str; 13] = [
            "rw_inpainting_pyramid0",
            "rw_inpainting_pyramid1",
            "rw_inpainting_pyramid2",
            "rw_inpainting_pyramid3",
            "rw_inpainting_pyramid4",
            "rw_inpainting_pyramid5",
            "rw_inpainting_pyramid6",
            "rw_inpainting_pyramid7",
            "rw_inpainting_pyramid8",
            "rw_inpainting_pyramid9",
            "rw_inpainting_pyramid10",
            "rw_inpainting_pyramid11",
            "rw_inpainting_pyramid12",
        ];
        for (m, name) in PYRAMID.iter().enumerate() {
            table.push((name, Res::View(p.mip(m))));
        }

        let render = (rw.div_ceil(8), rh.div_ceil(8), 1);
        let display = (dw.div_ceil(8), dh.div_ceil(8), 1);
        let of_groups = ((dw / 8).div_ceil(8), (dh / 8).div_ceil(8), 1);
        let sh = &mut self.sh;

        // Prepare: dilate the game motion vectors and depth.
        ex.clear(enc, &self.reconstructed_prev_depth, depth_one);
        ex.dispatch(enc, &mut sh.reconstruct_and_dilate, &table, render);

        // Dispatch.
        ex.dispatch(enc, &mut sh.setup, &table, render);
        if !reset {
            for f in [&self.game_mv_x, &self.game_mv_y, &self.of_mv_x, &self.of_mv_y] {
                ex.clear(enc, f, zero);
            }
            ex.clear(enc, &self.reconstructed_interp_depth, depth_one);
            ex.dispatch(enc, &mut sh.reconstruct_previous_depth, &table, render);
            ex.dispatch(enc, &mut sh.game_motion_vector_field, &table, render);
            let mut game_table = table.clone();
            game_table[1] = ("cbInpaintingPyramid", Res::Cb(cb_game_pyramid));
            ex.dispatch(enc, &mut sh.game_vector_field_pyramid, &game_table, (pg_render[0], pg_render[1], 1));
            ex.dispatch(enc, &mut sh.optical_flow_vector_field, &table, of_groups);
            ex.dispatch(enc, &mut sh.disocclusion_mask, &table, render);
        }
        ex.dispatch(enc, &mut sh.interpolation, &table, display);
        ex.dispatch(enc, &mut sh.inpainting_pyramid, &table, (pg_display[0], pg_display[1], 1));
        ex.dispatch(enc, &mut sh.inpainting, &table, display);

        enc.copy_texture_to_texture(
            inputs.current.texture().as_image_copy(),
            self.previous.texture.as_image_copy(),
            wgpu::Extent3d { width: dw, height: dh, depth_or_array_layers: 1 },
        );
        ex.flush(queue);
    }
}
