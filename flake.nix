{
  description = "cli2web: turn CLI/TUI tools into zero-server GitHub Pages browser demos powered by unkernel";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixpkgs-unstable";
    flake-parts.url = "github:hercules-ci/flake-parts";
    treefmt-nix = {
      url = "github:numtide/treefmt-nix";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    leankeel = {
      url = "github:conao3/rust-leankeel/a5815bf6a1432902444e14514e26b9421ea0a1f0";
      inputs.nixpkgs.follows = "nixpkgs";
      inputs.leanfran.follows = "leanfran";
    };
    leanfran = {
      url = "github:conao3/lean-leanfran/07b414cf337c66b87e4b3cf4d854d007c9426946";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs =
    inputs:
    inputs.flake-parts.lib.mkFlake { inherit inputs; } {
      systems = [
        "x86_64-linux"
        "aarch64-darwin"
      ];

      imports = [ inputs.treefmt-nix.flakeModule ];

      perSystem =
        { pkgs, system, ... }:
        let
          leanfran = inputs.leanfran.packages.${system}.leanfran;
          cargoLeanfran = inputs.leanfran.packages.${system}.cargo-leanfran;
        in
        {
          treefmt = {
            projectRootFile = "flake.nix";
            programs.nixfmt.enable = true;
            programs.rustfmt.enable = true;
          };

          devShells.default = pkgs.mkShell {
            packages = [
              pkgs.cargo
              pkgs.clippy
              pkgs.cmake
              pkgs.e2fsprogs
              pkgs.gnumake
              pkgs.lean4
              pkgs.rust-analyzer
              pkgs.rustc
              pkgs.rustfmt
              leanfran
              inputs.leankeel.packages.${system}.default
              cargoLeanfran
            ];
            LEANFRAN_CLI = "${leanfran}/bin/leanfran";
          };

          packages.default = pkgs.rustPlatform.buildRustPackage {
            pname = "cli2web";
            version = (builtins.fromTOML (builtins.readFile ./Cargo.toml)).package.version;
            src = pkgs.lib.cleanSource ./.;
            cargoLock.lockFile = ./Cargo.lock;
            nativeBuildInputs = [
              pkgs.cmake
              pkgs.makeWrapper
              pkgs.pkg-config
            ];
            buildInputs = [
              pkgs.aws-lc
            ];
            LEANFRAN_OFFLINE = "1";
            postInstall = ''
              wrapProgram "$out/bin/cli2web" \
                --prefix PATH : ${pkgs.lib.makeBinPath [ pkgs.e2fsprogs ]}
            '';
            meta = {
              description = "Convert CLI/TUI tools into zero-server GitHub Pages browser demos powered by unkernel";
              homepage = "https://github.com/conao3/rust-cli2web";
              license = pkgs.lib.licenses.asl20;
              mainProgram = "cli2web";
              platforms = pkgs.lib.platforms.unix;
            };
          };
        };
    };
}
