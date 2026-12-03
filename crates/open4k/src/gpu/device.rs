//! Vulkan instance and device creation.
//!
//! wgpu normally creates the device itself, but two things need more than
//! its defaults:
//! - NGX (DLSS) needs extra instance and device extensions.
//! - The FSR 3 compute shaders are compiled from HLSL and access storage
//!   images without a declared format, which needs the
//!   `shaderStorageImage{Read,Write}WithoutFormat` core features.
//!
//! So the device is created here with ash, from the extension and feature
//! lists wgpu-hal would use plus our additions, then wrapped back into wgpu
//! and handed to egui as an existing setup.

use std::ffi::{CStr, c_char};

use anyhow::{Context, Result, anyhow};
use ash::vk;
use wgpu::hal;

type HalVulkan = hal::api::Vulkan;

pub struct Gpu {
    pub instance: wgpu::Instance,
    pub adapter: wgpu::Adapter,
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub caps: GpuCaps,
}

/// What the device was created with, beyond wgpu's own requirements.
#[derive(Clone, Debug, Default)]
pub struct GpuCaps {
    /// Storage images can be read and written without a format in SPIR-V.
    pub storage_without_format: bool,
    /// SPIR-V passthrough shader modules are available.
    pub passthrough: bool,
    /// Every extension NGX asked for was enabled.
    pub ngx_extensions: bool,
}

impl GpuCaps {
    /// Whether the FSR 3 passes can run on this device.
    pub fn fsr3(&self) -> bool {
        self.storage_without_format && self.passthrough
    }
}

pub fn limits() -> wgpu::Limits {
    wgpu::Limits {
        max_texture_dimension_2d: 8192,
        // FSR 3 frame interpolation binds a 12-level pyramid plus its inputs.
        max_storage_textures_per_shader_stage: 16,
        ..wgpu::Limits::default()
    }
}

fn leak(s: &CStr) -> &'static CStr {
    Box::leak(s.to_owned().into_boxed_c_str())
}

/// Create the instance, pick the high-performance adapter and open a device.
/// `want_ngx` asks NGX for its extension requirements and enables them.
pub fn create(want_ngx: bool) -> Result<Gpu> {
    let flags = wgpu::InstanceFlags::from_build_config().with_env();
    let ngx_instance_exts: Vec<&'static CStr> =
        if want_ngx { super::ngx::instance_extensions().iter().map(|s| leak(s)).collect() } else { Vec::new() };
    let mut missing_instance_ext = false;
    let missing_flag = &mut missing_instance_ext as *mut bool as usize;

    let hal_instance = unsafe {
        <HalVulkan as hal::Api>::Instance::init_with_callback(
            &hal::InstanceDescriptor {
                name: "open4k",
                flags,
                memory_budget_thresholds: Default::default(),
                backend_options: Default::default(),
                telemetry: None,
                display: None,
            },
            Some(Box::new(move |args: hal::vulkan::CreateInstanceCallbackArgs| {
                let supported = args.entry.enumerate_instance_extension_properties(None).unwrap_or_default();
                for ext in &ngx_instance_exts {
                    if args.extensions.contains(ext) {
                        continue;
                    }
                    if supported.iter().any(|p| p.extension_name_as_c_str().ok() == Some(*ext)) {
                        args.extensions.push(ext);
                    } else {
                        tracing::warn!("instance extension {ext:?} requested by NGX is not available");
                        // SAFETY: the callback runs synchronously inside init_with_callback.
                        *(missing_flag as *mut bool) = true;
                    }
                }
            })),
        )
    }
    .map_err(|e| anyhow!("Vulkan instance: {e}"))?;
    let instance = unsafe { wgpu::Instance::from_hal::<HalVulkan>(hal_instance) };

    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        compatible_surface: None,
        ..Default::default()
    }))
    .context("no Vulkan adapter")?;

    let mut features = super::wanted_features(&adapter);
    if adapter.features().contains(wgpu::Features::PASSTHROUGH_SHADERS) {
        features |= wgpu::Features::PASSTHROUGH_SHADERS;
    }
    let limits = limits();

    let (open, caps) = {
        let hal_adapter = unsafe { adapter.as_hal::<HalVulkan>() }.context("adapter is not Vulkan")?;
        let shared = hal_adapter.shared_instance();
        let raw_instance: &ash::Instance = shared.raw_instance();
        let phys = hal_adapter.raw_physical_device();

        let mut exts = hal_adapter.required_device_extensions(features);
        let available = unsafe { raw_instance.enumerate_device_extension_properties(phys) }.unwrap_or_default();
        let has = |e: &CStr| available.iter().any(|p| p.extension_name_as_c_str().ok() == Some(e));
        let mut ngx_ok = want_ngx && !missing_instance_ext;
        if want_ngx {
            for ext in super::ngx::device_extensions(raw_instance.handle(), phys) {
                let ext = leak(&ext);
                if exts.contains(&ext) {
                    continue;
                }
                if has(ext) {
                    exts.push(ext);
                } else {
                    tracing::warn!("device extension {ext:?} requested by NGX is not available");
                    ngx_ok = false;
                }
            }
        }

        let mut phd = hal_adapter.physical_device_features(&exts, features);
        let priorities = [1.0f32];
        let queue_infos = [vk::DeviceQueueCreateInfo::default().queue_family_index(0).queue_priorities(&priorities)];
        let names: Vec<*const c_char> = exts.iter().map(|s| s.as_ptr()).collect();
        let info = vk::DeviceCreateInfo::default().queue_create_infos(&queue_infos).enabled_extension_names(&names);
        let mut info = phd.add_to_device_create(info);

        // wgpu-hal sets pEnabledFeatures to its own core feature struct; copy
        // it and switch on the two storage-image features on top.
        let supported = unsafe { raw_instance.get_physical_device_features(phys) };
        let mut core = unsafe { *info.p_enabled_features };
        core.shader_storage_image_read_without_format = supported.shader_storage_image_read_without_format;
        core.shader_storage_image_write_without_format = supported.shader_storage_image_write_without_format;
        info.p_enabled_features = &core;
        let storage_without_format = supported.shader_storage_image_read_without_format == vk::TRUE
            && supported.shader_storage_image_write_without_format == vk::TRUE;

        let raw_device = unsafe { raw_instance.create_device(phys, &info, None) }.context("vkCreateDevice")?;
        let open = unsafe {
            hal_adapter.device_from_raw(raw_device, None, &exts, features, &limits, &wgpu::MemoryHints::Performance, 0, 0)
        }
        .map_err(|e| anyhow!("wgpu-hal device: {e}"))?;
        let caps = GpuCaps {
            storage_without_format,
            passthrough: features.contains(wgpu::Features::PASSTHROUGH_SHADERS),
            ngx_extensions: ngx_ok,
        };
        (open, caps)
    };

    let (device, queue) = unsafe {
        adapter.create_device_from_hal(
            open,
            &wgpu::DeviceDescriptor {
                label: Some("open4k"),
                required_features: features,
                required_limits: limits,
                memory_hints: wgpu::MemoryHints::Performance,
                ..Default::default()
            },
        )
    }
    .context("wgpu device")?;
    tracing::info!("GPU: {} ({:?})", adapter.get_info().name, caps);
    Ok(Gpu { instance, adapter, device, queue, caps })
}
