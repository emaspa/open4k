![Open4K](docs/banner.png)

[![Latest release](https://img.shields.io/github/v/release/emaspa/open4k?label=release)](https://github.com/emaspa/open4k/releases)
[![AUR](https://img.shields.io/aur/version/open4k?label=AUR)](https://aur.archlinux.org/packages/open4k)
[![COPR](https://img.shields.io/badge/dynamic/json?url=https%3A%2F%2Fcopr.fedorainfracloud.org%2Fapi_3%2Fpackage%3Fownername%3Demaspa%26projectname%3Dopen4k%26packagename%3Dopen4k%26with_latest_succeeded_build%3DTrue&query=%24.builds.latest_succeeded.source_package.version&label=COPR&logo=fedora&logoColor=white&color=51A2DA)](https://copr.fedorainfracloud.org/coprs/emaspa/open4k/)
[![PPA](https://img.shields.io/badge/dynamic/json?url=https%3A%2F%2Fapi.launchpad.net%2F1.0%2F~sparvoli%2F%2Barchive%2Fubuntu%2Fopen4k%3Fws.op%3DgetPublishedSources%26source_name%3Dopen4k%26exact_match%3Dtrue%26distro_series%3Dhttps%3A%2F%2Fapi.launchpad.net%2F1.0%2Fubuntu%2Fresolute%26order_by_date%3Dtrue&query=%24.entries%5B0%5D.source_package_version&label=PPA&logo=ubuntu&logoColor=white&color=E95420)](https://launchpad.net/~sparvoli/+archive/ubuntu/open4k)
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
| 4K S | 0fd9:00ae, 0fd9:00af | everything verified at 2160p60 with a PS5: preview, recording, audio, HDR tone mapping, HDMI colour range, audio input and the hardware scaler |
| 4K X | 0fd9:009b to 0fd9:009d | verified at 2160p60 with a PS5 on firmware 25.08.15: preview, EDID source and HDMI re-plug. HDR tone mapping, colour range, custom EDID upload, USB speed and live HDMI signal reporting come from elgato4k-linux and haven't been run with Open4K yet |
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

Packages exist for Arch Linux and CachyOS (AUR), Ubuntu (PPA), Fedora
(COPR), NixOS (flake) and any distribution with Flatpak. Every release
also carries a `.deb`, an `.rpm` and the Flatpak bundle, with SHA-256
checksums. The `.deb` and `.rpm` have a build provenance attestation;
check one against the workflow and tag that built it:

```sh
gh attestation verify open4k_<version>_amd64.deb --repo emaspa/open4k \
    --signer-workflow emaspa/open4k/.github/workflows/release-deb.yml \
    --source-ref refs/tags/v<version>
```

For the `.rpm`, name `release-rpm.yml`.

The PPA, COPR, `.deb`, `.rpm` and Flatpak are built without DLSS,
because a binary built with NVIDIA's SDK can't be distributed with GPL
code. FSR, the other upscalers and Open4K's own frame generation are all
there. On an NVIDIA RTX card, the `open4k-dlss` AUR package, the NixOS
`dlss` option or a source build give you DLSS upscaling and DLSS Frame
Generation. All three build on your machine, which the licences allow.

**Arch Linux and CachyOS**, from the
[AUR](https://aur.archlinux.org/packages/open4k):

```sh
yay -S open4k        # or: paru -S open4k
```

With an NVIDIA RTX card, install
[open4k-dlss](https://aur.archlinux.org/packages/open4k-dlss) instead. It
downloads the DLSS SDK's headers and runtime libraries (about 110 MB) from
NVIDIA's GitHub and builds Open4K with DLSS:

```sh
yay -S open4k-dlss
```

**Ubuntu** 24.04 and 26.04, from the
[PPA](https://launchpad.net/~sparvoli/+archive/ubuntu/open4k):

```sh
sudo add-apt-repository ppa:sparvoli/open4k
sudo apt install open4k
```

**Fedora** 44 or newer, from
[COPR](https://copr.fedorainfracloud.org/coprs/emaspa/open4k/):

```sh
sudo dnf copr enable emaspa/open4k
sudo dnf install open4k
```

Without the PPA or COPR, install the `.deb` or `.rpm` from the
[latest release](https://github.com/emaspa/open4k/releases/latest) with
`sudo apt install ./open4k_*_amd64.deb` or
`sudo dnf install ./open4k-*.x86_64.rpm`.

**NixOS**: add `inputs.open4k.url = "github:emaspa/open4k";` to your
system flake, then these entries to its `nixosSystem.modules` list:

```nix
open4k.nixosModules.default
{ programs.open4k.enable = true; }
```

The module installs the app and its udev rule. NVENC and VA-API recording
need the GPU drivers enabled in your NixOS configuration. On an NVIDIA RTX
card, add `programs.open4k.dlss = true;` to build it with DLSS. That
accepts NVIDIA's unfree SDK licence for this package only. The build
happens on your machine, so keep it out of public binary caches.
`nix run github:emaspa/open4k#open4k-dlss` runs that build directly.

**Flatpak**: download `open4k-<version>-x86_64.flatpak` from the
[latest release](https://github.com/emaspa/open4k/releases/latest), then:

```sh
flatpak install --user ./open4k-*-x86_64.flatpak
flatpak run io.github.emaspa.open4k
```

The runtime comes from Flathub. A Flatpak can't install the udev rule that
the Elgato controls need, so the Device tab shows a command to run once on
the host. Open4K will not be published on Flathub, whose rules do not
allow AI-assisted development.

**After installing**, replug the capture card once so the udev rule
applies. The packages install it, and the Device tab tells you when the
card's controls are reachable. Software H.264 recording needs x264, and
AAC audio in MP4 needs libav. The Ubuntu package recommends both and the
AUR package lists them as optional. On Fedora they come from RPM Fusion
(`gstreamer1-plugins-ugly` and `gstreamer1-libav`).

**From source**: Rust 1.95 is pinned in `rust-toolchain.toml` and rustup
fetches it on the first build. GStreamer 1.24 or newer is needed. On
Ubuntu:

```sh
sudo apt install pkg-config libusb-1.0-0-dev libudev-dev \
  libgstreamer1.0-dev libgstreamer-plugins-base1.0-dev \
  gstreamer1.0-plugins-good gstreamer1.0-plugins-bad gstreamer1.0-plugins-ugly \
  gstreamer1.0-libav   # AAC audio for MP4
git clone https://github.com/emaspa/open4k.git
cd open4k
cargo build --release -p open4k
./target/release/open4k
```

Device controls need access to the card's USB and HID nodes. Run
`open4k --install-udev` once, or click "Install udev rule" on the Device
tab. It installs `packaging/60-open4k-elgato.rules` through pkexec.

DLSS needs NVIDIA's DLSS SDK at build time. Its licence doesn't allow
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

The app menu entry is `packaging/io.github.emaspa.open4k.desktop`, with
icons in `packaging/icons/`.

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
  skips a USB request Windows sends. Firmware 25.08.15 doesn't do this.
  For firmware that does, turn on "Reset card before restarting a stream"
  on the Device tab. Open4K resets the card when the stream stalls for 4
  seconds, at most twice in a row. A uvcvideo patch is in
  `tools/kernel/`, untested on hardware.
- With nothing plugged into the 4K X's HDMI OUT, set EDID source to
  Internal on the Device tab. With Display or Merged, the source gets no
  EDID and sends no picture, and the card shows its own "NO SIGNAL"
  screen. The new EDID source takes effect only after a card reset, so
  Open4K resets the card after changing it. The 4K X can't report its
  EDID source, so the Device tab shows the last one chosen in Open4K.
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

Early. Developed with an Elgato 4K S, an Elgato 4K X, a PS5 and an RTX
5090 on Vulkan; frame generation and upscaling were also measured against
test sources with known motion. Anthropic's Claude wrote much of the code.
The device table says which card controls were checked on hardware.

## Licence

[GPL-3.0-or-later](LICENSE), inherited from elgato4k-linux. The FSR 1
shaders are ported from AMD's MIT-licensed code and the FSR 3 shaders in
`third_party/fidelityfx` are AMD's MIT-licensed HLSL; see
`THIRD_PARTY_NOTICES.md`. The DLSS SDK is not included.

If you find Open4K useful, consider
[buying me a coffee](https://buymeacoffee.com/emaspa) or supporting it on
[Ko-fi](https://ko-fi.com/emaspa).
