{
  description = "Viewer and recorder for HDMI capture cards with GPU upscaling and frame generation";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs = { self, nixpkgs }:
    let
      systems = [ "x86_64-linux" ];
      forAllSystems = f: nixpkgs.lib.genAttrs systems (system:
        f nixpkgs.legacyPackages.${system});
    in {
      packages = forAllSystems (pkgs: rec {
        open4k = pkgs.callPackage ./packaging/nix/package.nix { };
        # With NVIDIA DLSS, built on your machine. Its SDK is unfree;
        # choosing this package accepts NVIDIA's licence for it alone.
        open4k-dlss = (import nixpkgs {
          inherit (pkgs.stdenv.hostPlatform) system;
          config.allowUnfreePredicate = p: nixpkgs.lib.getName p == "open4k-dlss";
        }).callPackage ./packaging/nix/package.nix { withDlss = true; };
        default = open4k;
      });

      nixosModules.open4k = { config, pkgs, lib, ... }: {
        imports = [ ./packaging/nix/module.nix ];
        programs.open4k.package = lib.mkDefault
          self.packages.${pkgs.stdenv.hostPlatform.system}.${
            if config.programs.open4k.dlss then "open4k-dlss" else "open4k"};
      };
      nixosModules.default = self.nixosModules.open4k;
    };
}
