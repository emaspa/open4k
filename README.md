# Open4K

A Linux viewer and recorder for HDMI capture cards, with GPU upscaling and
frame generation. It started from
[13bm/elgato4k-linux](https://github.com/13bm/elgato4k-linux), which reverse
engineered the vendor controls of the Elgato 4K X and 4K S. That project has
had no commits since February 2026, so its library now lives in
`crates/elgato4k` and the app is built around it.

Any UVC capture device works for viewing and recording. The 4K X and 4K S also
get their vendor controls: HDR tone mapping, HDMI colour range, EDID source,
custom EDID upload (4K X), USB speed (4K X), and audio input and hardware scaler
(4K S).

> Status: early. Everything below has been tested on an RTX 5090 (Vulkan)
> against a v4l2loopback test source, a test pattern and video files. It has
> **not** been tested with a real Elgato card yet.

## What it does

- Live preview with a source/mode picker, signal badge, stats overlay (Ctrl+I),
  fullscreen (F11 or double-click), toasts, and a side panel with Device,
  Picture, Enhance, Audio and Record tabs.
- Colour handling on the GPU. Input can be NV12, YUY2, UYVY, I420, P010, RGBA
  or BGRA, with BT.601/709/2020 matrices, limited or full range, and PQ/HLG to
  SDR tone mapping. Brightness, contrast, saturation and gamma sliders.
- Upscaling with NVIDIA DLSS, AMD FSR 3, AMD FSR 1 (EASU + RCAS sharpening),
  Lanczos-3 with anti-ringing, bicubic, bilinear or nearest. Output can follow the
  window, stay at source size, or be fixed at 1080p, 1440p or 2160p.
- Frame generation on captured video, with Open4K's own interpolation (any
  Vulkan GPU, adaptive or fixed 2× to 6×), NVIDIA DLSS Frame Generation (2×,
  or up to 6× with multi-frame generation on an RTX 50) or AMD FSR 3 frame
  generation (2×, any GPU). Details below.
- Recording to MKV or fragmented MP4. Encoders are detected at startup: NVENC
  (HEVC, H.264, AV1), VA-API, x264, x265 and SVT-AV1. Audio is Opus or AAC.
  You can record the original signal, which goes into the encoder without
  touching the GPU, or the enhanced output at its upscaled size and generated
  frame rate.
- Audio monitoring with volume, mute and a level meter. It picks the card's own
  audio interface automatically.
- Automatic reconnect with backoff (1 to 16 s) when a device stream errors out.
  A recording in progress keeps going in the same file.
- Screenshots of the enhanced frame (Ctrl+S). Ctrl+R toggles recording.

## Frame generation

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

### DLSS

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

### FSR 3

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

## Building

Rust 1.95 is pinned in `rust-toolchain.toml`, so rustup fetches it on first
build. GStreamer 1.24 or newer is needed. On Ubuntu:

```sh
sudo apt install pkg-config libusb-1.0-0-dev \
  libgstreamer1.0-dev libgstreamer-plugins-base1.0-dev \
  gstreamer1.0-plugins-good gstreamer1.0-plugins-bad gstreamer1.0-plugins-ugly \
  gstreamer1.0-libav   # AAC audio for MP4
cargo build --release -p open4k
./target/release/open4k
```

DLSS needs NVIDIA's DLSS SDK at build time, which isn't in this repository
(its licence doesn't allow mixing it into GPL source). Clone
https://github.com/NVIDIA/DLSS next to the workspace as `../third_party/DLSS`,
or point `OPEN4K_DLSS_SDK` at it. The build finds it, compiles a small C++
shim, and loads the DLSS libraries from the SDK at run time (or from
`OPEN4K_DLSS_LIBS`, the executable's directory, `../lib/open4k`, or
`~/.local/share/open4k/ngx`). Without the SDK, or with
`--no-default-features`, Open4K builds without DLSS and the options are greyed
out. `OPEN4K_NGX_LOG=1` prints NGX's own log.

Don't distribute binaries built with DLSS: they link NVIDIA's proprietary NGX
library into GPL code. Building it for your own use is fine.

Device controls need access to the card's USB and HID nodes. Run
`open4k --install-udev` once, or click "Install udev rule" on the Device tab.
It installs `packaging/60-open4k-elgato.rules` through pkexec.

Useful flags: `--source /dev/videoN|file|test`,
`--framegen off|adaptive|2x|3x|4x|6x`, `--fg-engine builtin|dlss|fsr3`,
`--upscaler off|dlss|fsr3|fsr|lanczos|bicubic|bilinear|nearest`, `--output`,
`--list` (devices and encoders). For automated
checks, `--screenshot out.png --delay 3` saves the window and quits, and
`--record SECS [--record-enhanced]` records once video arrives and quits.
Flags apply to that run only and are not saved to the config file.

Open4K writes your settings to `~/.config/open4k/config.toml` about a second
after each change. The Profile menu in the top bar stores named sets of the
Picture, Enhance and Record settings. Source, capture mode and audio device
aren't part of a profile.

## Upstream issues and pull requests

As of 2026-12-03:

- **PR #12** (4K X EDID upload and live HDMI signal reporting) is merged here.
  Reading the HDMI timing through V4L2 needs a uvcvideo that accepts
  variable-length XU transfers; see `crates/elgato4k/docs/HDMI_SIGNAL.md`.
  Settings are written through V4L2 first. If the driver rejects that, Open4K
  falls back to libusb, which pauses capture and restarts it afterwards.
- **Issue #8** (4K X sends no video after a stream is reopened). The USB
  captures in the issue show that Windows sends SET_INTERFACE after the
  probe/commit handshake and Linux doesn't for bulk devices. Open4K resets the
  card before reopening a stream, plus a 4-second stall watchdog. A uvcvideo
  quirk patch is in `tools/kernel/` (compiles, untested on hardware).
- The same captures show that the upstream "custom EDID on/off" payloads are
  EDID reads (command 0x54), not a setting.
- **Issues #7, #9, #13** (HD60 X, 4K S+, older 4K). These cards work in
  Open4K as plain UVC devices. Vendor controls would need USB captures from
  each card.
- **PR #10** (Spanish README) wasn't carried over; the README has been
  rewritten.

## Layout

```
crates/elgato4k   device control library (from upstream, plus V4L2 writes)
crates/open4k     the app: gpu/ (shaders, processor, ngx/ for DLSS, fsr3/),
                  media/ (capture, audio, recorder, devices), control.rs, ui/
third_party/      AMD FidelityFX FSR 3 HLSL (MIT)
packaging/        udev rule, desktop entry, app icon (SVG and PNGs)
tools/kernel/     uvcvideo quirk patch for issue #8
tools/fsr3/       FSR 3 shader build script
```

## Licence

GPL-3.0-or-later, inherited from elgato4k-linux. The FSR 1 shaders are ported
from AMD's MIT-licensed code and the FSR 3 shaders are AMD's MIT-licensed
HLSL; see `THIRD_PARTY_NOTICES.md`. The DLSS SDK is not included (see
Building).
