//! NVIDIA NGX: DLSS Super Resolution and DLSS Frame Generation on Vulkan.
//!
//! The NGX calls are recorded into their own command encoders through
//! `as_hal_mut` (wgpu doesn't allow mixing raw and wgpu commands in one
//! encoder). Before such an encoder, the caller moves the inputs to the
//! sampled-read layout and the outputs to the storage layout with
//! [`prepare`], which is what NGX expects and restores afterwards.
//!
//! Without the DLSS SDK at build time (`has_dlss` unset) everything here
//! reports "not available".

// Without the SDK most of this module is stubs that never construct values.
#![cfg_attr(not(has_dlss), allow(dead_code))]

use std::ffi::CString;
#[cfg(has_dlss)]
use std::ffi::{CStr, c_char, c_void};
use std::sync::OnceLock;

use anyhow::Result;
#[cfg(has_dlss)]
use anyhow::{anyhow, bail};
use ash::vk;

/// What NGX reported at startup.
#[derive(Clone, Debug, Default)]
pub struct NgxInfo {
    pub dlss: bool,
    pub dlssg: bool,
    /// Largest number of generated frames per real frame (3 means 4×).
    pub mfg_max: u32,
    /// Why NGX isn't usable, if it isn't.
    pub error: Option<String>,
}

static INFO: OnceLock<NgxInfo> = OnceLock::new();

pub fn info() -> NgxInfo {
    INFO.get().cloned().unwrap_or_else(|| NgxInfo {
        error: Some(if cfg!(has_dlss) { "NGX not initialised".into() } else { "built without the DLSS SDK".into() }),
        ..Default::default()
    })
}

/// DLSS quality modes (NVSDK_NGX_PerfQuality_Value).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Quality {
    Performance = 0,
    Balanced = 1,
    Quality = 2,
    UltraPerformance = 3,
    Dlaa = 5,
}

impl Quality {
    /// Nominal render-to-output scale of each mode.
    fn scale(self) -> f32 {
        match self {
            Self::UltraPerformance => 1.0 / 3.0,
            Self::Performance => 0.5,
            Self::Balanced => 0.58,
            Self::Quality => 2.0 / 3.0,
            Self::Dlaa => 1.0,
        }
    }

    const ALL: [Quality; 5] = [Self::Dlaa, Self::Quality, Self::Balanced, Self::Performance, Self::UltraPerformance];
}

// ---------------------------------------------------------------------------
// Paths
// ---------------------------------------------------------------------------

type WChar = libc::wchar_t;

fn wide(s: &str) -> Vec<WChar> {
    s.chars().map(|c| c as WChar).chain(std::iter::once(0)).collect()
}

/// Where NGX keeps logs and caches, and where it looks for the DLSS
/// libraries (`libnvidia-ngx-dlss*.so.*`).
#[cfg_attr(not(has_dlss), allow(dead_code))]
struct Paths {
    data: Vec<WChar>,
    /// Backing storage for `ptrs`.
    _libs: Vec<Vec<WChar>>,
    ptrs: Vec<*const WChar>,
}

#[cfg_attr(not(has_dlss), allow(dead_code))]
impl Paths {
    fn new() -> Self {
        let data = directories::ProjectDirs::from("io.github", "emaspa", "open4k")
            .map(|d| d.cache_dir().join("ngx"))
            .unwrap_or_else(|| std::env::temp_dir().join("open4k-ngx"));
        let _ = std::fs::create_dir_all(&data);
        let mut libs: Vec<String> = Vec::new();
        if let Ok(p) = std::env::var("OPEN4K_DLSS_LIBS") {
            libs.push(p);
        }
        if let Some(dir) = std::env::current_exe().ok().and_then(|p| p.parent().map(|p| p.to_path_buf())) {
            libs.push(dir.display().to_string());
            libs.push(dir.join("../lib/open4k").display().to_string());
        }
        if let Some(d) = directories::ProjectDirs::from("io.github", "emaspa", "open4k") {
            libs.push(d.data_dir().join("ngx").display().to_string());
        }
        if let Some(p) = option_env!("OPEN4K_DLSS_SDK_LIBS") {
            libs.push(p.to_string());
        }
        let libs: Vec<Vec<WChar>> = libs.iter().map(|s| wide(s)).collect();
        let ptrs = libs.iter().map(|v| v.as_ptr()).collect();
        Self { data: wide(&data.display().to_string()), _libs: libs, ptrs }
    }
}

