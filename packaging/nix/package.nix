{ lib
, rustPlatform
, pkg-config
, makeWrapper
, gst_all_1
, libusb1
, systemdLibs
, vulkan-loader
, wayland
, libxkbcommon
, libx11
, libxcursor
, libxi
, libxrandr
}:

let
  # GStreamer finds its plugins through this path; the bad, ugly and libav
  # sets add NVENC, VA-API, x264 and AAC.
  gstPlugins = with gst_all_1; [
    gstreamer
    gst-plugins-base
    gst-plugins-good
    gst-plugins-bad
    gst-plugins-ugly
    gst-libav
  ];
  # winit and wgpu open these with dlopen at run time.
  runtimeLibs = [ vulkan-loader wayland libxkbcommon libx11 libxcursor libxi libxrandr ];
in
rustPlatform.buildRustPackage {
  pname = "open4k";
  version = "0.1.0";

  # Only what the build reads: a checkout's target/ or vendor/ stays out.
  src = lib.fileset.toSource {
    root = ../..;
    fileset = lib.fileset.unions [
      ../../Cargo.toml
      ../../Cargo.lock
      ../../crates
      ../../packaging
      ../../third_party
    ];
  };
  cargoLock.lockFile = ../../Cargo.lock;

  cargoBuildFlags = [ "-p" "open4k" ];
  cargoTestFlags = [ "-p" "open4k" ];
  # DLSS needs NVIDIA's SDK, which cannot be distributed with GPL code.
  buildNoDefaultFeatures = true;

  nativeBuildInputs = [ pkg-config makeWrapper ];
  buildInputs = [ gst_all_1.gstreamer gst_all_1.gst-plugins-base libusb1 systemdLibs ];

  postInstall = ''
    install -Dm644 packaging/io.github.emaspa.open4k.desktop -t $out/share/applications
    install -Dm644 packaging/io.github.emaspa.open4k.metainfo.xml -t $out/share/metainfo
    install -Dm644 packaging/60-open4k-elgato.rules -t $out/lib/udev/rules.d
    for size in 16 32 48 64 128 256; do
      install -Dm644 packaging/icons/open4k-$size.png \
        $out/share/icons/hicolor/''${size}x''${size}/apps/open4k.png
    done
    install -Dm644 packaging/icons/open4k.svg $out/share/icons/hicolor/scalable/apps/open4k.svg
    wrapProgram $out/bin/open4k \
      --prefix GST_PLUGIN_SYSTEM_PATH_1_0 : ${lib.makeSearchPathOutput "lib" "lib/gstreamer-1.0" gstPlugins} \
      --prefix LD_LIBRARY_PATH : ${lib.makeLibraryPath runtimeLibs}
  '';

  meta = {
    description = "Viewer and recorder for HDMI capture cards with GPU upscaling and frame generation";
    homepage = "https://github.com/emaspa/open4k";
    license = with lib.licenses; [ gpl3Plus mit ];
    mainProgram = "open4k";
    platforms = [ "x86_64-linux" ];
  };
}
