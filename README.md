# Lumacap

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
- Upscaling with AMD FSR 1 (EASU + RCAS sharpening), Lanczos-3 with
  anti-ringing, bicubic, bilinear or nearest. Output can follow the window,
  stay at source size, or be fixed at 1080p, 1440p or 2160p.
- Frame generation that works on captured video (details below), in adaptive
  mode (fill every display refresh) or fixed 2×, 3× and 4×.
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

DLSS frame generation and FSR 3 frame generation need motion vectors and depth
from the game engine. A capture card only delivers finished frames, so neither
applies here. RTX Video Super Resolution only exists on Windows, and AMD's AMF
frame rate conversion is DirectX-only. Lumacap therefore estimates motion
itself, in WGSL compute shaders that run on any Vulkan GPU:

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

Planned vendor-specific backends:
- `VK_NV_optical_flow` on NVIDIA. It's the hardware optical flow engine,
  exposed through Vulkan, with no licence strings attached.
- RIFE through ONNX Runtime (TensorRT on NVIDIA, MIGraphX on AMD) for higher
  quality at a higher GPU cost.
- NVIDIA Image Scaling as another spatial upscaler.

lsfg-vk was ruled out because its CC BY-NC-ND licence doesn't allow including
it here.

## Building

Rust 1.95 is pinned in `rust-toolchain.toml`, so rustup fetches it on first
build. GStreamer 1.24 or newer is needed. On Ubuntu:

```sh
sudo apt install pkg-config libusb-1.0-0-dev \
  libgstreamer1.0-dev libgstreamer-plugins-base1.0-dev \
  gstreamer1.0-plugins-good gstreamer1.0-plugins-bad gstreamer1.0-plugins-ugly \
  gstreamer1.0-libav   # AAC audio for MP4
cargo build --release -p lumacap
./target/release/lumacap
```

Device controls need access to the card's USB and HID nodes. Run
`lumacap --install-udev` once, or click "Install udev rule" on the Device tab.
It installs `packaging/60-lumacap-elgato.rules` through pkexec.

Useful flags: `--source /dev/videoN|file|test`, `--framegen off|adaptive|2x|3x|4x`,
`--upscaler`, `--output`, `--list` (devices and encoders). For automated
checks, `--screenshot out.png --delay 3` saves the window and quits, and
`--record SECS [--record-enhanced]` records once video arrives and quits.
Flags apply to that run only and are not saved to the config file.

## Upstream issues and pull requests

As of 2026-12-03:

- **PR #12** (4K X EDID upload and live HDMI signal reporting) is merged here.
  Reading the HDMI timing through V4L2 needs a uvcvideo that accepts
  variable-length XU transfers; see `crates/elgato4k/docs/HDMI_SIGNAL.md`.
  Settings are written through V4L2 first. If the driver rejects that, Lumacap
  falls back to libusb, which pauses capture and restarts it afterwards.
- **Issue #8** (4K X sends no video after a stream is reopened). The USB
  captures in the issue show that Windows sends SET_INTERFACE after the
  probe/commit handshake and Linux doesn't for bulk devices. Lumacap resets the
  card before reopening a stream, plus a 4-second stall watchdog. A uvcvideo
  quirk patch is in `tools/kernel/` (compiles, untested on hardware).
- The same captures show that the upstream "custom EDID on/off" payloads are
  EDID reads (command 0x54), not a setting.
- **Issues #7, #9, #13** (HD60 X, 4K S+, older 4K). These cards work in
  Lumacap as plain UVC devices. Vendor controls would need USB captures from
  each card.
- **PR #10** (Spanish README) wasn't carried over; the README has been
  rewritten.

## Layout

```
crates/elgato4k   device control library (from upstream, plus V4L2 writes)
crates/lumacap    the app: gpu/ (shaders, processor), media/ (capture, audio,
                  recorder, devices), control.rs, ui/
packaging/        udev rule, .desktop file
tools/kernel/     uvcvideo quirk patch for issue #8
```

## Licence

GPL-3.0-or-later, inherited from elgato4k-linux. The FSR 1 shaders are ported
from AMD's MIT-licensed code; see `THIRD_PARTY_NOTICES.md`.
