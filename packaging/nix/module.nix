{ config, lib, pkgs, ... }:

let
  cfg = config.programs.open4k;
in
{
  options.programs.open4k = {
    enable = lib.mkEnableOption "Open4K, a viewer and recorder for HDMI capture cards";
    dlss = lib.mkEnableOption ''
      NVIDIA DLSS upscaling and frame generation. Open4K is then built on
      this machine with NVIDIA's unfree DLSS SDK, whose licence you accept
      by enabling this. Needs an NVIDIA RTX card and its driver'';
    package = lib.mkOption {
      type = lib.types.package;
      description = "The Open4K package to install.";
    };
  };

  # The udev rule gives the logged-in user the Elgato cards' USB and HID
  # nodes, which the vendor controls need.
  config = lib.mkIf cfg.enable {
    environment.systemPackages = [ cfg.package ];
    services.udev.packages = [ cfg.package ];
  };
}
