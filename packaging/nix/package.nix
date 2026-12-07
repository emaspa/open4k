{ lib
, rustPlatform
, fetchgit
, vulkan-headers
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
  # NVIDIA DLSS upscaling and frame generation. The SDK is unfree and can't
  # be distributed with GPL code, so this is off by default; a build with it
  # is for your own machine and must not go into a public binary cache.
, withDlss ? false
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
  # The parts of NVIDIA's SDK the build and the app use: headers, the static
  # NGX loader and the release runtime libraries, without the debug builds.
  dlssVersion = "310.9.16";
  dlssSdk = fetchgit {
    url = "https://github.com/NVIDIA/DLSS.git";
    rev = "v${dlssVersion}";
    sparseCheckout = [
      "/include/"
      "/lib/Linux_x86_64/libnvsdk_ngx.a"
      "/lib/Linux_x86_64/rel/"
      "/LICENSE.txt"
    ];
    nonConeMode = true;
    hash = "sha256-SkfgEbbzEAmSuwOJKjfCt3t1zttqjjb1/bH+iSH6Cpk=";
  };
in
rustPlatform.buildRustPackage {
  pname = if withDlss then "open4k-dlss" else "open4k";
  version = "0.2.0";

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
  # DLSS is the crate's default feature; without the SDK it stays off.
  buildNoDefaultFeatures = !withDlss;
  env = lib.optionalAttrs withDlss { OPEN4K_DLSS_SDK = "${dlssSdk}"; };

  nativeBuildInputs = [ pkg-config makeWrapper ];
  buildInputs = [ gst_all_1.gstreamer gst_all_1.gst-plugins-base libusb1 systemdLibs ]
    ++ lib.optional withDlss vulkan-headers;

  postInstall = ''
    install -Dm644 packaging/io.github.emaspa.open4k.desktop -t $out/share/applications
    install -Dm644 packaging/io.github.emaspa.open4k.metainfo.xml -t $out/share/metainfo
    install -Dm644 packaging/60-open4k-elgato.rules -t $out/lib/udev/rules.d
    for size in 16 32 48 64 128 256; do
      install -Dm644 packaging/icons/open4k-$size.png \
        $out/share/icons/hicolor/''${size}x''${size}/apps/open4k.png
    done
    install -Dm644 packaging/icons/open4k.svg $out/share/icons/hicolor/scalable/apps/open4k.svg
  '' + lib.optionalString withDlss ''
    # The app loads DLSS from ../lib/open4k next to its binary. NGX itself
    # comes from the NVIDIA driver, which NixOS puts in /run/opengl-driver.
    install -Dm755 ${dlssSdk}/lib/Linux_x86_64/rel/libnvidia-ngx-dlss*.so.* -t $out/lib/open4k
    install -Dm644 ${dlssSdk}/LICENSE.txt $out/share/licenses/open4k/NVIDIA-RTX-SDK-LICENSE.txt
  '' + ''
    wrapProgram $out/bin/open4k \
      --prefix GST_PLUGIN_SYSTEM_PATH_1_0 : ${lib.makeSearchPathOutput "lib" "lib/gstreamer-1.0" gstPlugins} \
      --prefix LD_LIBRARY_PATH : ${lib.makeLibraryPath runtimeLibs}${lib.optionalString withDlss " --suffix LD_LIBRARY_PATH : /run/opengl-driver/lib"}
  '';

  meta = {
    description = "Viewer and recorder for HDMI capture cards with GPU upscaling and frame generation";
    homepage = "https://github.com/emaspa/open4k";
    license = with lib.licenses; [ gpl3Plus mit ] ++ lib.optional withDlss unfree;
    mainProgram = "open4k";
    platforms = [ "x86_64-linux" ];
  };
}
