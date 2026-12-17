# Project

What a project's repo has around its code. These rules hold for every project, this repo included,
which follows the parts that apply to a library. The steps to set up and maintain a service's repo
are the [`new-service` skill](../../.claude/skills/new-service/SKILL.md).

## Recipes

Every project's `justfile` has these recipes, and adds its own (such as `run`) beside them:

| Recipe      | Runs                                                                                     |
| ----------- | ---------------------------------------------------------------------------------------- |
| `fmt`       | every formatter, changing files                                                          |
| `fmt-check` | the formatters, without changing files                                                   |
| `lint`      | the linters, warnings as errors                                                          |
| `check`     | `fmt-check` and `lint`                                                                   |
| `test`      | every test the project has, Rust or not                                                  |
| `ci`        | the whole gate, `nix flake check` then `test` with the CI test profile; CI runs this one |

`nix flake check` also runs `cargo doc` with rustdoc's warnings as errors, in its `doc` check, and
builds a service.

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
- **How to check**: partly automated.
  - CI: `just ci` runs the same checks on the tip of every push to a branch, and fails on what they
    find.
  - Review: an earlier commit of the push isn't checked; look for one that fixes the formatting or a
    lint of the commit before it.

## Depending on the framework

There is no facade crate re-exporting the others; an app lists the `uima-*` crates it uses.

```toml
[workspace.dependencies]
uima-core = { git = "https://github.com/uimataso/uima-framework", rev = "<rev>" }
uima-log-tracing-subscriber = { git = "https://github.com/uimataso/uima-framework", rev = "<rev>" }
```

### U-SAME-REV: Take every framework crate at one `rev`

An app takes every `uima-*` crate at the same `rev`, listing each once, in the root
`[workspace.dependencies]` with its crates using `workspace = true`, or in `[dependencies]` for a
single-crate app.

- **Level**: must.
- **Why**:
  - The framework's crates are tested together at one commit, and two revs build two copies of a
    shared crate, whose types don't match.
- **How to check**: manual.
  - Review: look for a `uima-*` dependency with another `rev`, a `branch`, or a `tag`.

### U-LOCAL-PATCH: Keep a local framework checkout out of git

A `[patch]` to a local framework checkout goes in the app's `.cargo/config.toml`, which isn't
committed, and neither is the `Cargo.lock` it rewrites.

- **Level**: must.
- **Why**:
  - A committed patch path doesn't exist in CI or on another machine, so the build fails there.
  - `nix build` ignores the untracked `.cargo/config.toml`, so once `Cargo.lock` is restored it
    builds the `rev` the app names, as CI does.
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

`rust-toolchain.toml` at the repo root is the only place the toolchain's `channel` is written, and
it names an exact release, not `stable`.

- **Level**: must.
- **Why**:
  - A new release's lints can't break a build that passed, and the build, the checks and the dev
    shell use one release.
  - Cost: each new release is a bump by hand.
- **How to check**: manual.
  - Review: look for a `channel` that isn't a version, and for a toolchain pinned anywhere else. A
    library's `rust-version` is its minimum, not a pin.
- **Exceptions**: a test fixture's own project, such as those under `nix/tests/`.

### U-RUST-VERSION: A library sets `rust-version`, a service doesn't

By default, a library sets `rust-version` to the oldest Rust it builds with, and a service leaves it
out.

- **Level**: should.
- **Why**:
  - An app learns from Cargo which Rust a library needs.
  - A service's `rust-version` would be a second toolchain number beside `rust-toolchain.toml`,
    which goes stale when one is bumped without the other.
- **How to check**: manual.
  - Review: look for `rust-version` in a service, or a library without it.

## Build

The flake functions in [`nix/lib.nix`](../../nix/lib.nix), `mkRustService` for a service and
`mkRustProject` for a library, build with [crane]; their parameters are listed there. The build sees
only the Rust sources and Cargo files, so a project passes any other file it reads, such as
`migrations/`, through `extraSrc`. Tests don't run in the build.

The build sets `BUILD_SHA` to the commit's first 12 hex digits, with `-dirty` added for uncommitted
changes. The image tag uses the same 12 digits. An app reads it with `option_env!("BUILD_SHA")`,
falling back to `"unknown"` for a build outside nix.

### U-BUILD-SHA: A framework crate never reads `BUILD_SHA`

A framework crate never reads `BUILD_SHA`, but takes the sha as a value from the app.

- **Level**: must.
- **Why**:
  - A framework crate is built with the dependencies, so its value would be fixed then.
- **How to check**: manual.
  - Review: look for `BUILD_SHA` in a framework crate.

### U-RUSTLS: TLS is rustls

A project's TLS is rustls, never OpenSSL.

