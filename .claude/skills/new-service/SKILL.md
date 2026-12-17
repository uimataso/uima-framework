---
name: new-service
description:
  Set up or maintain a service's repo on uima-framework. Use when creating a new service, adding the
  framework to an existing repo, bumping its toolchain or framework rev, or cutting a release.
---

# New service

The steps to give a repo what [`docs/rules/project.md`](../../../docs/rules/project.md) says every
project has. The rules there are the spec: each step names the rules it meets, and a step is done
when its rules hold. This repo is the example for a library; an existing service's repo is the
example for the parts only a service has, such as the image and the publish jobs.

## Setting up

1. **Flake.** Write `flake.nix` calling `mkRustService` from the framework's flake (its parameters
   are in [`nix/lib.nix`](../../../nix/lib.nix)), and place its parts with `eachSystem`, adding any
   extra check or app with `//`. Pass `extraSrc` for every file the build or a test reads besides
   Rust and Cargo files (`migrations/`, fixtures), `nativeLibs` for C libraries found through
   pkg-config, `devPackages` for tools the recipes need, and `mainProgram` for a single binary. Done
   when `nix flake check` evaluates and `nix build .#<service>` builds.
2. **Copied files.** Copy from this repo, then adjust:
   - `rust-toolchain.toml`, components included (U-TOOLCHAIN);
   - `treefmt.nix`, adding a formatter for each other kind of file the repo has;
   - `.config/nextest.toml`;
   - `[workspace.lints]` from `Cargo.toml`, with `[lints] workspace = true` in every crate
     (U-LINTS);
   - `clippy.toml`'s lists for the framework crates the service uses (U-CLIPPY-TOML);
   - the `justfile` recipes (U-RECIPES).

   Done when `just check test` passes.

3. **Framework crates.** List each `uima-*` crate the service uses at one `rev` (U-SAME-REV). Its
   toolchain is at least the framework's `rust-version`.
4. **Build sha.** `main` reads `option_env!("BUILD_SHA")`, falling back to `"unknown"`, and hands it
   to the healthcheck, which reports it as the JSON field `sha` for `wait-for-build` (U-BUILD-SHA).
5. **Image.** Pass `images`, `registry` and `source` to `mkRustService`, with each binary's
   `ExposedPorts`, `Env`, extra contents (U-IMAGE-CONTENTS), and a uid when its volumes need one
   other than 65532. Done when `nix build .#<binary>-image` builds.
6. **Workflows.** Copy an existing service's workflows for its host (GitHub or Forgejo) and adjust
   names, registry and deploy steps. They meet U-ACTIONS-PIN, U-PUBLISH-JOBS, U-TAG-CONCURRENCY and
   U-CI-TIMEOUT, and also:
   - trigger on `push` and `workflow_dispatch`, with main's run skipping a push that changes no file
     the images are built from, through `paths-ignore`;
   - on GitHub, keep the registry credentials in an environment only main and release tags may
     deploy to;
   - on Forgejo, check out and log in with this repo's [`actions/`](../../../actions);
   - cache the nix store (`cache-nix-action` on GitHub, a volume on the Forgejo runner) for the
     gate, not for deploy jobs that only run the apps; cache cargo's downloads and `target/`,
     restoring `target/` only from the same `rust-toolchain.toml`.

   Done when a push runs `just ci` and passes, and main's first run publishes the images.

7. **Registry cleanup.** Set the registry's own cleanup rules to keep every release tag, the images
   the moving tags point at, and the most recent few images with only a build sha tag.
8. **Formatting an existing repo.** Format everything in a commit of its own, list its full sha in
   `.git-blame-ignore-revs`, and run `git config blame.ignoreRevsFile .git-blame-ignore-revs` in
   each clone.

## Maintaining

- **Toolchain bump.** Change `rust-toolchain.toml` alone. A release newer than the framework's
  locked rust-overlay needs `nix flake update rust-overlay` in the framework first.
- **Framework bump.** Change every `uima-*` `rev` together. After `nix flake update uima`, run
  `nix run .#sync-actions` to pin the framework's actions again.
- **Release.** Push the tag (`v1.2.3`) once main's run has published the commit, and while the
  registry still keeps that image. A tag pushed earlier fails, and a re-run tags it. Only
  maintainers can push release tags, through the host's tag protection.
- **Local framework checkout.** Put the `[patch]` in `.cargo/config.toml` and leave it and the
  rewritten `Cargo.lock` uncommitted (U-LOCAL-PATCH).