// ---------------------------------------------------------------------------
// FFI
// ---------------------------------------------------------------------------

#[cfg(has_dlss)]
mod ffi {
    use super::*;

    #[repr(C)]
    #[derive(Clone, Copy, Debug)]
    pub struct O4kImage {
        pub view: vk::ImageView,
        pub image: vk::Image,
        pub format: vk::Format,
        pub width: u32,
        pub height: u32,
    }

    pub type NameCb = unsafe extern "C" fn(ctx: *mut c_void, name: *const c_char);

    unsafe extern "C" {
        pub fn o4k_ngx_instance_extensions(
            data_path: *const WChar,
            paths: *const *const WChar,
            npaths: u32,
            cb: NameCb,
            ctx: *mut c_void,
        ) -> i32;
        pub fn o4k_ngx_device_extensions(
            inst: vk::Instance,
            pd: vk::PhysicalDevice,
            data_path: *const WChar,
            paths: *const *const WChar,
            npaths: u32,
            cb: NameCb,
            ctx: *mut c_void,
        ) -> i32;
        pub fn o4k_ngx_init(
            inst: vk::Instance,
            pd: vk::PhysicalDevice,
            dev: vk::Device,
            gipa: vk::PFN_vkGetInstanceProcAddr,
            gdpa: vk::PFN_vkGetDeviceProcAddr,
            data_path: *const WChar,
            paths: *const *const WChar,
            npaths: u32,
            dlss: *mut i32,
            dlssg: *mut i32,
            mfg_max: *mut u32,
            dlss_init: *mut i32,
            dlssg_init: *mut i32,
        ) -> i32;
        pub fn o4k_dlss_optimal(
            out_w: u32,
            out_h: u32,
            quality: i32,
            opt_w: *mut u32,
            opt_h: *mut u32,
            max_w: *mut u32,
            max_h: *mut u32,
            min_w: *mut u32,
            min_h: *mut u32,
        ) -> i32;
        pub fn o4k_dlss_create(
            cmd: vk::CommandBuffer,
            in_w: u32,
            in_h: u32,
            out_w: u32,
            out_h: u32,
            quality: i32,
            preset: i32,
            out: *mut *mut c_void,
        ) -> i32;
        pub fn o4k_dlss_evaluate(
            cmd: vk::CommandBuffer,
            h: *mut c_void,
            color: *const O4kImage,
            mv: *const O4kImage,
            depth: *const O4kImage,
            output: *const O4kImage,
            reset: i32,
            mv_scale_x: f32,
            mv_scale_y: f32,
            frame_ms: f32,
        ) -> i32;
        pub fn o4k_dlssg_create(
            cmd: vk::CommandBuffer,
            w: u32,
            h: u32,
            format: vk::Format,
            render_w: u32,
            render_h: u32,
            out: *mut *mut c_void,
        ) -> i32;
        pub fn o4k_dlssg_evaluate(
            cmd: vk::CommandBuffer,
            h: *mut c_void,
            backbuffer: *const O4kImage,
            depth: *const O4kImage,
            mv: *const O4kImage,
            out_interp: *const O4kImage,
            reset: i32,
            mf_count: u32,
            mf_index: u32,
            mv_scale_x: f32,
            mv_scale_y: f32,
        ) -> i32;
        pub fn o4k_ngx_release(h: *mut c_void);
        pub fn o4k_ngx_shutdown();
    }

    pub unsafe extern "C" fn collect(ctx: *mut c_void, name: *const c_char) {
        let v = unsafe { &mut *(ctx as *mut Vec<CString>) };
        let s = unsafe { CStr::from_ptr(name) }.to_owned();
        if !v.contains(&s) {
            v.push(s);
        }
    }
}

