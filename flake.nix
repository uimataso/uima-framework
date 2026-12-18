{
  description = "uima-framework: the common base for my services";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    crane.url = "github:ipetkov/crane";
    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    treefmt-nix = {
      url = "github:numtide/treefmt-nix";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs =
    {
      self,
      nixpkgs,
      crane,
      rust-overlay,
      treefmt-nix,
    }:
    let
      uimaLib = import ./nix/lib.nix {
        inherit
          nixpkgs
          crane
          rust-overlay
          treefmt-nix
          ;
      };
    in
    {
      lib = uimaLib;
    }
    // uimaLib.eachSystem (
      system:
      let
        # A library workspace has nothing to install, so it is a project,
        # not a service.
        project = uimaLib.mkRustProject {
          inherit self system;
          name = "uima-framework";
          root = ./.;
          # Read at compile time.
          extraSrc = [
            ./crates/auth/http-reqwest/testdata
            ./crates/auth/postgres-sqlx/migrations
            ./crates/auth/postgres-sqlx/testdata
            ./crates/auth/sqlite-sqlx/migrations
            ./crates/auth/sqlite-sqlx/testdata
            ./crates/lock/postgres-sqlx/migrations
            ./crates/lock/postgres-sqlx/testdata
            ./crates/lock/sqlite-sqlx/migrations
            ./crates/lock/sqlite-sqlx/testdata
            ./crates/queue/postgres-sqlx/migrations
            ./crates/queue/postgres-sqlx/testdata
            ./crates/queue/sqlite-sqlx/migrations
            ./crates/queue/sqlite-sqlx/testdata
          ];
          devPackages = pkgs: [ pkgs.cargo-mutants ];
        };
        pkgs = nixpkgs.legacyPackages.${system};
        crates = map nixpkgs.lib.importTOML (
          nixpkgs.lib.filter (path: baseNameOf path == "Cargo.toml") (
            nixpkgs.lib.filesystem.listFilesRecursive ./crates
          )
        );
        roleViolations = import ./nix/crate-roles.nix { inherit (nixpkgs) lib; } crates;
        withoutLints = nixpkgs.lib.filter (crate: !(crate.lints.workspace or false)) crates;
      in
      {
        inherit (project) formatter;
        checks =
          project.checks
          // {
            # Each crate keeps to its role in docs/architecture.md.
            test-crate-roles =
              if roleViolations == [ ] then
                pkgs.runCommand "test-crate-roles" { } "touch $out"
              else
                throw "crates break their roles:\n${nixpkgs.lib.concatLines roleViolations}";
            # Each crate opts in to the workspace's lints, which cargo doesn't ask for.
            test-crate-lints =
              if withoutLints == [ ] then
                pkgs.runCommand "test-crate-lints" { } "touch $out"
              else
                throw "U-LINTS: crates without `[lints] workspace = true`:\n${
                  nixpkgs.lib.concatMapStrings (crate: "${crate.package.name}\n") withoutLints
                }";
          }
          # The tests build images, which are Linux-only.
          // nixpkgs.lib.optionalAttrs pkgs.stdenv.hostPlatform.isLinux (
            import ./nix/tests.nix { inherit pkgs uimaLib; }
          );
        devShells.default = project.devShell;
      }
    );
}
