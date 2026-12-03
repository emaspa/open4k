#!/usr/bin/env bash
# Compile the vendored FSR 3 compute shaders (third_party/fidelityfx, MIT) to
# SPIR-V for crates/open4k/src/gpu/fsr3/spv/. The .spv files are committed, so
# a normal `cargo build` needs neither dxc nor the FidelityFX SDK. Re-run this
# after changing the vendored HLSL or the permutation choices below.
#
# Usage: tools/fsr3/build-shaders.sh [path/to/dxc]
# dxc: Linux release of https://github.com/microsoft/DirectXShaderCompiler
# (built and tested with v1.10.2611).
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
DXC="${1:-${DXC:-dxc}}"
V="$ROOT/third_party/fidelityfx"
OUT="$ROOT/crates/open4k/src/gpu/fsr3/spv"
mkdir -p "$OUT"

# Register -> binding mapping (descriptor set 0). The Rust side reflects the
# SPIR-V, so these only need to keep the four register classes apart.
#   b# (constant buffers) -> 0..   s# (samplers) -> 8..
#   t# (SRVs)             -> 16..  u# (UAVs)     -> 64..
COMMON=(
  -spirv -T cs_6_2 -E CS -HV 2021 -O3
  -fspv-target-env=vulkan1.1
  -fvk-use-dx-layout                 # cbuffer offsets match the C structs
  -fvk-b-shift 0 0 -fvk-s-shift 8 0 -fvk-t-shift 16 0 -fvk-u-shift 64 0
  -fspv-use-unknown-image-format     # device enables storage *WithoutFormat
  -DFFX_GPU=1 -DFFX_HLSL=1
  -DFFX_HALF=0                       # 32-bit math everywhere
  -I "$V/api/internal/gpu"
)

# Permutations, matching what the SDK picks for an NVIDIA (wave32, no LUT)
# device with these context flags: LDR input, render-resolution motion
# vectors, no jitter, non-inverted depth.
UPSCALER=(
  "${COMMON[@]}" -I "$V/upscalers/fsr3/include/gpu"
  -DFFX_FSR3UPSCALER_OPTION_HDR_COLOR_INPUT=0
  -DFFX_FSR3UPSCALER_OPTION_LOW_RESOLUTION_MOTION_VECTORS=1
  -DFFX_FSR3UPSCALER_OPTION_JITTERED_MOTION_VECTORS=0
  -DFFX_FSR3UPSCALER_OPTION_INVERTED_DEPTH=0
  -DFFX_FSR3UPSCALER_OPTION_REPROJECT_USE_LANCZOS_TYPE=0
)
FRAMEGEN=(
  "${COMMON[@]}" -I "$V/framegeneration/fsr3/include/gpu"
  -DFFX_FRAMEINTERPOLATION_OPTION_LOW_RES_MOTION_VECTORS=1
  -DFFX_FRAMEINTERPOLATION_OPTION_JITTER_MOTION_VECTORS=0
  -DFFX_FRAMEINTERPOLATION_OPTION_JITTERED_MOTION_VECTORS=0
  -DFFX_FRAMEINTERPOLATION_OPTION_INVERTED_DEPTH=0
  -DFFX_OPTICALFLOW_OPTION_HDR_COLOR_INPUT=0
)

compile() { # name flags-array-name source [extra defines...]
  local name="$1" arr="$2" src="$3"; shift 3
  local -n flags="$arr"
  echo "  $name"
  "$DXC" "${flags[@]}" "$@" "$src" -Fo "$OUT/$name.spv"
}

echo "FSR 3 upscaler"
U="$V/upscalers/fsr3/internal/shaders"
for p in prepare_inputs luma_pyramid shading_change_pyramid shading_change prepare_reactivity luma_instability rcas; do
  compile "fsr3up_$p" UPSCALER "$U/ffx_fsr3upscaler_${p}_pass.hlsl" -DFFX_FSR3UPSCALER_OPTION_APPLY_SHARPENING=0
done
compile fsr3up_accumulate UPSCALER "$U/ffx_fsr3upscaler_accumulate_pass.hlsl" -DFFX_FSR3UPSCALER_OPTION_APPLY_SHARPENING=0
compile fsr3up_accumulate_sharpen UPSCALER "$U/ffx_fsr3upscaler_accumulate_pass.hlsl" -DFFX_FSR3UPSCALER_OPTION_APPLY_SHARPENING=1

echo "FSR 3 optical flow"
F="$V/framegeneration/fsr3/internal/shaders"
for p in prepare_luma compute_luminance_pyramid generate_scd_histogram compute_scd_divergence; do
  compile "of_$p" FRAMEGEN "$F/ffx_opticalflow_${p}_pass.hlsl"
done
compile of_compute_optical_flow_v5 FRAMEGEN "$F/ffx_opticalflow_compute_optical_flow_advanced_pass_v5.hlsl"
compile of_filter_optical_flow_v5 FRAMEGEN "$F/ffx_opticalflow_filter_optical_flow_pass_v5.hlsl"
compile of_scale_optical_flow_v5 FRAMEGEN "$F/ffx_opticalflow_scale_optical_flow_advanced_pass_v5.hlsl"

echo "FSR 3 frame interpolation"
for p in reconstruct_and_dilate setup reconstruct_previous_depth game_motion_vector_field \
         compute_game_vector_field_inpainting_pyramid optical_flow_vector_field disocclusion_mask \
         compute_inpainting_pyramid inpainting; do
  compile "fi_$p" FRAMEGEN "$F/ffx_frameinterpolation_${p}_pass.hlsl"
done
compile fi_interpolation FRAMEGEN "$F/ffx_frameinterpolation_pass.hlsl"
echo "done: $(ls "$OUT"/*.spv | wc -l) shaders in $OUT"
