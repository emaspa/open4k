//! NVIDIA NGX (DLSS) integration. Placeholder until the shim lands.

use std::ffi::CString;

use ash::vk;

/// Instance extensions NGX needs for DLSS and DLSS frame generation.
pub fn instance_extensions() -> Vec<CString> {
    Vec::new()
}

/// Device extensions NGX needs for DLSS and DLSS frame generation.
pub fn device_extensions(_instance: vk::Instance, _phys: vk::PhysicalDevice) -> Vec<CString> {
    Vec::new()
}
