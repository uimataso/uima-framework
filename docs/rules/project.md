# Project

What a project's repo has around its code. These rules hold for every project, this repo included,
which follows the parts that apply to a library. How to set up a new service, step by step, is the
[`new-service` skill](../../.claude/skills/new-service/SKILL.md).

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
builds it; the Rust tests stay out of it, as [Tests](#tests) says.

### U-RECIPES: A project has the shared recipes

A project's `justfile` has the recipes in the table above, each running what the table says.

- **Level**: must.
- **Why**:
  - A person or agent runs the same command in every project, and CI's gate is defined once.
- **How to check**: manual.
  - Review: look for a recipe missing from a `justfile`, or one running something else.

### U-RUN-CHECKS: Run the checks before a commit

Run `just check test` before a commit. The formatters and linters it runs say how to fix what they
find, so their rules aren't written out here.

- **Level**: must.
- **Why**:
  - A commit doesn't break the gate for the next person, and review reads code that already passes.
- **How to check**: automated.
  - CI: `just ci` runs the same checks on every push and fails on what they find.

## Depending on the framework

There is no facade crate re-exporting the others.

```toml
[workspace.dependencies]
uima-core = { git = "https://github.com/uimataso/uima-framework", rev = "<rev>" }
uima-log-tracing-subscriber = { git = "https://github.com/uimataso/uima-framework", rev = "<rev>" }
```

### U-SAME-REV: Take every framework crate at one `rev`

An app lists each `uima-*` crate it uses once, all at the same `rev`, in its root
`[workspace.dependencies]` with its crates using `{ workspace = true }`, or in `[dependencies]` for
a single-crate app.

- **Level**: must.
- **Why**:
  - The framework's crates are tested together at one commit; two revs build two copies of a shared
    crate, whose types don't match.
- **How to check**: manual.
  - Review: look for a `uima-*` dependency with another `rev`, a `branch`, or a `tag`.

### U-LOCAL-PATCH: Keep a local framework checkout out of git

A `[patch]` to a local framework checkout goes in the app's `.cargo/config.toml`, which isn't
committed, and so doesn't the `Cargo.lock` it rewrites.

- **Level**: must.
- **Why**:
  - `nix build` sees only committed files, so it still builds the `rev` the app names, as CI does.
- **How to check**: manual.
  - Review: look for a committed `.cargo/config.toml` with a `[patch]`, or a `Cargo.lock` pointing
    at a path.
- **Example**:

  ```toml
  # .cargo/config.toml, not committed
  [patch."https://github.com/uimataso/uima-framework"]
  uima-log-tracing-subscriber = { path = "../uima-framework/crates/log/tracing-subscriber" }
  ```

## Toolchain

The flake functions read `rust-toolchain.toml` with [rust-overlay] for the build, the checks and the
dev shell, so CI gets the same release. An app's toolchain is at least the framework's
`rust-version`.

### U-TOOLCHAIN: Pin an exact release in `rust-toolchain.toml`

`rust-toolchain.toml` at the repo root is the only place the toolchain release is written, and it
names an exact release, not `stable`.

- **Level**: must.
- **Why**:
  - A new release's lints can't break a build that passed, and the build, the checks and the dev
    shell use one release.
- **How to check**: manual.
  - Review: look for a `channel` that isn't a version, and for a release written anywhere else.

### U-RUST-VERSION: A library sets `rust-version`, a service doesn't

A library sets `rust-version` to the oldest Rust it builds with. A service leaves it out.

- **Level**: should.
- **Why**:
  - An app learns which Rust a library needs from Cargo, while a service's `rust-toolchain.toml`
    already says which Rust it uses.
- **How to check**: manual.
  - Review: look for `rust-version` in a service, or a library without it.

## Build

The flake functions build with [crane]. Dependencies build once in their own derivation, reused by
the build and the checks. `packages.<project>` holds every binary of the workspace, built once, with
no `packages.default`; a single-binary project passes `mainProgram`, so `nix run .#<project>` runs
it. The build sees only the Rust sources and Cargo files, so a project adds any other file the build
or a test reads, such as `migrations/`, through `extraSrc`. C libraries a crate finds through
pkg-config go in `nativeLibs`. Tests don't run in the build, and the profile is Cargo's default
release one.

The build sets `BUILD_SHA` to the commit's first 12 hex digits, with `-dirty` added for uncommitted
changes. The image tag uses the same 12 digits.

### U-BUILD-SHA: Only the app's `main` reads `BUILD_SHA`

An app's `main` reads `BUILD_SHA` with `option_env!("BUILD_SHA")`, falling back to `"unknown"`, and
hands it to whatever reports it. A framework crate never reads it.

- **Level**: must.
- **Why**:
  - The binary, what it reports and its image name one commit the same way.
  - A framework crate is built with the dependencies, so its value would be fixed then.
- **How to check**: manual.
  - Review: look for `BUILD_SHA` outside an app's `main`.

### U-RUSTLS: TLS is rustls

A project's TLS is rustls, never OpenSSL.

- **Level**: must.
- **Why**:
  - Neither the build nor the image needs a system library.
- **How to check**: manual.
  - Review: look for `openssl` or `native-tls` in `Cargo.lock`.

## Image

`mkRustService` builds an image per binary, `packages.<binary>-image`, with nix's
`dockerTools.streamLayeredImage`; there is no Dockerfile. It runs as uid 65532, not root, unless a
project picks another for its volumes. `ExposedPorts` and `Env` come from the project, with
`RUST_LOG=info` by default. It is labeled with `org.opencontainers.image.revision` (the build sha)
and `org.opencontainers.image.source`, and built for the CI runner's architecture.

### U-IMAGE-CONTENTS: An image holds what the binary runs

An image holds the binary, the CA certificates, and what the binary runs, such as a CLI it calls,
and never debugging tools.

- **Level**: must.
- **Why**:
  - A smaller image has less to patch and less for an attacker to use.
- **How to check**: manual.
  - Review: look for a package in the image's contents the binary doesn't call.

## CI

Each project's workflow runs on its own CI host, in three stages:

1. **Every push**: `nix develop -c just ci`.
2. **Main**: publish the images under the build sha, then move the project's moving tag, such as
   `latest`, only while the commit is still main's tip, so a slow run can't move it back. Then the
   project's own deploy steps, if any.
3. **A release tag** (`v1.2.3`) tags the images main already published for that commit as `1.2.3`,
   without rebuilding them, so production runs the image dev ran. A release already on another image
   is refused, and so is a pre-release tag.

Publishing goes through the flake's apps, so CI and a local run push the same way. Each app does one
operation; which branch publishes and which tags move is the workflow's to decide:

| App                                             | Does                                                                                                |
| ----------------------------------------------- | --------------------------------------------------------------------------------------------------- |
| `publish-image`                                 | Pushes each image under the build sha.                                                              |
| `tag-image [--no-overwrite] <sha> <tag>...`     | Tags each image's build sha; `--no-overwrite` refuses a tag on another image.                       |
| `build-sha`                                     | Prints the build sha.                                                                               |
| `release-version <tag>`                         | Prints the version a release tag names, so `v1.2.3` gives `1.2.3`.                                  |
| `is-tip <branch> <sha>`                         | Prints `true` at the branch's tip on `origin`, `false` elsewhere.                                   |
| `move-tag <branch> <tag>...`                    | Tags the build sha while it is the branch's tip, and leaves the tags if not.                        |
| `wait-for-build [--timeout <s>] <branch> <url>` | Waits until `<url>` serves the build sha while it is the branch's tip, and fails after the timeout. |

Forgejo jobs run in a `nixos/nix` container, which has no node for actions/checkout, so this repo's
[`actions/`](../../actions) check out and log in to the registry with shell steps. The gate's nix
store and cargo's downloads and `target/` are cached between runs.

### U-ACTIONS-PIN: Pin every action

A GitHub action is pinned to a commit sha, with its version in a comment, and a framework action to
the rev `flake.lock` locks the framework at.

- **Level**: must.
- **Why**:
  - A moved tag can't change what a workflow runs.
  - A framework action runs the same code as the framework the project builds with.
- **How to check**: partly automated.
  - CI: the `actions` flake check fails on a framework action at another rev;
    `nix run .#sync-actions` pins them again.
  - Review: look for a GitHub action pinned to a tag or branch.

### U-PUBLISH-JOBS: Only main and release tags publish

Publish jobs run only for main and release tags, and only they can read the registry credentials.

- **Level**: must.
- **Why**:
  - A branch can't push an image that main's tags or a release could then point at.
- **How to check**: manual.
  - Review: look for a publish job another ref can trigger, and for registry credentials outside a
    GitHub environment limited to main and release tags.
- **Exceptions**: Forgejo can't scope a secret to refs, so there anyone who can push can read it;
  only maintainers get push access.

### U-TAG-CONCURRENCY: Tag jobs run one at a time

The jobs that move tags, with `move-tag` or a release's `tag-image`, share one `concurrency` group.
Publishing is a job of its own, outside the group.

- **Level**: must.
- **Why**:
  - Two runs can't move a tag in the wrong order.
  - Every commit on main still gets its images, even when a host drops a queued tag job.
- **How to check**: manual.
  - Review: look for a tag job outside the group, or publishing inside it.

### U-CI-TIMEOUT: Every CI job has a timeout

Every job in a workflow has a timeout.

- **Level**: must.
- **Why**:
  - A hung job fails instead of holding a runner until the host's limit.
- **How to check**: manual.
  - Review: look for a job without `timeout-minutes`.

## Formatting

Every file in the repo is formatted, not only Rust, with [treefmt] through [treefmt-nix], from the
formatters `treefmt.nix` lists. rustfmt comes from the pinned toolchain, with its defaults. rumdl
reflows the Markdown of doc comments to 80 columns; plain `//` comments aren't reflowed. The flake
functions turn `treefmt.nix` into `nix fmt`, a `formatting` check and a `treefmt` in the dev shell.

## Lints

rustc's and Clippy's default lints, plus a few more that the project's `Cargo.toml` and
`clippy.toml` turn on. Clippy checks every target and every feature, so the tests and the code
behind `testing` are linted too.

### U-LINTS: A project copies the lint table, and every crate opts in

A project's `[workspace.lints]` is a copy of this repo's in [`Cargo.toml`](../../Cargo.toml), at
`warn`, and every crate has `[lints] workspace = true`. A single-crate project puts the table in
`[lints]`.

- **Level**: must.
- **Why**:
  - Cargo can't share lints across repos, so each copy keeps every project linted the same way.
  - At `warn`, code in progress still builds; `just lint` turns warnings into errors.
  - A crate without `workspace = true` gets none of the table.
- **How to check**: partly automated.
  - CI: this repo's `test-crate-lints` check fails on a crate without `[lints] workspace = true`.
  - Review: look for a lint table that differs from this repo's, or a crate in another project
    without `workspace = true`.

### U-EXPECT: Silence a lint with `expect`

By default, silence a lint with `#[expect(lint, reason = "...")]`, not `#[allow(...)]`.

- **Level**: should.
- **Why**:
  - Once the lint no longer fires, `expect` warns, so the attribute doesn't outlive its reason.
- **How to check**: partly automated.
  - Lint: `allow_attributes_without_reason` fails on an attribute without a reason.
  - Review: look for `#[allow(...)]`.

### U-CLIPPY-TOML: `clippy.toml` bans what the framework replaces

A project's `clippy.toml` has the `disallowed-macros` below. One on `uima-http-axum-api` adds the
`disallowed-types`, and one on `uima-client-http-reqwest` the `disallowed-methods`.

- **Level**: must.
- **Why**:
  - Code can't go around what the framework adds, such as `check!`'s report, the error body, or a
    request's log and metrics.
- **How to check**: manual.
  - Review: look for a project whose `clippy.toml` lacks a list for a crate it uses.
- **Example**:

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

The tests run with [nextest], and the doctests with `cargo test --doc`, which nextest doesn't run,
both with every feature on. They run in the dev shell, not in `nix flake check`, so they can reach
Docker and the project's other tools. A flake check named `test-*` is a test nix runs, and
`just test` builds it with the rest. A project copies this repo's
[`.config/nextest.toml`](../../.config/nextest.toml), so every run kills a hung test and CI's `ci`
profile reports every failure.

### U-TESTCONTAINERS: A test starts the services it needs

A test that needs a service, such as Postgres, starts it with [testcontainers], through a harness as
[Testing](testing.md#test-harness) says.

- **Level**: must.
- **Why**:
  - A test runs the same on every machine and in CI, with nothing to start by hand.
- **How to check**: manual.
  - Review: look for a test reading a service's address from the environment, or a service in a
    compose file the tests need.

### U-MIGRATIONS-LOCK: Lock the migrations

A project with migrations commits `migrations/migrations.lock`, and a test checks it with
`uima-migrations-lock`'s `check_migrations_lock`.

- **Level**: must.
- **Why**:
  - A merged migration can't change unnoticed, and two branches can't merge migrations with the same
    number.
- **How to check**: partly automated.
  - Test: `check_migrations_lock` fails when a migration differs from the lock.
  - Review: look for a `migrations/` without the lock or its test.

### U-PROPTEST-REGRESSIONS: Commit proptest's regressions

A project commits the `proptest-regressions/` files.

- **Level**: must.
- **Why**:
  - A case that once failed runs every time.
- **How to check**: manual.
  - Review: look for `proptest-regressions` in `.gitignore`, or a failing case's file left out of a
    commit.

[crane]: https://crane.dev
[nextest]: https://nexte.st
[testcontainers]: https://github.com/testcontainers/testcontainers-rs
[rust-overlay]: https://github.com/oxalica/rust-overlay
[treefmt]: https://github.com/numtide/treefmt
[treefmt-nix]: https://github.com/numtide/treefmt-nix
