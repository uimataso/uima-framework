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
        cargoTomls = nixpkgs.lib.filter (path: baseNameOf path == "Cargo.toml") (
          nixpkgs.lib.filesystem.listFilesRecursive ./crates
        );
        crates = map nixpkgs.lib.importTOML cargoTomls;
        roleViolations = import ./nix/crate-roles.nix {
          inherit (nixpkgs) lib;
        } ((nixpkgs.lib.importTOML ./Cargo.toml).workspace.dependencies) crates;
        dirViolations = import ./nix/crate-dirs.nix { inherit (nixpkgs) lib; } (
          map (path: {
            dir = nixpkgs.lib.removePrefix "./" (nixpkgs.lib.path.removePrefix ./. (dirOf path));
            toml = nixpkgs.lib.importTOML path;
          }) cargoTomls
        );
        withoutLints = nixpkgs.lib.filter (crate: !(crate.lints.workspace or false)) crates;
        ruleChecks = pkgs.callPackage ./nix/rule-checks.nix { };
        # The flake check that runs `rule-checks <check>` on the tracked files.
        ruleCheck =
          name: check:
          pkgs.runCommand name { } ''
            cd ${self}
            ${nixpkgs.lib.getExe ruleChecks} ${check}
            touch $out
          '';
        ruleIndex = pkgs.callPackage ./nix/rule-index.nix { };
      in
      {
        inherit (project) formatter;
        # `just rule-index` writes docs/rules/index.md with it.
        apps.rule-index = {
          type = "app";
          program = nixpkgs.lib.getExe ruleIndex;
          inherit (ruleIndex) meta;
        };
        checks =
          project.checks
          // {
            # Each crate keeps to its role in docs/architecture.md.
            test-crate-roles =
              if roleViolations == [ ] then
                pkgs.runCommand "test-crate-roles" { } "touch $out"
              else
                throw "crates break their roles:\n${nixpkgs.lib.concatLines roleViolations}";
            # Each crate's directory and package name follow U-FW-CRATE-DIR.
            test-crate-dirs =
              if dirViolations == [ ] then
                pkgs.runCommand "test-crate-dirs" { } "touch $out"
              else
                throw "crates break their directories:\n${nixpkgs.lib.concatLines dirViolations}";
            # docs/rules/index.md is what `rule-index` builds from the rules.
            test-rule-index = pkgs.runCommand "test-rule-index" { } ''
              cd ${self}
              ${nixpkgs.lib.getExe ruleIndex} --check
              touch $out
            '';
            # U-FW-MIGRATIONS-TABLE, which nix/rule-checks.nix finds a break of.
            test-migrations-tables = ruleCheck "test-migrations-tables" "migrations-tables";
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