- **Level**: must.
- **Why**:
  - Neither the build nor the image needs a system library.
- **How to check**: manual.
  - Review: look for a package named `openssl`, `openssl-sys` or `native-tls` in `Cargo.lock`.

## Image

`mkRustService` builds an image per binary in `images` with nix's `dockerTools`, with no Dockerfile,
running as a user that isn't root.

### U-IMAGE-CONTENTS: An image holds what the binary runs

An image holds the binary, the CA certificates, and what the binary runs, such as a CLI it calls,
and never debugging tools.

- **Level**: must.
- **Why**:
  - A smaller image has less to patch and less for an attacker to use.
  - Cost: a running container has no shell or tools; debug it from another container.
- **How to check**: manual.
  - Review: look for a package in an image's `contents` the binary doesn't call.

## CI

Each project's workflow runs on its own CI host, in three stages:

1. **Every push** to a branch runs `nix develop -c just ci`, and so does each push to main that
   changes a file the images are built from. A push to main changing only other files, such as docs,
   was checked on its branch.
2. **Main**: publish the images under the build sha, then move the project's moving tag, such as
   `latest`, only while the commit is still main's tip, so a slow run can't move it back. A failed
   or dropped run leaves the tag where it was until a later run of the tip moves it. Then the
   project's own deploy steps, if any.
3. **A release tag** (`v1.2.3`) tags the images main already published for that commit as `1.2.3`,
   without rebuilding them, so production runs the image dev ran.

Publishing goes through the flake's apps, so CI and a local run push the same way. Each app does one
operation, and which branch publishes and which tags move is the workflow's to decide. They are
defined in [`nix/lib.nix`](../../nix/lib.nix).

### U-ACTIONS-PIN: Pin every action

A third-party action is pinned to a commit sha, with its version in a comment, and a framework
action to the rev `flake.lock` locks the framework at.

- **Level**: must.
- **Why**:
  - A moved tag can't change what a workflow runs.
  - A framework action runs the same code as the framework the project builds with.
- **How to check**: partly automated.
  - CI: the `actions` flake check fails on a framework action at another rev.
  - Review: look for a third-party action pinned to a tag or branch.

### U-PUBLISH-JOBS: Only main and release tags publish

Publish jobs run only for main and release tags, and only those refs can get the registry
credentials.

- **Level**: must.
- **Why**:
  - A branch can't push an image that main's tags or a release could then point at.
- **How to check**: manual.
  - Review: look for a publish job another ref can trigger, such as through `workflow_dispatch`, and
    for registry credentials not limited to main and release tags, by a GitHub environment or an
    OIDC provider's condition.
- **Exceptions**: on Forgejo, which can't scope a secret to refs, the credentials are readable by
  anyone who can push.

### U-TAG-CONCURRENCY: Tag jobs share a group, publishing stays out of it

The jobs that move tags, with `move-tag` or a release's `tag-image`, share one `concurrency` group,
and publishing is a job of its own outside it.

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
- **Exceptions**: a job that calls a reusable workflow, which can't set a timeout; the called
  workflow's jobs have theirs.

## Formatting

Every file in the repo is formatted, not only Rust, with [treefmt] through [treefmt-nix], from the
formatters `treefmt.nix` lists. This repo's rustfmt runs with its defaults. The flake functions turn
`treefmt.nix` into `nix fmt`, a `formatting` check and a `treefmt` in the dev shell, and add a
`cargo-sort` program for `treefmt.nix` to enable.

## Lints

rustc's and Clippy's default lints, plus a few more that the project's `Cargo.toml` and
`clippy.toml` turn on. Clippy checks every target and every feature, so the tests and the code
behind `testing` are linted too.

### U-LINTS: A project copies the lint table, and every crate opts in

A project's `[workspace.lints]` is a copy of this repo's in [`Cargo.toml`](../../Cargo.toml), at
`warn`, and every crate has `[lints] workspace = true`, or a single-crate project puts the table in
`[lints]`.

- **Level**: must.
- **Why**:
  - Cargo can't share lints across repos, so each copy keeps every project linted the same way.
  - At `warn`, code in progress still builds; `just lint` turns warnings into errors.
  - A crate without `workspace = true` gets none of the table.
- **How to check**: partly automated.
  - CI: in this repo, `test-crate-lints` fails on a crate without `[lints] workspace = true`.
  - Review: look for a lint table that differs from this repo's, or a crate in another project
    without `workspace = true`.

### U-EXPECT: Silence a lint with `expect`

By default, silence a lint with `#[expect(lint, reason = "...")]`, not `#[allow(...)]`.

- **Level**: should.
- **Why**:
  - Once the lint no longer fires, `expect` warns, so the attribute doesn't outlive its reason.
