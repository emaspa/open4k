# Open4K is one Rust binary. Its crates come from crates.io during the
# build (COPR builds have the network); Cargo.lock pins every one. The
# binary is built with plain cargo, not Fedora's Rust macros, so there is
# no debug information to split out; it is still stripped.
%global debug_package %{nil}

Name:           open4k
Version:        0.2.0
Release:        1%{?dist}
Summary:        Viewer and recorder for HDMI capture cards with GPU upscaling
# Open4K is GPL-3.0-or-later. The FSR 1 and FSR 3 shaders are AMD's MIT
# code. The binary links Rust crates, most under MIT OR Apache-2.0; `cargo
# tree -e normal --format '{l}' --no-default-features` lists each one.
# egui embeds the Ubuntu and Noto fonts (OFL-1.1, Ubuntu-font-1.0).
License:        GPL-3.0-or-later AND MIT AND Apache-2.0 AND (MIT OR Apache-2.0) AND Unicode-3.0 AND Zlib AND ISC AND MPL-2.0 AND (Unlicense OR MIT) AND (BSD-3-Clause OR Apache-2.0) AND OFL-1.1 AND Ubuntu-font-1.0
URL:            https://github.com/emaspa/open4k
Source0:        %{name}-%{version}.tar.gz
ExclusiveArch:  x86_64

BuildRequires:  cargo >= 1.95
BuildRequires:  rust >= 1.95
BuildRequires:  gcc
BuildRequires:  pkgconf-pkg-config
BuildRequires:  pkgconfig(gstreamer-1.0)
BuildRequires:  pkgconfig(gstreamer-app-1.0)
BuildRequires:  pkgconfig(gstreamer-video-1.0)
BuildRequires:  pkgconfig(libusb-1.0)
BuildRequires:  pkgconfig(libudev)
BuildRequires:  systemd-rpm-macros
BuildRequires:  desktop-file-utils
BuildRequires:  libappstream-glib

# winit and wgpu open these at run time, so rpm cannot find them.
Requires:       vulkan-loader
Requires:       libxkbcommon.so.0()(64bit)
Requires:       libwayland-client.so.0()(64bit)
Requires:       libwayland-cursor.so.0()(64bit)
Requires:       libX11.so.6()(64bit)
Requires:       libXcursor.so.1()(64bit)
Requires:       libXi.so.6()(64bit)
Requires:       libXrandr.so.2()(64bit)
Requires:       gstreamer1-plugins-base
Requires:       gstreamer1-plugins-good
Requires:       hicolor-icon-theme
# NVENC, VA-API and AV1 encoders, and the PipeWire source.
Recommends:     gstreamer1-plugins-bad-free
Recommends:     pipewire-gstreamer
Recommends:     mesa-vulkan-drivers

%description
Open4K shows and records the picture from HDMI capture cards. It upscales
on the GPU with AMD FSR or a classic filter, can generate frames between
the captured ones with its own interpolation or AMD FSR 3, and records the
original signal or the enhanced output with NVENC, VA-API or software
encoders. Any UVC capture device works.

On the Elgato 4K X and 4K S it also drives the card's own settings over
USB: HDR tone mapping, HDMI color range, EDID and more.

This package is built without NVIDIA DLSS, whose SDK cannot be
distributed with GPL code.

%prep
%autosetup

%build
cargo build -p open4k --release --locked --no-default-features

%check
cargo test -p open4k --release --locked --no-default-features
desktop-file-validate packaging/io.github.emaspa.open4k.desktop
appstream-util validate-relax --nonet packaging/io.github.emaspa.open4k.metainfo.xml

%install
install -Dm755 target/release/open4k %{buildroot}%{_bindir}/open4k
install -Dm644 packaging/io.github.emaspa.open4k.desktop \
    %{buildroot}%{_datadir}/applications/io.github.emaspa.open4k.desktop
install -Dm644 packaging/io.github.emaspa.open4k.metainfo.xml \
    %{buildroot}%{_metainfodir}/io.github.emaspa.open4k.metainfo.xml
install -Dm644 packaging/60-open4k-elgato.rules \
    %{buildroot}%{_udevrulesdir}/60-open4k-elgato.rules
for size in 16 32 48 64 128 256; do
    install -Dm644 packaging/icons/open4k-$size.png \
        %{buildroot}%{_datadir}/icons/hicolor/${size}x${size}/apps/open4k.png
done
install -Dm644 packaging/icons/open4k.svg \
    %{buildroot}%{_datadir}/icons/hicolor/scalable/apps/open4k.svg

%files
%license LICENSE THIRD_PARTY_NOTICES.md
%doc README.md
%{_bindir}/open4k
%{_datadir}/applications/io.github.emaspa.open4k.desktop
%{_metainfodir}/io.github.emaspa.open4k.metainfo.xml
%{_udevrulesdir}/60-open4k-elgato.rules
%{_datadir}/icons/hicolor/*/apps/open4k.*

%changelog
* Mon Dec 07 2026 Emanuele Sparvoli <sparvoli@gmail.com> - 0.2.0-1
- 4K X: changing the EDID source resets the card so it takes effect.
- 4K X: no reset before reopening a stream by default; the stall
  watchdog stops after two resets in a row.

* Sat Dec 05 2026 Emanuele Sparvoli <sparvoli@gmail.com> - 0.1.0-1
- First release.
