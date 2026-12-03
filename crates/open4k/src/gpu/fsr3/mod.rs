//! AMD FidelityFX Super Resolution 3: the temporal upscaler and frame
//! generation (optical flow + frame interpolation), ported to wgpu.
//!
//! The compute shaders are AMD's MIT-licensed HLSL (vendored under
//! `third_party/fidelityfx`, SDK commit 7539ae8), compiled to SPIR-V by
//! `tools/fsr3/build-shaders.sh` and loaded as passthrough modules. The host
//! logic (resource set-up, constants, pass order) follows the SDK's C++.
//!
//! Needs a device from [`super::device::create`] with
//! [`super::device::GpuCaps::fsr3`] true, plus
//! `TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES` (for R8/R16F/RG16Sint storage).
//!
//! Conventions for both effects:
//! - colour: Rgba16Float, gamma-encoded LDR in [0, 1];
//! - motion vectors: Rg32Float at render resolution, previous position minus
//!   current position, in render-resolution pixels;
//! - depth: optional; `None` uses a constant depth (video has none);
//! - no jitter.

// Not wired into the app yet: the processor will call this behind a setting.
#![allow(dead_code)]

mod exec;
mod framegen;
mod opticalflow;
mod reflect;
mod upscaler;

#[cfg(test)]
mod tests;

#[allow(unused_imports)]
pub use framegen::Fsr3FrameGen;
#[allow(unused_imports)]
pub use upscaler::Fsr3Upscaler;

/// Inputs to [`Fsr3Upscaler::encode`].
pub struct Fsr3UpscaleInputs<'a> {
    /// Render-resolution colour.
    pub color: &'a wgpu::TextureView,
    /// Render-resolution motion vectors (see module docs).
    pub mv: &'a wgpu::TextureView,
    /// Render-resolution depth (R32Float, 0 = near, 1 = far), if any.
    pub depth: Option<&'a wgpu::TextureView>,
    /// Display-resolution Rgba16Float storage texture.
    pub output: &'a wgpu::TextureView,
    /// Drop the history (scene cut, resolution or source change).
    pub reset: bool,
    /// RCAS sharpening in [0, 1] (1 = sharpest); `None` disables it.
    pub sharpness: Option<f32>,
    pub frame_time_ms: f32,
}

/// Inputs to [`Fsr3FrameGen::encode`].
pub struct Fsr3FrameGenInputs<'a> {
    /// Display-resolution colour of the newest frame.
    pub current: &'a wgpu::TextureView,
    /// Render-resolution motion vectors of `current` (see module docs).
    pub mv: &'a wgpu::TextureView,
    /// Render-resolution depth (R32Float), if any.
    pub depth: Option<&'a wgpu::TextureView>,
    /// Display-resolution Rgba16Float storage texture for the interpolated frame.
    pub output: &'a wgpu::TextureView,
    pub reset: bool,
    pub frame_time_ms: f32,
}

/// Whether `device` can run the FSR 3 passes.
pub fn supported(device: &wgpu::Device) -> bool {
    check_device(device).is_ok()
}

fn check_device(device: &wgpu::Device) -> anyhow::Result<()> {
    let needed = wgpu::Features::PASSTHROUGH_SHADERS | wgpu::Features::TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES;
    let missing = needed - device.features();
    if !missing.is_empty() {
        anyhow::bail!("FSR 3 needs device features {missing:?}");
    }
    if !super::caps().storage_without_format && super::CAPS.get().is_some() {
        anyhow::bail!("FSR 3 needs shaderStorageImageRead/WriteWithoutFormat");
    }
    Ok(())
}

/// A made-up camera. Video has no depth, so only the depth conversion
/// constants need to be self-consistent.
pub(crate) struct Camera {
    aspect: f32,
}

impl Camera {
    const NEAR: f32 = 0.1;
    const FAR: f32 = 100.0;
    const FOV_Y: f32 = std::f32::consts::FRAC_PI_3;
    /// Depth used when none is given: everything on one plane.
    const CONSTANT_DEPTH: f32 = 0.5;

    fn for_render((w, h): (u32, u32)) -> Self {
        Self { aspect: w as f32 / h as f32 }
    }

    /// tan of half the horizontal field of view.
    fn tan_half_fov_h(&self) -> f32 {
        (Self::FOV_Y * 0.5).tan() * self.aspect
    }

    /// `setupDeviceDepthToViewSpaceDepthParams`, non-inverted, finite far plane.
    fn device_to_view_depth(&self) -> [f32; 4] {
        let q = Self::FAR / (Self::NEAR - Self::FAR);
        let cot = 1.0 / (Self::FOV_Y * 0.5).tan();
        let a = cot / self.aspect;
        [-q, q * Self::NEAR, 1.0 / a, 1.0 / cot]
    }
}

/// `ffxSpdSetup`: (thread groups, work group offset, groups per slice, mips).
fn spd_setup(rect: [u32; 4], mips: Option<u32>) -> ([u32; 2], [u32; 2], u32, u32) {
    let offset = [rect[0] / 64, rect[1] / 64];
    let end_x = (rect[0] + rect[2] - 1) / 64;
    let end_y = (rect[1] + rect[3] - 1) / 64;
    let groups = [end_x + 1 - offset[0], end_y + 1 - offset[1]];
    let mips = mips.unwrap_or_else(|| ((rect[2].max(rect[3]) as f32).log2().floor()).min(12.0) as u32);
    (groups, offset, groups[0] * groups[1], mips)
}

