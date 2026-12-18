---
name: new-service
description:
  Set up or maintain a service's repo on uima-framework, from a checkout of the framework. Use when
  creating a new service, adding the framework to an existing repo, bumping a service's toolchain or
  framework rev, or cutting a release.
---

# New service

Set up a service from a checkout of uima-framework, where the service's repo is the path the user
names; maintain it from the service's repo, whose `AGENTS.md` links this skill. The rules in
`docs/rules/` are the spec, most of them in [`project.md`](../../docs/rules/project.md), and each
step names the rules it meets.

This repo is the example for the flake and the copied files. For the parts only a service has, the
examples are [techo](https://git.uimataso.com/uima/techo)'s image, whose `contents` is a CLI it
calls, and the workflows of [sowah](https://github.com/uimataso/sowah) on GitHub or techo on
Forgejo. sowah's image still holds debugging tools, which U-IMAGE-CONTENTS rules out.

## Setting up

A flake sees only files git tracks, so `git add` each new file before running a nix command.

1. **Workspace.** In a new repo, create the Cargo workspace with the service's crate. Copy this
   repo's `rust-toolchain.toml`, components included (U-TOOLCHAIN), and `treefmt.nix`, adding a
   formatter for each other kind of file the repo has. Run
   `nix develop github:uimataso/uima-framework -c cargo generate-lockfile`. Done when `Cargo.toml`,
   `Cargo.lock`, `rust-toolchain.toml` and `treefmt.nix` are at the root and tracked.
2. **Flake.** Add the framework as the input named `uima`
   (`inputs.uima.url = "github:uimataso/uima-framework"`); the `actions` check and the
   `sync-actions` app find it by that name. Write `flake.nix` calling `mkRustService`, whose
   parameters are in [`nix/lib.nix`](../../nix/lib.nix), and place its parts with `eachSystem`,
   adding any other check or app with `//`, as this repo's [`flake.nix`](../../flake.nix) does. Pass
   `extraSrc` for each file the build or a test reads besides Rust and Cargo files, such as
   `migrations/` or a fixture. Done when, with `flake.lock` tracked, `nix flake show` lists
   `checks.<system>.actions` and `apps.<system>.sync-actions`, and `nix build .#<service>` builds.
3. **Copied files.** Copy from this repo, then adjust:
   - `.config/nextest.toml`, `.envrc` and `.gitignore`;
   - `[workspace.lints]` from `Cargo.toml`, with `[lints] workspace = true` in every crate
     (U-LINTS);
   - `clippy.toml` from U-CLIPPY-TOML's example, plus the `# Clippy` list of each framework crate
     the service uses, which `grep -l '^//! # Clippy' crates/*/*/src/lib.rs` finds;
   - the `justfile` recipes (U-RECIPES). Drop `test-nix` from `test` until the service has a
     `test-*` check, as it fails when there is none, drop `cargo test --doc` until a crate has a
     library target, and drop `mutants` unless `cargo-mutants` is in `devPackages`.

   A service with migrations commits `migrations/migrations.lock` and a test calling
   `uima_migrations_lock::check_migrations_lock` (U-MIGRATIONS-LOCK). In an existing repo, format
   everything in a commit of its own, list its full sha in `.git-blame-ignore-revs`, and run
   `git config blame.ignoreRevsFile .git-blame-ignore-revs`. Done when `just check test` passes.

4. **Framework crates.** List the `uima-*` crates the service uses, at the rev `flake.lock` locks
   `uima` at (U-SAME-REV), so the crates and the framework's actions are one commit. Done when every
   `uima-*` package in `Cargo.lock` has the same rev, and it is the rev `flake.lock` locks `uima`
   at.
5. **Image.** Pass `registry`, `source` and `images.<binary> = { ports; env; contents; uid; }` to
   `mkRustService` (U-IMAGE-CONTENTS). Done when `nix build .#<binary>-image` builds.
6. **Build sha.** Read the build sha as project.md's Build section says, and report it in the
   healthcheck's JSON field `sha`, which `wait-for-build` polls, or in a log line at startup for a
   service with no HTTP server. Done when a binary from `nix build .#<service>` reports the sha that
   `nix run .#build-sha` prints.
7. **Workflows.** Copy the example service's workflows for the host, then adjust names, registry and
   deploy steps (U-ACTIONS-PIN, U-PUBLISH-JOBS, U-CI-TIMEOUT):
   - trigger on `push` and `workflow_dispatch`, with main's run skipping a push that changes no file
     the images are built from, through `paths-ignore`;
   - have the user create the registry and its push credential, as both need their account, such as
     a package-write token in the `REGISTRY_TOKEN` secret on Forgejo, or an environment secret or
     the registry's trust of GitHub's OIDC on GitHub;
   - run the publish and tag jobs only on main or a release tag, with an `if:` on the ref, as
     `workflow_dispatch` can start a run on any branch (U-PUBLISH-JOBS);
   - put the jobs that move tags, with `move-tag` or a release's `tag-image`, in one `concurrency`
     group, so two runs can't move a tag in the wrong order, and publish in a job of its own outside
     it, so every commit on main still gets its images when a host drops a queued tag job;
   - in the release job, take the version from the tag with `release-version` and tag the image with
     `tag-image --no-overwrite`, which refuse a pre-release tag and a release already on another
     image;
   - give the tag and deploy jobs an `origin` they can read, as `is-tip`, `move-tag` and
     `wait-for-build` run `git ls-remote origin`;
   - on GitHub, limit the registry credentials to main and release tags, through an environment or
     the condition of the OIDC provider the registry trusts, as sowah's does;
   - on Forgejo, check out and log in with this repo's [`actions/`](../../actions), and give push
     access only to maintainers;
   - cache the nix store for the gate (`cache-nix-action` on GitHub, a volume on the Forgejo
     runner), but not for deploy jobs that only run the apps, and cache cargo's downloads and
     `target/`, restoring `target/` only from the same `rust-toolchain.toml`;
   - protect `v*` tags, so only maintainers can push a release.

   The examples don't follow every bullet yet; where one differs, such as a publish job with no
   guard on the ref, follow the bullet.

   Done when a push runs `just ci` and passes, and main's first run publishes the images.

8. **Registry cleanup.** Keep every release tag, the images the moving tags point at, and the most
   recent few images with only a build sha tag, through the registry's cleanup rules, or a scheduled
   workflow on a registry without them, such as ghcr.io. Done when the registry, or that workflow,
   has those three.
9. **Pointer.** Add a line to the service's `AGENTS.md` naming this skill
   (`https://github.com/uimataso/uima-framework/blob/main/skills/new-service/SKILL.md`) for bumps
   and releases, since a session in the service's repo doesn't load it. Done when the line is in
   `AGENTS.md`.

Setup is done when every rule in project.md, and U-MIGRATIONS-LOCK and U-RUSTLS, holds for the
service's repo.

## Maintaining

- **Toolchain bump.** Change `rust-toolchain.toml` alone. A release newer than the framework's
  locked rust-overlay needs `nix flake update rust-overlay` in the framework first, then a framework
  bump to that commit. Done when `just ci` passes.
- **Framework bump.** Set every `uima-*` `rev`, and lock `uima` at the same commit with
  `nix flake lock --override-input uima github:uimataso/uima-framework/<rev>`, then run
  `cargo update -p <a uima-* crate>` so `Cargo.lock` takes the rev, and `nix run .#sync-actions`.
  Done when `just ci` passes.
- **Release.** Push the tag (`v1.2.3`) once main's run has published the commit, and while the
  registry still keeps that image. A tag pushed earlier fails, and a re-run tags it. A release
  already on another image is refused, and so is a pre-release tag. Done when the registry shows
  `1.2.3` on the image main published for that commit.
- **Local framework checkout.** Point the crates at the checkout in `.cargo/config.toml`, which the
  copied `.gitignore` keeps out of git, and leave the `Cargo.lock` cargo rewrites uncommitted, as
  CI's build fails on either:

  ```toml
  [patch."https://github.com/uimataso/uima-framework"]
  uima-log-tracing-subscriber = { path = "../uima-framework/crates/log/tracing-subscriber" }
  ```

  Done when `git status` shows no changed `Cargo.lock` once you're back on the `rev`.