#[cfg(has_dlss)]
const NGX_SUCCESS: i32 = 1;

#[cfg(has_dlss)]
fn ngx_ok(r: i32) -> bool {
    (r as u32 & 0xFFF0_0000) != 0xBAD0_0000
}

#[cfg(has_dlss)]
fn ngx_err(what: &str, r: i32) -> anyhow::Error {
    anyhow!("{what} failed: NGX result {:#010x}", r as u32)
}

// ---------------------------------------------------------------------------
// Startup
// ---------------------------------------------------------------------------

/// Instance extensions NGX needs for DLSS and DLSS frame generation.
pub fn instance_extensions() -> Vec<CString> {
    #[cfg(has_dlss)]
    {
        let paths = Paths::new();
        let mut out: Vec<CString> = Vec::new();
        unsafe {
            ffi::o4k_ngx_instance_extensions(
                paths.data.as_ptr(),
                paths.ptrs.as_ptr(),
                paths.ptrs.len() as u32,
                ffi::collect,
                &mut out as *mut _ as *mut c_void,
            );
        }
        out
    }
    #[cfg(not(has_dlss))]
    Vec::new()
}

/// Device extensions NGX needs for DLSS and DLSS frame generation.
pub fn device_extensions(instance: vk::Instance, phys: vk::PhysicalDevice) -> Vec<CString> {
    #[cfg(has_dlss)]
    {
        let paths = Paths::new();
        let mut out: Vec<CString> = Vec::new();
        unsafe {
            ffi::o4k_ngx_device_extensions(
                instance,
                phys,
                paths.data.as_ptr(),
                paths.ptrs.as_ptr(),
                paths.ptrs.len() as u32,
                ffi::collect,
                &mut out as *mut _ as *mut c_void,
            );
        }
        out
    }
    #[cfg(not(has_dlss))]
    {
        let _ = (instance, phys);
        Vec::new()
    }
}

/// Initialise NGX on the app's device. Call once, from the thread that
/// will use DLSS (NGX isn't thread-safe), before any DLSS feature is made.
pub fn init(device: &wgpu::Device, extensions_ok: bool) -> NgxInfo {
    let info = init_inner(device, extensions_ok).unwrap_or_else(|e| NgxInfo { error: Some(format!("{e:#}")), ..Default::default() });
    match &info.error {
        Some(e) => tracing::info!("DLSS unavailable: {e}"),
        None => tracing::info!("NGX: DLSS {} · frame generation {} · up to {}×", info.dlss, info.dlssg, info.mfg_max + 1),
    }
    let _ = INFO.set(info.clone());
    info
}

/// Shut NGX down. Call after every DLSS feature is dropped and while the
/// Vulkan device is still alive: left to process exit, NGX's frame
/// generation module calls into a driver that has already been unloaded.
pub fn shutdown() {
    #[cfg(has_dlss)]
    if INFO.get().is_some_and(|i| i.error.is_none()) {
        unsafe { ffi::o4k_ngx_shutdown() };
    }
}

#[cfg(has_dlss)]
fn init_inner(device: &wgpu::Device, extensions_ok: bool) -> Result<NgxInfo> {
    if !extensions_ok {
        bail!("the Vulkan device lacks extensions NGX needs");
    }
    let hal = unsafe { device.as_hal::<wgpu::hal::api::Vulkan>() }.ok_or_else(|| anyhow!("not a Vulkan device"))?;
    let shared = hal.shared_instance();
    let instance = shared.raw_instance();
    let gipa = shared.entry().static_fn().get_instance_proc_addr;
    let gdpa = instance.fp_v1_0().get_device_proc_addr;
    let paths = Paths::new();
    let (mut dlss, mut dlssg, mut mfg, mut ir_s, mut ir_g) = (0i32, 0i32, 0u32, 0i32, 0i32);
    let r = unsafe {
        ffi::o4k_ngx_init(
            instance.handle(),
            hal.raw_physical_device(),
            hal.raw_device().handle(),
            gipa,
            gdpa,
            paths.data.as_ptr(),
            paths.ptrs.as_ptr(),
            paths.ptrs.len() as u32,
            &mut dlss,
            &mut dlssg,
            &mut mfg,
            &mut ir_s,
            &mut ir_g,
        )
    };
    if !ngx_ok(r) {
        return Err(ngx_err("NGX init", r));
    }
    let mut info = NgxInfo { dlss: dlss != 0, dlssg: dlssg != 0, mfg_max: mfg.max(if dlssg != 0 { 1 } else { 0 }), error: None };
    if !info.dlss && !info.dlssg {
        info.error = Some(format!(
            "NGX found no DLSS libraries (init results {:#x} / {:#x}); put libnvidia-ngx-dlss*.so.* in ~/.local/share/open4k/ngx or set OPEN4K_DLSS_LIBS",
            ir_s as u32, ir_g as u32
        ));
    }
    Ok(info)
}

