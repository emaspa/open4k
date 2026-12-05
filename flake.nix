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
        default = open4k;
      });

      nixosModules.open4k = { pkgs, lib, ... }: {
        imports = [ ./packaging/nix/module.nix ];
        programs.open4k.package = lib.mkDefault
          self.packages.${pkgs.stdenv.hostPlatform.system}.open4k;
      };
      nixosModules.default = self.nixosModules.open4k;
    };
}
