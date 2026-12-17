# Project

What a project's repo has around its code, and how to set it up. This repo follows the parts that
apply to a library, so its own files are the example for those.

## Recipes

Every project's `justfile` has these recipes, and adds its own (such as `run`) beside them:

| Recipe      | Runs                                                                                         |
| ----------- | -------------------------------------------------------------------------------------------- |
| `fmt`       | Formats every file.                                                                          |
| `fmt-check` | Checks the formatting without changing files.                                                |
| `lint`      | The linters, warnings as errors.                                                             |
| `check`     | `fmt-check` and `lint`.                                                                      |
| `test`      | Every test the project has, Rust or not.                                                     |
| `ci`        | The whole gate, `nix flake check` then `test` with the CI test profile. CI runs this recipe. |

`nix flake check` runs the same checks as `check` and the `test-*` ones, and for a service also
builds it; the Rust tests stay out of it (see [Tests](#tests)). Before a commit, run
`just check test`.

## Flake

A project's `flake.nix` calls the framework's flake functions, in
[`nix/lib.nix`](../../nix/lib.nix), which list their parameters. `mkRustService` is for a service
and `mkRustProject` for a library. They return one system's parts, such as `checks` and `devShell`;
the project places them with `eachSystem`, so its own `flake.nix` shows what it outputs, and an
extra check or app goes beside them with `//`. This repo's [`flake.nix`](../../flake.nix) is the
library example.

## Depending on the framework

There is no facade crate re-exporting the others. An app lists the `uima-*` crates it uses once, all
at the same `rev`, in its root `[workspace.dependencies]` with its crates using
`{ workspace = true }`, or in `[dependencies]` for a single-crate app.

```toml
[workspace.dependencies]
uima-core = { git = "https://github.com/uimataso/uima-framework", rev = "<rev>" }
uima-log-tracing-subscriber = { git = "https://github.com/uimataso/uima-framework", rev = "<rev>" }
```

- **Toolchain:** the app's toolchain must be at least the framework's `rust-version`.
- **Local checkout:** put the `[patch]` in the app's `.cargo/config.toml` and don't commit it, so
  `nix build`, which only sees committed files, still uses the git `rev`. The patch also rewrites
  `Cargo.lock`; don't commit that either:

  ```toml
  [patch."https://github.com/uimataso/uima-framework"]
  uima-log-tracing-subscriber = { path = "../uima-framework/crates/log/tracing-subscriber" }
  ```

## Toolchain

- **`rust-toolchain.toml`** at the repo root is the only place the toolchain release is written.
  Copy this repo's [`rust-toolchain.toml`](../../rust-toolchain.toml), components included. It names
  an exact release, not `stable`, so a new release's lints can't break a build that passed.
- **The flake functions** read it with [rust-overlay] for the build, the checks and the dev shell,
  so CI gets the same release. A release newer than the framework's locked rust-overlay needs
  `nix flake update rust-overlay` in this repo first.
- **Bumping**: each project bumps on its own schedule, within what
  [depending on the framework](#depending-on-the-framework) allows.
- **`rust-version`**: a library sets it to the oldest Rust it builds with. A service leaves it out;
  its `rust-toolchain.toml` already says which Rust it uses.

## Build

The flake functions build with [crane].

- **Dependencies** build once in their own derivation and are reused by the build and the checks, so
  a change to the project's code doesn't rebuild them. Git dependencies need no hash.
- **Sources**: the Rust sources and Cargo files. Add any other file the build or a test reads, such
  as `migrations/` for `sqlx::migrate!` or a fixture under `include_str!`, through `extraSrc`.
- **Packages** are named, with no `packages.default`. `packages.<project>` holds every binary of the
  workspace, built once. A single-binary project passes `mainProgram`, so `nix run .#<project>` runs
  it.
- **Build sha**: the build sets `BUILD_SHA` to the commit's first 12 hex digits, with `-dirty` added
  for uncommitted changes. The image tag uses the same 12 digits, so the binary, what it reports and
  the image name one commit the same way. The app's `main` reads it with `option_env!("BUILD_SHA")`,
  falling back to `"unknown"` in a plain `cargo build`, and hands it to whatever reports it. A
  framework crate doesn't read it itself, since its value would be fixed when the dependencies are
  built. A healthcheck that `wait-for-build` polls reports it as the JSON field `sha`.
- **TLS** is rustls, not OpenSSL, so neither the build nor the image needs a system library.
- **C libraries** a crate finds through pkg-config go in `nativeLibs`; the build, the dev shell and
  the image then use the nix one. A library not listed isn't found, so a `-sys` crate that can
  builds its bundled copy.
- **Tests** don't run in the build; see [Tests](#tests).
- **Profile**: Cargo's default release profile.

## Image

`mkRustService` builds an image per binary in `images`, `packages.<binary>-image`, with nix's
`dockerTools.streamLayeredImage`; there is no Dockerfile.

- **Contents**: the binary and the CA certificates (`SSL_CERT_FILE` points at them). A project adds
  what its binary runs, such as a CLI it calls; debugging tools stay out.
- **User**: not root. The default uid is 65532; a project picks another when its volumes need one.
- **Config**: `ExposedPorts` and `Env` come from the project, with `RUST_LOG=info` by default.
- **Labels**: `org.opencontainers.image.revision` (the build sha) and
  `org.opencontainers.image.source` (the repo URL).
- **Tags**: see [CI](#ci).
- **Architecture**: the one the CI runner has.

## CI

Each project's workflow runs on its own CI host, in three stages:

1. **Every push**: `nix develop -c just ci`, so the gate is defined once, in the `justfile`.
2. **Main**: publish the images under the build sha, then move the project's moving tag, such as
   `latest`, only while the commit is still main's tip, so a slow run can't move it back. The tag
   stays where it is until a run of main's tip passes, so a failed tip holds it on an older commit.
   Then the project's own deploy steps, if any.
3. **A release tag** (`v1.2.3`) tags the images main already published for that commit as `1.2.3`,
   without rebuilding them, so production runs the image dev ran. A release already on another image
   is refused, and so is a pre-release tag. Push the tag once main's run has published the commit,
   and while the registry still keeps that image; a tag pushed earlier fails, and a re-run tags it.
   Only maintainers can push release tags, through the host's tag protection.

- **Publishing** goes through the flake's apps, so CI and a local run push the same way. Each app
  does one operation; which branch publishes and which tags move is the workflow's to decide:

  | App                                             | Does                                                                                                |
  | ----------------------------------------------- | --------------------------------------------------------------------------------------------------- |
  | `publish-image`                                 | Pushes each image under the build sha.                                                              |
  | `tag-image [--no-overwrite] <sha> <tag>...`     | Tags each image's build sha; `--no-overwrite` refuses a tag on another image.                       |
  | `build-sha`                                     | Prints the build sha.                                                                               |
  | `release-version <tag>`                         | Prints the version a release tag names, so `v1.2.3` gives `1.2.3`.                                  |
  | `is-tip <branch> <sha>`                         | Prints `true` at the branch's tip on `origin`, `false` elsewhere.                                   |
  | `move-tag <branch> <tag>...`                    | Tags the build sha while it is the branch's tip, and leaves the tags if not.                        |
  | `wait-for-build [--timeout <s>] <branch> <url>` | Waits until `<url>` serves the build sha while it is the branch's tip, and fails after the timeout. |

- **Forgejo jobs** run in a `nixos/nix` container, which has no node for actions/checkout; this
  repo's [`actions/`](../../actions) check out and log in to the registry with shell steps instead.
- **Framework actions** are pinned to the rev `flake.lock` locks the framework at; the `actions`
  check fails on any other. After `nix flake update uima`, `nix run .#sync-actions` pins them again.
- **Publish jobs** run only for main and release tags. They log in to the registry and have an
  `origin` they can read.
- **Registry credentials**: on GitHub, an environment that only main and release tags may deploy to
  holds them. Forgejo can't scope a secret to refs, so anyone who can push can read it; only
  maintainers get push access there.
- **One at a time**: the jobs that tag images, with `move-tag` or the release's `tag-image`, share
  one `concurrency` group, so they run one at a time. A host may drop a queued run; a tag job's drop
  leaves the tag where it was until a later run moves it, and so does a tag job that fails between
  images. Publishing is a job of its own, outside the group, since every commit on main still needs
  its images.
- **Actions** (GitHub) are pinned to a commit sha, with the version in a comment.
- **Triggers**: `push` and `workflow_dispatch`. Main's run skips a push that changes no file the
  images are built from, such as docs, through `paths-ignore`. Every job has a timeout.
- **Nix cache**: the gate's store is kept between runs, by `cache-nix-action` on GitHub and by a
  volume on the Forgejo runner. A deploy job that only runs the apps skips it, since their scripts
  come from cache.nixos.org faster than the store restores.
- **Cargo cache**: the tests compile outside the store, so cargo's downloads and `target/` are
  cached too. Both may restore from an older `Cargo.lock`, so only the changed crates build;
  `target/` only from the same `rust-toolchain.toml`, so the stale builds it keeps go with each new
  toolchain.

### Image retention

Each registry's own cleanup rules keep:

- every release tag (`1.2.3`);
- the images the moving tags point at;
- the most recent few images that have only a build sha tag.

## Dev shell

`nix develop` gives the toolchain and every tool the recipes run. A project adds the tools its own
recipes and tests need through `devPackages`.

## Formatting

Every file in the repo is formatted, not only Rust, with [treefmt] through [treefmt-nix].

- **`treefmt.nix`** at the repo root lists the formatters. Start from this repo's
  [`treefmt.nix`](../../treefmt.nix) and add a formatter for each other kind of file the project
  has.
- **rustfmt** comes from the toolchain `rust-toolchain.toml` pins, so the formatting doesn't change
  with whichever rustfmt is on `PATH`. It runs with its defaults, with no `rustfmt.toml`.
- **rumdl** reflows the Markdown of doc comments, which rustfmt leaves alone, to 80 columns after
  the `///` and its indent, with the settings in `treefmt.nix`. Code blocks in them stay as written.
  Plain `//` comments aren't reflowed.
- **The flake functions** turn `treefmt.nix` into the `formatter` (`nix fmt`), a `formatting` check,
  and a `treefmt` in the dev shell. They also add a `cargo-sort` program, which treefmt-nix doesn't
  have, for `treefmt.nix` to enable.

When adding formatting to an existing repo, format everything in a commit of its own and list it in
`.git-blame-ignore-revs`. GitHub and Forgejo read the file on their own; locally, run
`git config blame.ignoreRevsFile .git-blame-ignore-revs` once per clone.

```sh
# .git-blame-ignore-revs
# style: format every file with treefmt
<full commit sha>
```

## Lints

rustc's and Clippy's default lints, plus a few more that the project's `Cargo.toml` and
`clippy.toml` turn on.

- **The lint table**: copy this repo's `[workspace.lints]` from [`Cargo.toml`](../../Cargo.toml).
  Cargo can't share lints across repos, so each project keeps its own copy. Keep the lints at
  `warn`, not `deny`, so code in progress still builds.
- **Workspaces**: the table goes in `[workspace.lints]`, and every crate opts in with
  `[lints] workspace = true`; without that, the crate gets none of them. A single-crate project puts
  the table in `[lints]`.
- **Coverage**: Clippy checks every target and every feature, so the tests and the code behind the
  `testing` feature are linted too.
- **Silencing a lint**: prefer `#[expect(lint, reason = "...")]` to `#[allow(...)]`. Once the lint
  no longer fires, `expect` warns, so the attribute doesn't outlive its reason.
- **`clippy.toml`**: every project's has the `disallowed-macros` below, a project on
  `uima-http-axum-api` adds the `disallowed-types`, and one on `uima-client-http-reqwest` the
  `disallowed-methods`:

  ```toml
  # A test asserts with uima_testing::check!. std's assert! stays allowed: the code and the
  # framework's macros check an invariant with it, and the lint can't tell a test from the code.
  disallowed-macros = [
    { path = "std::assert_eq", reason = "U-CHECK: use uima_testing::check" },
    { path = "std::assert_ne", reason = "U-CHECK: use uima_testing::check" },
  ]

  # A body, query or path axum's own extractors would refuse answers the error body.
  disallowed-types = [
    { path = "axum::Json", reason = "use uima_http_axum_api::ApiJson" },
    { path = "axum::extract::Query", reason = "use uima_http_axum_api::ApiQuery" },
    { path = "axum::extract::Path", reason = "use uima_http_axum_api::ApiPath" },
  ]

  # A request sent around HttpClient::send has no log or metrics, and its errors hold the URL.
  disallowed-methods = [
    { path = "reqwest::RequestBuilder::send", reason = "use uima_client_http_reqwest::HttpClient::send" },
    { path = "reqwest::Client::execute", reason = "use uima_client_http_reqwest::HttpClient::send" },
    { path = "reqwest::get", reason = "use uima_client_http_reqwest::HttpClient::send" },
  ]
  ```

## Tests

- **Runner**: the tests run with [nextest], and the doctests with `cargo test --doc`, which nextest
  doesn't run. Both turn on every feature, so the tests behind one run too.
- **Outside the sandbox**: the Rust tests run in the dev shell, not in `nix flake check`, so they
  can reach Docker and the project's other tools.
- **Nix tests**: a flake check named `test-*` is a test nix runs, and `just test` builds it with the
  rest.
- **Nextest config**: copy this repo's [`.config/nextest.toml`](../../.config/nextest.toml). Every
  run kills a hung test, and CI runs nextest with the `ci` profile, which also reports every
  failure.
- **External services**: a test that needs a service, such as Postgres, starts it with
  [testcontainers]; see [Testing](testing.md#test-harness).
- **Migrations**: a project with migrations commits `migrations/migrations.lock`, and a test checks
  it with `uima-migrations-lock`'s `check_migrations_lock`, so a merged migration can't change
  unnoticed and two branches can't merge migrations with the same number.
- **Proptest**: commit the `proptest-regressions/` files, so a case that once failed runs every
  time.

[crane]: https://crane.dev
[nextest]: https://nexte.st
[testcontainers]: https://github.com/testcontainers/testcontainers-rs
[rust-overlay]: https://github.com/oxalica/rust-overlay
[treefmt]: https://github.com/numtide/treefmt
[treefmt-nix]: https://github.com/numtide/treefmt-nix
