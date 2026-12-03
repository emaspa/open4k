# AMD FidelityFX shaders (vendored)

These are the HLSL sources Open4K needs for FSR 3: the temporal upscaler, the
optical flow, frame interpolation, and the shared FidelityFX core and SPD
headers. They come from the AMD FidelityFX SDK, GPUOpen-LibrariesAndSDKs/FidelityFX-SDK,
at commit 7539ae8, under `Kits/FidelityFX/`. The directory layout below
`Kits/FidelityFX/` is unchanged.

## Licence

`LICENSE.md` is the SDK's own licence file, copied unchanged. Most of it covers
AMD's prebuilt binaries. Every file vendored here appears in its list of
source files under the MIT licence (the section that starts "These source
files"), and each one carries the MIT header. Only the MIT-licensed shader
sources are vendored. No binaries or other SDK code are included.

## Changes from upstream

Open4K compiles these with dxc to SPIR-V for Vulkan (`tools/fsr3/build-shaders.sh`).
Two kinds of edit were needed. Each is marked with an `Open4K` comment or a
`[[vk::image_format("r32ui")]]` attribute:

- **Atomic images.** Under Vulkan, the UAVs that are targets of `InterlockedAdd`,
  `InterlockedMax` and similar must have an explicit `r32ui` format, so those
  declarations carry `[[vk::image_format("r32ui")]]`. The affected files are
  `ffx_fsr3upscaler_callbacks_hlsl.h`, `ffx_frameinterpolation_callbacks_hlsl.h`
  and `ffx_opticalflow_callbacks_hlsl.h`.
- **Frame interpolation output.** The upstream `rw_output` is a 3-component
  `RWTexture2D` when the inpainting mask is bound separately. Writing three
  components to an RGBA16F image leaves alpha undefined, and on NVIDIA that
  produced inf in the output. In `ffx_frameinterpolation_callbacks_hlsl.h` it is
  now declared 4-wide and stored with alpha 1.

The compiled `.spv` files are committed under `crates/open4k/src/gpu/fsr3/spv/`,
so building Open4K does not need dxc.