#[cfg(not(has_dlss))]
fn init_inner(_device: &wgpu::Device, _extensions_ok: bool) -> Result<NgxInfo> {
    Err(anyhow::anyhow!("built without the DLSS SDK"))
}

// ---------------------------------------------------------------------------
// Command recording helpers
// ---------------------------------------------------------------------------

/// Put NGX inputs in the sampled-read layout and outputs in the storage
/// layout, in a wgpu encoder that is submitted before the NGX encoder.
pub fn prepare(enc: &mut wgpu::CommandEncoder, inputs: &[&wgpu::Texture], outputs: &[&wgpu::Texture]) {
    let tex = inputs
        .iter()
        .map(|t| wgpu::TextureTransition { texture: *t, selector: None, state: wgpu::TextureUses::RESOURCE })
        .chain(outputs.iter().map(|t| wgpu::TextureTransition {
            texture: *t,
            selector: None,
            state: wgpu::TextureUses::STORAGE_READ_WRITE,
        }));
    enc.transition_resources(std::iter::empty(), tex);
}

#[cfg(has_dlss)]
fn full_barrier(dev: &ash::Device, cb: vk::CommandBuffer) {
    let mb = vk::MemoryBarrier::default()
        .src_access_mask(vk::AccessFlags::MEMORY_WRITE)
        .dst_access_mask(vk::AccessFlags::MEMORY_READ | vk::AccessFlags::MEMORY_WRITE);
    unsafe {
        dev.cmd_pipeline_barrier(
            cb,
            vk::PipelineStageFlags::ALL_COMMANDS,
            vk::PipelineStageFlags::ALL_COMMANDS,
            vk::DependencyFlags::empty(),
            &[mb],
            &[],
            &[],
        );
    }
}

/// Record raw Vulkan commands into a fresh encoder.
#[cfg(has_dlss)]
fn raw_commands<R>(device: &wgpu::Device, label: &str, f: impl FnOnce(vk::CommandBuffer) -> R) -> (wgpu::CommandBuffer, R) {
    let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some(label) });
    let hal_dev = unsafe { device.as_hal::<wgpu::hal::api::Vulkan>() }.expect("Vulkan device");
    let raw = hal_dev.raw_device().clone();
    drop(hal_dev);
    let r = unsafe {
        enc.as_hal_mut::<wgpu::hal::api::Vulkan, _, _>(|e| {
            let e = e.expect("open Vulkan encoder");
            let cb = e.raw_handle();
            full_barrier(&raw, cb);
            let r = f(cb);
            full_barrier(&raw, cb);
            r
        })
    };
    (enc.finish(), r)
}

#[cfg(has_dlss)]
fn vk_format(f: wgpu::TextureFormat) -> vk::Format {
    use wgpu::TextureFormat as F;
    match f {
        F::Rgba16Float => vk::Format::R16G16B16A16_SFLOAT,
        F::Rgba8Unorm => vk::Format::R8G8B8A8_UNORM,
        F::Bgra8Unorm => vk::Format::B8G8R8A8_UNORM,
        F::Rgb10a2Unorm => vk::Format::A2B10G10R10_UNORM_PACK32,
        F::Rg32Float => vk::Format::R32G32_SFLOAT,
        F::Rg16Float => vk::Format::R16G16_SFLOAT,
        F::R32Float => vk::Format::R32_SFLOAT,
        F::R16Float => vk::Format::R16_SFLOAT,
        other => panic!("no NGX mapping for {other:?}"),
    }
}

