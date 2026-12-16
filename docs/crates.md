# Crates

How the crates in this repo are laid out and named. For how to write each crate's `Cargo.toml`
and code, see the [style guide](style-guide/README.md). Rules here are written as the style guide's
[Rules](style-guide/README.md#rules) says.

## Roles

Every crate has one role, which says what it knows of. A crate is **inside** when business code can
use it without being tied to an outside technology.

A crate names its role in its `Cargo.toml`, under `[package.metadata.uima]`. The `test-crate-roles`
flake check fails when a crate depends on one its role doesn't allow.

| Role   | What it is                                                                        | Depends on                            |
| ------ | --------------------------------------------------------------------------------- | ------------------------------------- |
| inside | domain types, ports and contracts, free of any outside technology                 | inside crates                         |
| client | the connection to one outside system, by a library, whatever it is used for       | inside and wiring crates, its library |
| impl   | one port, implemented with one client                                             | inside crates, that client            |
| wiring | what runs the app and lets the outside use, configure or observe it, as HTTP does | anything but impl crates              |
| helper | a tool for writing code, such as a proc macro or `uima-testing`                   | helpers                               |

Any crate may also depend on helpers, on the base libraries below, and on another library that its
public API keeps hidden, as `cancel` does `tokio-util`.

- **An inside crate connects to no outside system**, such as a database or a network service, so
  it is light.
- **A port and its contract are inside; its implementations are impl crates**, each running the
  contract from the port crate's `testing` feature. An implementation that needs no library beyond
  what the port crate has stays in the port crate, as `SystemClock` does in `time`.
- **A port knows no client, and a client implements only the ports for its system's own
  concepts**, such as `Transaction` in `uima-core` for a database transaction; every other port's
  implementation is an impl crate.

**Base libraries** are the libraries the whole framework commits to, as it does to std: `tokio`,
`serde`, `uuid`, `jiff`, `anyhow`, `tracing` and `metrics`. Any crate may use them in its public
API, and a crate built around one is named for its purpose alone, not `<purpose>-<library>`.
Replacing one is a breaking change across the framework, not a new crate beside the old one. Every
other library is an edge library.

## Directory and package name

Every crate lives two levels deep, under a group:

```sh
crates/
├── base/              # crates whose purpose has no group
│   ├── core/          # uima-core
│   └── time/          # uima-time
├── client/            # clients
│   └── postgres-sqlx/ # uima-client-postgres-sqlx
└── http/              # the crates for one purpose
    └── axum/          # uima-http-axum
```

- A crate goes in the group of its purpose, as a port gets a group named for it, holding the port
  crate and its impl crates, and a client goes in `client/`. `base/` holds the crates whose purpose
  has no group of its own.
- In `base/` the package is `uima-<dir>`. In any other group it is `uima-<group>-<dir>`, or
  `uima-<group>` when the directory has the group's name: a port `job` is `<port>/<port>`
  (`uima-job`), and its impl on `client/postgres-sqlx` is `job/postgres-sqlx`
  (`uima-job-postgres-sqlx`).
- A directory doesn't repeat the `uima-` prefix (`crates/base/core`, not `crates/base/uima-core`).
- `crates/` holds only groups and a group only crates, since `crates/*/*` makes every directory at
  that depth a workspace member.

## Naming

- **Built around an edge library: `<purpose>-<library>`.** A crate is built around a library when
  apps call it directly or the crate's public API is made of its types, as with
  `log-tracing-subscriber` (apps set up `tracing-subscriber`) and `http-axum` (apps build axum
  `Router`s). A library that only lends the crate a few types, as utoipa does `http-axum-api`,
  stays out of the name. A replacement library gets its own crate beside the old one,
  `<purpose>-<new>`, so apps on the old one keep getting fixes.
- **A client: `<system>-<library>`** in `client/`, as `client/postgres-sqlx`.
- **An impl: `<port>-<client>`**, in the port's group with its directory named for the client, as
  `job/postgres-sqlx` (`uima-job-postgres-sqlx`). An impl works with only one client, so a second
  client for the same system gets impl crates of its own.
- **Narrower use of another crate: `<base>-<what>`**, appended to the full name of the base.
  `http-axum-api` is the JSON API layer of `http-axum`.
- **A purpose built on another group's crate: `<purpose>-<that crate's directory>`**, in the
  purpose's group. `auth/axum-api` gives the handlers of `http/axum-api` the request's access token.
- **Proc macros: `<name>-macro`**, named for the crate or concept whose items the macros generate
  code for. Generated code names its crate as `::uima_<crate>` by default and takes a
  `crate = <path>` attribute, as serde does, for an app that renames the dependency. What the
  macro crates share, such as reading that attribute, is in `uima-macro-util`, which no app
  depends on directly.
- **Otherwise a plain name** for what the crate does, also when its public API hides the library
  it uses, as `cancel` hides `tokio-util`.

## Light and heavy crates

Light crates keep an app that needs no database or OpenAPI from building them.

- Inside crates, and wiring crates every service uses, are light, so they must not pull in a
  database driver, OpenAPI, or containers. Put those in their own heavy crate.
- A light crate depends only on other light crates, so nothing heavy comes in indirectly.

## Tables

A crate that keeps tables in Postgres puts them in a schema the app gives it, so two stores of one
crate, such as refresh tokens for users and for admins, each have tables of their own. The app
gives the crate a `Schema` when it builds its store, and runs its migrator there with
`Postgres::migrate_in`.

The migrator records what it ran in `_uima_<port>_migrations`, such as `_uima_lock_migrations`, so
two crates can share a schema. Migrations use only Postgres' built-in types, and are locked as
[a service's are](project-setup.md#tests).

In SQLite, which has no schemas, the app gives a `TablePrefix` instead, and runs its
migrator with `Sqlite::migrate_in`. Its migrations write `{prefix}` in front of every table
and index name, which the client replaces, so the tables all stay in one file, where the app's
transaction can write them together with its own.

## Transactions

A port whose writes go with the app's database transaction, such as a queue's tasks, gets a second
trait in its crate, named for the port with `On`, which lends the port on a connection it borrows,
with a blanket impl of the port for every type that has it. Its impl crate gives a type that holds
the settings and no connection, whose `on(&client)` lends the port, or the store the port is built
on, on the client's connection (`TaskQueueOn`, `RefreshTokenIssuerOn`). The app keeps the settings
beside its client in a type generic over where the client's connection comes from, and implements
the `On` trait once for it, so its context and its transaction both serve the port. The forwarding
to each of the port's methods is the framework's, so a method added to the port changes nothing in
the app.

## Test helpers

`uima-testing` holds test helpers any crate can use, and depends on no other `uima-*` crate:
crates use it as a dev-dependency, so a dependency back on one of them would build that crate
twice with two incompatible copies of its types. Helpers tied to one crate go behind that crate's
`testing` feature instead. A helper tied to no crate but with a heavy dependency gets a crate of
its own, as `uima-migrations-lock` does for sqlx, so that a crate using `uima-testing` doesn't
build that dependency too.

## Depending on the framework

There is no facade crate re-exporting the others. An app lists the `uima-*` crates it uses once,
all at the same `rev`, in its root `[workspace.dependencies]` with its crates using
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
