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

      # The same compiler the dev shell uses (stable, as locked in flake.lock),
      # without the editor components rust-toolchain.toml asks for.
      minimalToolchain = pkgs.rust-bin.stable.latest.minimal;
      rustPlatform = pkgs.makeRustPlatform {
        cargo = minimalToolchain;
        rustc = minimalToolchain;
      };

      # The installable program: `nix build`, `nix run`, or an input of a NixOS flake.
      nella = rustPlatform.buildRustPackage {
        pname = "nella";
        version = (builtins.fromTOML (builtins.readFile ./Cargo.toml)).workspace.package.version;
        src = ./.;
        cargoLock.lockFile = ./Cargo.lock;
        cargoBuildFlags = [
          "-p"
          "nella-app"
        ];
        # Tests run in CI and on the dev machine; skip them in the Nix build.
        doCheck = false;
        # cmake is only a build tool for a dependency: don't let its hook configure nella.
        dontUseCmakeConfigure = true;

        nativeBuildInputs = with pkgs; [
          pkg-config
          cmake
          clang
          makeWrapper
        ];
        buildInputs =
          with pkgs;
          [
            fontconfig
            freetype
            openssl
            zlib
          ]
          ++ runtimeLibs;

        # The Nix build environment tells some -sys crates to use a system library
        # (the first build failed with both of these). nella wants what the dev shell
        # builds: AWS-LC (rustls, via reqwest) and SQLite (rusqlite "bundled") from source.
        preBuild = ''
          export AWS_LC_SYS_USE_SYSTEM=0
          export LIBSQLITE3_SYS_USE_PKG_CONFIG=0
        '';

        postInstall = ''
          install -Dm644 crates/app/assets/nella.desktop $out/share/applications/nella.desktop
          install -Dm644 crates/app/assets/icon.png $out/share/icons/hicolor/256x256/apps/nella.png
          wrapProgram $out/bin/nella \
            --prefix LD_LIBRARY_PATH : ${pkgs.lib.makeLibraryPath runtimeLibs}
        '';

        meta = {
          description = "Study app: explain concepts from memory, track them as a skill tree";
          license = pkgs.lib.licenses.agpl3Plus;
          mainProgram = "nella";
          platforms = [ system ];
        };
      };
    in
    {
      packages.${system} = {
        default = nella;
        inherit nella;
      };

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