/// The compiled passes (see tools/fsr3/build-shaders.sh).
mod spv {
    macro_rules! spv {
        ($($name:ident = $file:literal;)*) => {
            $(pub const $name: &[u8] = include_bytes!(concat!("spv/", $file, ".spv"));)*
        };
    }
    spv! {
        FSR3UP_PREPARE_INPUTS = "fsr3up_prepare_inputs";
        FSR3UP_LUMA_PYRAMID = "fsr3up_luma_pyramid";
        FSR3UP_SHADING_CHANGE_PYRAMID = "fsr3up_shading_change_pyramid";
        FSR3UP_SHADING_CHANGE = "fsr3up_shading_change";
        FSR3UP_PREPARE_REACTIVITY = "fsr3up_prepare_reactivity";
        FSR3UP_LUMA_INSTABILITY = "fsr3up_luma_instability";
        FSR3UP_ACCUMULATE = "fsr3up_accumulate";
        FSR3UP_ACCUMULATE_SHARPEN = "fsr3up_accumulate_sharpen";
        FSR3UP_RCAS = "fsr3up_rcas";
        OF_PREPARE_LUMA = "of_prepare_luma";
        OF_COMPUTE_LUMINANCE_PYRAMID = "of_compute_luminance_pyramid";
        OF_GENERATE_SCD_HISTOGRAM = "of_generate_scd_histogram";
        OF_COMPUTE_SCD_DIVERGENCE = "of_compute_scd_divergence";
        OF_COMPUTE_OPTICAL_FLOW_V5 = "of_compute_optical_flow_v5";
        OF_FILTER_OPTICAL_FLOW_V5 = "of_filter_optical_flow_v5";
        OF_SCALE_OPTICAL_FLOW_V5 = "of_scale_optical_flow_v5";
        FI_RECONSTRUCT_AND_DILATE = "fi_reconstruct_and_dilate";
        FI_SETUP = "fi_setup";
        FI_RECONSTRUCT_PREVIOUS_DEPTH = "fi_reconstruct_previous_depth";
        FI_GAME_MOTION_VECTOR_FIELD = "fi_game_motion_vector_field";
        FI_COMPUTE_GAME_VECTOR_FIELD_INPAINTING_PYRAMID = "fi_compute_game_vector_field_inpainting_pyramid";
        FI_OPTICAL_FLOW_VECTOR_FIELD = "fi_optical_flow_vector_field";
        FI_DISOCCLUSION_MASK = "fi_disocclusion_mask";
        FI_INTERPOLATION = "fi_interpolation";
        FI_COMPUTE_INPAINTING_PYRAMID = "fi_compute_inpainting_pyramid";
        FI_INPAINTING = "fi_inpainting";
    }

    #[cfg(test)]
    pub const ALL: &[(&str, &[u8])] = &[
        ("fsr3up_prepare_inputs", FSR3UP_PREPARE_INPUTS),
        ("fsr3up_luma_pyramid", FSR3UP_LUMA_PYRAMID),
        ("fsr3up_shading_change_pyramid", FSR3UP_SHADING_CHANGE_PYRAMID),
        ("fsr3up_shading_change", FSR3UP_SHADING_CHANGE),
        ("fsr3up_prepare_reactivity", FSR3UP_PREPARE_REACTIVITY),
        ("fsr3up_luma_instability", FSR3UP_LUMA_INSTABILITY),
        ("fsr3up_accumulate", FSR3UP_ACCUMULATE),
        ("fsr3up_accumulate_sharpen", FSR3UP_ACCUMULATE_SHARPEN),
        ("fsr3up_rcas", FSR3UP_RCAS),
        ("of_prepare_luma", OF_PREPARE_LUMA),
        ("of_compute_luminance_pyramid", OF_COMPUTE_LUMINANCE_PYRAMID),
        ("of_generate_scd_histogram", OF_GENERATE_SCD_HISTOGRAM),
        ("of_compute_scd_divergence", OF_COMPUTE_SCD_DIVERGENCE),
        ("of_compute_optical_flow_v5", OF_COMPUTE_OPTICAL_FLOW_V5),
        ("of_filter_optical_flow_v5", OF_FILTER_OPTICAL_FLOW_V5),
        ("of_scale_optical_flow_v5", OF_SCALE_OPTICAL_FLOW_V5),
        ("fi_reconstruct_and_dilate", FI_RECONSTRUCT_AND_DILATE),
        ("fi_setup", FI_SETUP),
        ("fi_reconstruct_previous_depth", FI_RECONSTRUCT_PREVIOUS_DEPTH),
        ("fi_game_motion_vector_field", FI_GAME_MOTION_VECTOR_FIELD),
        ("fi_compute_game_vector_field_inpainting_pyramid", FI_COMPUTE_GAME_VECTOR_FIELD_INPAINTING_PYRAMID),
        ("fi_optical_flow_vector_field", FI_OPTICAL_FLOW_VECTOR_FIELD),
        ("fi_disocclusion_mask", FI_DISOCCLUSION_MASK),
        ("fi_interpolation", FI_INTERPOLATION),
        ("fi_compute_inpainting_pyramid", FI_COMPUTE_INPAINTING_PYRAMID),
        ("fi_inpainting", FI_INPAINTING),
    ];
}
