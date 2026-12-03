//! Builds the NGX (DLSS) shim when the NVIDIA DLSS SDK is available.
//!
//! The SDK is not part of this repository: its licence doesn't allow mixing
//! it into GPL source. Point `OPEN4K_DLSS_SDK` at a checkout of
//! https://github.com/NVIDIA/DLSS, or place it at `../third_party/DLSS` next
//! to the workspace. Without it, Open4K builds without DLSS.

use std::path::{Path, PathBuf};

fn sdk_ok(p: &Path) -> bool {
    p.join("include/nvsdk_ngx.h").is_file() && p.join("lib/Linux_x86_64/libnvsdk_ngx.a").is_file()
}

fn main() {
    println!("cargo::rustc-check-cfg=cfg(has_dlss)");
    println!("cargo:rerun-if-env-changed=OPEN4K_DLSS_SDK");
    println!("cargo:rerun-if-changed=src/gpu/ngx/shim.cpp");
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var_os("CARGO_FEATURE_DLSS").is_none() {
        return;
    }
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(p) = std::env::var_os("OPEN4K_DLSS_SDK") {
        candidates.push(PathBuf::from(p));
    }
    candidates.push(manifest.join("../../../third_party/DLSS"));
    candidates.push(manifest.join("../../third_party/DLSS"));
    let Some(sdk) = candidates.into_iter().find(|p| sdk_ok(p)) else {
        println!("cargo:warning=DLSS SDK not found, building without DLSS (set OPEN4K_DLSS_SDK)");
        return;
    };
    build_shim(&sdk.canonicalize().unwrap());
}

#[cfg(not(feature = "dlss"))]
fn build_shim(_sdk: &Path) {}

#[cfg(feature = "dlss")]
fn build_shim(sdk: &Path) {
    cc::Build::new()
        .cpp(true)
        .file("src/gpu/ngx/shim.cpp")
        .include(sdk.join("include"))
        .flag_if_supported("-std=c++17")
        .flag_if_supported("-Wno-unused-parameter")
        .flag_if_supported("-Wno-missing-field-initializers")
        .compile("open4k_ngx");
    println!("cargo:rustc-link-search=native={}", sdk.join("lib/Linux_x86_64").display());
    println!("cargo:rustc-link-lib=static=nvsdk_ngx");
    println!("cargo:rustc-link-lib=dylib=stdc++");
    println!("cargo:rustc-link-lib=dylib=dl");
    println!("cargo:rustc-cfg=has_dlss");
    println!("cargo:rustc-env=OPEN4K_DLSS_SDK_LIBS={}", sdk.join("lib/Linux_x86_64/rel").display());
}