- **How to check**: manual.
  - Review: look for `#[allow(...)]`.

### U-CLIPPY-TOML: `clippy.toml` bans what the framework replaces

A project's `clippy.toml` has the `disallowed-macros` below and the time entries of
`disallowed-methods` and `disallowed-types`. A project that uses `uima-http-axum-api` adds the axum
entries, and one that uses `uima-client-http-reqwest` the reqwest entries.

- **Level**: must.
- **Why**:
  - Code can't go around what the framework adds, such as `check!`'s report, the error body, or a
    request's log and metrics.
  - The time rules, U-CLOCK, U-TOKIO-TIME and U-TIME-TYPES, hold in every project, since a lint
    finds the code that breaks them, not only review.
- **How to check**: manual.
  - Review: look for a project whose `clippy.toml` lacks an entry for a crate it uses, or a time
    entry.
- **Exceptions**: this repo's crates that implement those wrappers need the banned axum and reqwest
  items, so its `clippy.toml` has `disallowed-macros` and the time entries, but not the axum and
  reqwest ones.
- **Example**:

  ```toml
  # A test asserts with uima_testing::check!. std's assert! stays allowed, since the code and the
  # framework's macros check invariants with it, and the lint can't tell a test from the code.
  disallowed-macros = [
    { path = "std::assert_eq", reason = "U-CHECK: use uima_testing::check" },
    { path = "std::assert_ne", reason = "U-CHECK: use uima_testing::check" },
  ]

  disallowed-methods = [
    # The current time comes from a Clock, and a wait from tokio's clock.
    { path = "jiff::Timestamp::now", reason = "U-CLOCK: read the time from a Clock" },
    { path = "jiff::ZonedDateTime::now", reason = "U-CLOCK: read the time from a Clock" },
    { path = "std::time::SystemTime::now", reason = "U-CLOCK: read the time from a Clock" },
    { path = "std::time::SystemTime::elapsed", reason = "U-CLOCK: read the time from a Clock" },
    { path = "std::thread::sleep", reason = "U-TOKIO-TIME: wait with tokio::time::sleep" },
    # With uima-client-http-reqwest: a request sent around HttpClient::send has no log or metrics,
    # and its errors hold the URL.
    { path = "reqwest::RequestBuilder::send", reason = "U-CLIPPY-TOML: use uima_client_http_reqwest::HttpClient::send" },
    { path = "reqwest::Client::execute", reason = "U-CLIPPY-TOML: use uima_client_http_reqwest::HttpClient::send" },
    { path = "reqwest::get", reason = "U-CLIPPY-TOML: use uima_client_http_reqwest::HttpClient::send" },
  ]

  disallowed-types = [
    # A length is measured on tokio's clock, and a time is a Timestamp or a Duration.
    { path = "std::time::Instant", reason = "U-TOKIO-TIME: measure with tokio::time::Instant" },
    { path = "std::time::SystemTime", reason = "U-TIME-TYPES: use jiff::Timestamp for a point in time" },
    { path = "jiff::SignedDuration", reason = "U-TIME-TYPES: use std::time::Duration for a length" },
    { path = "jiff::Span", reason = "U-TIME-TYPES: use std::time::Duration for a length" },
    # With uima-http-axum-api: a body, query or path axum's own extractors would refuse answers the
    # error body.
    { path = "axum::Json", reason = "U-CLIPPY-TOML: use uima_http_axum_api::ApiJson" },
    { path = "axum::extract::Query", reason = "U-CLIPPY-TOML: use uima_http_axum_api::ApiQuery" },
    { path = "axum::extract::Path", reason = "U-CLIPPY-TOML: use uima_http_axum_api::ApiPath" },
  ]
  ```

## Tests

The tests run with [nextest], and the doctests with `cargo test --doc`, which nextest doesn't run,
both with every feature on. They run in the dev shell, not in `nix flake check`, so they can reach
Docker and the project's other tools. A flake check named `test-*` is a test nix runs, and
`just test` builds it with the rest.

### U-MIGRATIONS-LOCK: Lock the migrations

A project's own `migrations/` has a committed `migrations.lock`, and a test checks it with
`uima-migrations-lock`'s `check_migrations_lock`.

- **Level**: must.
- **Why**:
  - A merged migration can't change unnoticed, and two branches can't merge migrations with the same
    number.
- **How to check**: partly automated.
  - Test: `check_migrations_lock` fails when a migration differs from the lock.
  - Review: look for a project's `migrations/` without the lock or its test.
- **Exceptions**: migrations a test reads as data, under `testdata/`.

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
[rust-overlay]: https://github.com/oxalica/rust-overlay
[treefmt]: https://github.com/numtide/treefmt
[treefmt-nix]: https://github.com/numtide/treefmt-nix