/// A texture as NGX sees it.
#[cfg(has_dlss)]
fn image(tex: &wgpu::Texture, view: &wgpu::TextureView) -> ffi::O4kImage {
    let image = unsafe { tex.as_hal::<wgpu::hal::api::Vulkan>().expect("Vulkan texture").raw_handle() };
    let view = unsafe { view.as_hal::<wgpu::hal::api::Vulkan>().expect("Vulkan view").raw_handle() };
    ffi::O4kImage { view, image, format: vk_format(tex.format()), width: tex.width(), height: tex.height() }
}

// ---------------------------------------------------------------------------
// DLSS Super Resolution
// ---------------------------------------------------------------------------

pub struct Dlss {
    #[cfg(has_dlss)]
    handle: *mut c_void,
    pub quality: Quality,
    device: wgpu::Device,
}

// The handle is only used from the UI thread; NGX objects aren't tied to a thread.
unsafe impl Send for Dlss {}

/// Pick the quality mode whose accepted render-size range contains `input`
/// for this output size, preferring the one whose nominal scale is closest.
pub fn dlss_quality_for(input: (u32, u32), output: (u32, u32)) -> Option<Quality> {
    #[cfg(has_dlss)]
    {
        if !info().dlss {
            return None;
        }
        let ratio = input.0 as f32 / output.0.max(1) as f32;
        let mut best: Option<(f32, Quality)> = None;
        for q in Quality::ALL {
            let (mut ow, mut oh, mut xw, mut xh, mut nw, mut nh) = (0, 0, 0, 0, 0, 0);
            let r = unsafe {
                ffi::o4k_dlss_optimal(output.0, output.1, q as i32, &mut ow, &mut oh, &mut xw, &mut xh, &mut nw, &mut nh)
            };
            if !ngx_ok(r) || xw == 0 {
                continue;
            }
            let fits = input.0 >= nw && input.0 <= xw && input.1 >= nh && input.1 <= xh;
            if fits {
                let d = (q.scale() - ratio).abs();
                if best.is_none_or(|(bd, _)| d < bd) {
                    best = Some((d, q));
                }
            }
        }
        best.map(|(_, q)| q)
    }
    #[cfg(not(has_dlss))]
    {
        let _ = (input, output);
        None
    }
}

impl Dlss {
    /// Create the feature; returns the command buffer that must be submitted
    /// before the first evaluation.
    pub fn new(device: &wgpu::Device, input: (u32, u32), output: (u32, u32), quality: Quality) -> Result<(Self, wgpu::CommandBuffer)> {
        #[cfg(has_dlss)]
        {
            let mut handle: *mut c_void = std::ptr::null_mut();
            let (cmd, r) = raw_commands(device, "dlss-create", |cb| unsafe {
                ffi::o4k_dlss_create(cb, input.0, input.1, output.0, output.1, quality as i32, 0, &mut handle)
            });
            if !ngx_ok(r) || handle.is_null() {
                return Err(ngx_err("DLSS create", r));
            }
            Ok((Self { handle, quality, device: device.clone() }, cmd))
        }
        #[cfg(not(has_dlss))]
        {
            let _ = (device, input, output, quality);
            anyhow::bail!("built without the DLSS SDK")
        }
    }

