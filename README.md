![Open4K](docs/banner.png)

[![Buy me a coffee](https://img.shields.io/badge/Buy%20me%20a%20coffee-emaspa-FFDD00?logo=buymeacoffee&logoColor=black)](https://buymeacoffee.com/emaspa)
[![Ko-fi](https://img.shields.io/badge/Ko--fi-emaspa-FF5E5B?logo=kofi&logoColor=white)](https://ko-fi.com/emaspa)
[![Sponsor](https://img.shields.io/badge/Sponsor-GitHub-EA4AAA?logo=githubsponsors&logoColor=white)](https://github.com/sponsors/emaspa)

Open4K is a viewer and recorder for HDMI capture cards on Linux. It
upscales the picture on the GPU with DLSS, FSR or a classic filter, and it
can generate frames between the captured ones to bring a 30 or 60 fps
source up to the display's refresh rate. Recordings take either the
original signal or the enhanced output. Any UVC capture device works, and
on the Elgato 4K X and 4K S Open4K also drives the card's own settings over
USB, such as HDR tone mapping, HDMI colour range and EDID.

![Open4K showing a PS5 through an Elgato 4K S](docs/screenshot.png)

Not affiliated with or endorsed by Elgato. The vendor controls come from
[13bm/elgato4k-linux](https://github.com/13bm/elgato4k-linux), which
reverse engineered them. Its library is now `crates/elgato4k`.

## Supported devices

Any capture device that shows up as `/dev/videoN` gets the preview,
upscaling, frame generation, recording and audio monitoring. These Elgato
cards also get vendor controls on the Device tab:

| Device | USB id | Status |
|---|---|---|
| 4K S | 0fd9:00ae, 0fd9:00af | preview, recording and audio verified at 2160p60 with a PS5; HDR tone mapping and HDMI colour range verified on the maintainer's unit; audio input and the hardware scaler coded from elgato4k-linux, not yet checked |
| 4K X | 0fd9:009b to 0fd9:009d | HDR tone mapping, colour range, EDID source, custom EDID upload, USB speed and live HDMI signal reporting, from elgato4k-linux; not yet run with Open4K on hardware |
| Cam Link 4K | 0fd9:0066 | recognised; viewing and recording as a UVC device |
| HD60 X | 0fd9:008a | recognised; viewing and recording as a UVC device |

Other Elgato cards, such as the 4K S+ and older 4K models, and every other
brand work as plain UVC devices. Vendor controls for them would need USB
captures from each card. If you own one, open an issue.

## Features

- **Preview** with a source and mode picker, a signal badge, a statistics
  overlay (Ctrl+I), fullscreen (F11 or double-click) and a side panel with
  Device, Picture, Enhance, Audio and Record tabs.
- **Colour conversion on the GPU** for NV12, YUY2, UYVY, I420, P010, RGBA
  and BGRA input, with BT.601, 709 and 2020 matrices, limited or full
  range, PQ and HLG tone mapping to SDR, and brightness, contrast,
  saturation and gamma.
- **Upscaling** with NVIDIA DLSS, AMD FSR 3, AMD FSR 1 with RCAS
  sharpening, Lanczos-3, bicubic, bilinear or nearest, or Off to keep
  source resolution. Output follows the window, stays at source size, or
  is fixed at 1080p, 1440p or 2160p.
- **Frame generation** on captured video. Open4K estimates motion itself,
  so it works without game engine data. Engines are Open4K's own
  interpolation on any Vulkan GPU (adaptive, or 2×, 3×, 4× or 6×), NVIDIA
  DLSS Frame Generation (2×, up to 6× on an RTX 50) and AMD FSR 3 frame
  generation (2×, any GPU).
  [Frame generation](docs/frame-generation.md) explains how it works and
  what was measured.
- **Recording** to MKV or fragmented MP4 with NVENC (HEVC, H.264, AV1),
  VA-API, x264, x265 or SVT-AV1, and Opus or AAC audio. Record the
  original signal, which never touches the GPU, or the enhanced output at
  its upscaled size and generated frame rate. Ctrl+R toggles recording.
- **Audio monitoring** with volume, mute and a level meter. Open4K finds
  the card's audio device by itself.
- **Profiles** hold named sets of the Picture, Enhance and Record
  settings. The Profiles menu in the top bar saves, loads, overwrites and
  deletes them. All settings are saved as you change them.
- **Reconnect** with backoff when a device stream fails. A recording in
  progress carries on in the same file.
- **Screenshots** of the enhanced frame with Ctrl+S.

## Install

There are no packages yet, so build from source. Rust 1.95 is pinned in
`rust-toolchain.toml` and rustup fetches it on the first build. GStreamer
1.24 or newer is needed. On Ubuntu:

```sh
sudo apt install pkg-config libusb-1.0-0-dev \
  libgstreamer1.0-dev libgstreamer-plugins-base1.0-dev \
  gstreamer1.0-plugins-good gstreamer1.0-plugins-bad gstreamer1.0-plugins-ugly \
  gstreamer1.0-libav   # AAC audio for MP4
git clone https://github.com/emaspa/open4k.git
cd open4k
cargo build --release -p open4k
./target/release/open4k
```

**Device controls** need access to the card's USB and HID nodes. Run
`open4k --install-udev` once, or click "Install udev rule" on the Device
tab. It installs `packaging/60-open4k-elgato.rules` through pkexec.

**DLSS** needs NVIDIA's DLSS SDK at build time. Its licence doesn't allow
mixing it into GPL source, so it isn't in this repository. Clone
https://github.com/NVIDIA/DLSS next to the workspace as
`../third_party/DLSS`, or point `OPEN4K_DLSS_SDK` at it. The build compiles
a small C++ shim and loads the DLSS libraries at run time from the SDK,
`OPEN4K_DLSS_LIBS`, the executable's directory, `../lib/open4k` or
`~/.local/share/open4k/ngx`. Without the SDK, or with
`--no-default-features`, Open4K builds without DLSS and greys out its
options. Don't distribute binaries built with DLSS: they link NVIDIA's
proprietary NGX library into GPL code. Building it for your own use is
fine.

**The app menu entry** is `packaging/io.github.emaspa.open4k.desktop`,
with icons in `packaging/icons/`.

Settings live in `~/.config/open4k/config.toml`. Command-line flags, such
as `--source`, `--upscaler` and `--framegen`, apply to one run and aren't
saved; `open4k --help` lists them.

## Limitations

- With HDCP on, the card sends black frames and no sound. On a PS5, turn
  off "Enable HDCP" in Settings, System, HDMI.
- The 4K S sends 4K as 4:2:2 MJPEG, which NVIDIA's hardware JPEG decoder
  can't read. Open4K notices and decodes it on the CPU, which keeps up at
  2160p60.
- A 4K X can stop sending video after a stream is reopened, because Linux
  skips a USB request Windows sends. Open4K resets the card before
  reopening and restarts a stalled stream after 4 seconds. A uvcvideo
  patch is in `tools/kernel/`, untested on hardware.
- Live HDMI signal reporting on the 4K X needs a uvcvideo that accepts
  variable-length extension unit transfers
  ([details](crates/elgato4k/docs/HDMI_SIGNAL.md)).
- Frame generation adds one source frame of latency, 33 ms at 30 fps and
  17 ms at 60, because it waits for the next frame to interpolate towards.
- The FSR 3 upscaler is tuned for jittered game frames and comes out a
  little softer than bilinear on captured video. FSR 1 with FSR 3 frame
  generation is the better pair.
- RTX Video Super Resolution exists only on Windows.

## Status

Early. Developed with an Elgato 4K S, a PS5 and an RTX 5090 on Vulkan;
frame generation and upscaling were also measured against test sources
with known motion. Anthropic's Claude wrote much of the code. Hardware
behaviour was checked on the 4K S unless the table says otherwise.

## Licence

[GPL-3.0-or-later](LICENSE), inherited from elgato4k-linux. The FSR 1
shaders are ported from AMD's MIT-licensed code and the FSR 3 shaders in
`third_party/fidelityfx` are AMD's MIT-licensed HLSL; see
`THIRD_PARTY_NOTICES.md`. The DLSS SDK is not included.

If you find Open4K useful, consider
[buying me a coffee](https://buymeacoffee.com/emaspa) or supporting it on
[Ko-fi](https://ko-fi.com/emaspa).
