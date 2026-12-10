{
  description = "nella dev shell";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs =
    {
      self,
      nixpkgs,
      rust-overlay,
    }:
    let
      system = "x86_64-linux";
      pkgs = import nixpkgs {
        inherit system;
        overlays = [ rust-overlay.overlays.default ];
      };
      toolchain = pkgs.rust-bin.fromRustupToolchainFile ./rust-toolchain.toml;

      # Libraries GPUI loads at runtime (dlopen), so they must be on LD_LIBRARY_PATH.
      runtimeLibs = with pkgs; [
        vulkan-loader
        wayland
        libxkbcommon
        libxcb
      ];
    in
    {
      devShells.${system}.default = pkgs.mkShell {
        packages = [
          toolchain
        ]
        ++ (with pkgs; [
          pkg-config
          cmake
          clang
        ]);

        # Libraries needed at build/link time.
        buildInputs =
          with pkgs;
          [
            fontconfig
            freetype
            openssl
            zlib
          ]
          ++ runtimeLibs;

        LD_LIBRARY_PATH = pkgs.lib.makeLibraryPath runtimeLibs;
      };
    };
}