    /// Record one DLSS evaluation. Before submitting it, the caller must
    /// have run [`prepare`] with `color`, `mv` and `depth` as inputs and
    /// `output` as output.
    #[allow(clippy::too_many_arguments)]
    pub fn encode(
        &self,
        color: (&wgpu::Texture, &wgpu::TextureView),
        mv: (&wgpu::Texture, &wgpu::TextureView),
        depth: (&wgpu::Texture, &wgpu::TextureView),
        output: (&wgpu::Texture, &wgpu::TextureView),
        reset: bool,
        frame_ms: f32,
    ) -> Result<wgpu::CommandBuffer> {
        #[cfg(has_dlss)]
        {
            let (c, m, d, o) = (image(color.0, color.1), image(mv.0, mv.1), image(depth.0, depth.1), image(output.0, output.1));
            let (cmd, r) = raw_commands(&self.device, "dlss", |cb| unsafe {
                ffi::o4k_dlss_evaluate(cb, self.handle, &c, &m, &d, &o, reset as i32, 1.0, 1.0, frame_ms)
            });
            if !ngx_ok(r) {
                return Err(ngx_err("DLSS evaluate", r));
            }
            Ok(cmd)
        }
        #[cfg(not(has_dlss))]
        {
            let _ = (color, mv, depth, output, reset, frame_ms);
            anyhow::bail!("built without the DLSS SDK")
        }
    }
}

impl Drop for Dlss {
    fn drop(&mut self) {
        #[cfg(has_dlss)]
        {
            let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
            unsafe { ffi::o4k_ngx_release(self.handle) };
        }
    }
}

// ---------------------------------------------------------------------------
// DLSS Frame Generation
// ---------------------------------------------------------------------------

pub struct DlssG {
    #[cfg(has_dlss)]
    handle: *mut c_void,
    device: wgpu::Device,
}

unsafe impl Send for DlssG {}

impl DlssG {
    pub fn new(device: &wgpu::Device, size: (u32, u32), format: wgpu::TextureFormat, render: (u32, u32)) -> Result<(Self, wgpu::CommandBuffer)> {
        #[cfg(has_dlss)]
        {
            let mut handle: *mut c_void = std::ptr::null_mut();
            let (cmd, r) = raw_commands(device, "dlssg-create", |cb| unsafe {
                ffi::o4k_dlssg_create(cb, size.0, size.1, vk_format(format), render.0, render.1, &mut handle)
            });
            if !ngx_ok(r) || handle.is_null() {
                return Err(ngx_err("DLSS frame generation create", r));
            }
            Ok((Self { handle, device: device.clone() }, cmd))
        }
        #[cfg(not(has_dlss))]
        {
            let _ = (device, size, format, render);
            anyhow::bail!("built without the DLSS SDK")
        }
    }

    /// Generate frame `index` (1-based) of `count` between the previous
    /// `backbuffer` passed in and this one. Same layout rules as
    /// [`Dlss::encode`]; `reset` drops the history.
    #[allow(clippy::too_many_arguments)]
    pub fn encode(
        &self,
        backbuffer: (&wgpu::Texture, &wgpu::TextureView),
        depth: (&wgpu::Texture, &wgpu::TextureView),
        mv: (&wgpu::Texture, &wgpu::TextureView),
        output: (&wgpu::Texture, &wgpu::TextureView),
        reset: bool,
        count: u32,
        index: u32,
    ) -> Result<wgpu::CommandBuffer> {
        #[cfg(has_dlss)]
        {
            let (b, d, m, o) = (image(backbuffer.0, backbuffer.1), image(depth.0, depth.1), image(mv.0, mv.1), image(output.0, output.1));
            let (cmd, r) = raw_commands(&self.device, "dlssg", |cb| unsafe {
                ffi::o4k_dlssg_evaluate(cb, self.handle, &b, &d, &m, &o, reset as i32, count, index, 1.0, 1.0)
            });
            if !ngx_ok(r) {
                return Err(ngx_err("DLSS frame generation evaluate", r));
            }
            let _ = NGX_SUCCESS;
            Ok(cmd)
        }
        #[cfg(not(has_dlss))]
        {
            let _ = (backbuffer, depth, mv, output, reset, count, index);
            anyhow::bail!("built without the DLSS SDK")
        }
    }
}

impl Drop for DlssG {
    fn drop(&mut self) {
        #[cfg(has_dlss)]
        {
            let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
            unsafe { ffi::o4k_ngx_release(self.handle) };
        }
    }
}
