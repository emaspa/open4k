# Frame generation

A capture card delivers finished frames, with no motion vectors and no depth.
Open4K estimates motion itself, in WGSL compute shaders that run on any Vulkan
GPU:

1. Build a luma pyramid at the chosen motion quality (640, 960 or 1440 px wide).
2. Hierarchical block matching, forward and backward, with quarter-pel
   refinement and a smoothness term, followed by a median filter.
3. Occlusion repair. Vectors that fail the forward/backward consistency check
   are refilled from the nearest reliable neighbour that isn't moving with the
   occluder.
4. Bilateral motion search at the in-between time *t*, seeded from the
   forward and backward fields.
5. Per-pixel interpolation. Each pixel picks the best of five candidate vectors
   and blends both frames by visibility.

The display runs one source frame behind so there is always a "next" frame to
interpolate towards. At 30 fps input that adds 33 ms of latency. The headless
test moves an object across a textured background and checks that the
generated frame at *t* = 0.5 places it within 3 px of the true midpoint
(measured: 2.2 px).

## DLSS

The same motion field also feeds NVIDIA's models. A shader turns the block
field into one vector per source pixel (choosing between the smooth vector and
the neighbouring block vectors by patch matching, so object edges stay
sharp). Depth is a flat plane and the camera matrices are identity, because a
video has neither. With that:

- **DLSS Super Resolution** runs once per captured frame, at the quality mode
  that matches the source-to-output ratio. There is no camera jitter in
  captured video, so DLSS gains detail only from the content's own sub-pixel
  motion. On test content it matches or beats Lanczos but doesn't always beat
  FSR 1, so try both on your source.
- **DLSS Frame Generation** produces 1 to 5 frames between each pair of
  captured frames (multi-frame needs an RTX 50), on top of whichever upscaler
  is selected. "Adaptive" picks the multiplier nearest the display rate.

Measured on an RTX 5090 (driver 595.99): the exported motion vectors are off by
0.11 px rms on a sub-pixel pan, DLSS-G at 2× places a moving object 2.5 px
from the true midpoint, and 4× spaces its three frames within 5 px of linear
on a 43 px move.

## FSR 3

AMD's FSR 3 upscaler, optical flow and frame interpolation run from the
FidelityFX SDK's own HLSL, compiled to SPIR-V with dxc and dispatched through
wgpu (`crates/open4k/src/gpu/fsr3`). It needs no AMD driver or library, so it
runs on any GPU whose Vulkan driver supports SPIR-V passthrough and storage
images without a declared format. It gets the same motion vectors and flat
depth as DLSS.

- **FSR 3 frame generation** places a moving object within 0.7 px of the true
  midpoint, as a whole object rather than a cross-fade, and costs 1.2 ms per
  4K frame on an RTX 5090.
- **The FSR 3 upscaler** is tuned for jittered game frames. On video without
  jitter it ends up slightly softer than bilinear on a moving scene (27.8 dB
  against 28.1 dB, with FSR 1 at 29.0 dB), so it's there mainly for
  completeness. FSR 3 frame generation works on top of any upscaler, so FSR 1
  with FSR 3 frame generation is a good combination.

The vendored shaders are in `third_party/fidelityfx` with a note on the two
edits Vulkan needed. The compiled `.spv` files are committed, so building
needs no dxc; `tools/fsr3/build-shaders.sh` regenerates them.

Still planned: `VK_NV_optical_flow` as a motion source on NVIDIA, RIFE through
ONNX Runtime, and NVIDIA Image Scaling. lsfg-vk was ruled out because its
CC BY-NC-ND licence doesn't allow including it here. RTX Video Super Resolution
only exists on Windows.
