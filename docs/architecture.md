# Architecture

How the crates in this repo are laid out and named. These rules hold for the framework's own crates,
not for a service built on them, so their IDs start with `U-FW-`. For how to write each crate's
`Cargo.toml` and code, and how an app depends on them, see the [rules](rules/README.md), whose
format the rules here follow.

## Roles

Every crate has one role, which says what it knows of. A crate is **inside** when business code can
use it without being tied to an outside technology.

| Role   | What it is                                                                        | Depends on                            |
| ------ | --------------------------------------------------------------------------------- | ------------------------------------- |
| inside | domain types, ports and contracts, free of any outside technology                 | inside crates                         |
| client | the connection to one outside system, by a library, whatever it is used for       | inside and wiring crates, its library |
| impl   | one port, implemented with one client                                             | inside crates, that client            |
| wiring | what runs the app and lets the outside use, configure or observe it, as HTTP does | anything but impl crates              |
| helper | a tool for writing code, such as a proc macro or `uima-testing`                   | helpers                               |

Any crate may also depend on helpers, on the base libraries below, and on another library that its
public API keeps hidden, as `cancel` does `tokio-util`.

**Base libraries** are the libraries the whole framework commits to, as it does to std: `tokio`,
`serde`, `uuid`, `jiff`, `anyhow`, `tracing` and `metrics`. Any crate may use them in its public
API. Replacing one is a breaking change across the framework, not a new crate beside the old one.
Every other library is an edge library.

### U-FW-ROLE: A crate depends only on what its role allows

A crate names its role in its `Cargo.toml`, under `[package.metadata.uima]`, and depends only on the
crates the table above gives that role. An inside crate connects to no outside system, such as a
database or a network service.

- **Level**: must.
- **Why**:
  - A crate's role tells a reader what it can know of without reading its dependencies.
  - Business code that uses an inside crate builds and tests without an outside system.
- **How to check**: partly automated.
  - CI: the `test-crate-roles` flake check fails on a crate without a role, depending on one its
    role doesn't allow, or, when inside, depending on an outside technology it lists, such as
    `sqlx`.
  - Review: look for an inside crate reaching an outside system some other way.

### U-FW-PORT-SPLIT: A port is inside, its implementations that use a client are impl crates

A port and its contract are in an inside crate, and each implementation that uses a client is an
impl crate, which depends on exactly one client. An implementation that uses no client, such as
`SystemClock` and `Hs256AccessTokenKey`, stays in the port crate, and a client implements only the
ports for its own system's concepts, such as `Transaction` for a database transaction.

- **Level**: must.
- **Why**:
  - An app picks an implementation by its dependencies, and builds only the one it picks, with only
    its client.
  - A second client for the same system gets impl crates of its own, so an app moves to it one port
    at a time.
  - A client stays usable for any purpose, and a port gets a new implementation without the client
    changing.
- **How to check**: partly automated.
  - CI: `test-crate-roles` fails on an impl crate that doesn't depend on exactly one client.
  - Review: look for a port outside an inside crate, an implementation in the port crate that uses a
    client, and a client implementing a port for a concept of another system.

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

A port gets a group named for it, holding the port crate and its impl crates. A client goes in
`client/`. `base/` holds the crates whose purpose has no group of its own.

### U-FW-CRATE-DIR: A crate is `crates/<group>/<dir>`, named for both

A crate is in `crates/<group>/<dir>`, in the group of its purpose. Its package is `uima-<dir>` in
`base/`, and `uima-<group>-<dir>` in any other group, or `uima-<group>` when the directory has the
group's name.

- **Level**: must.
- **Why**:
  - A crate's name says where it is, and its directory says what it is called.
  - `crates/*/*` makes every directory at that depth a workspace member, so `crates/` holds only
    groups and a group only crates.
- **How to check**: partly automated.
  - Compiler: cargo fails on a directory at `crates/*/*` that has no `Cargo.toml`.
  - CI (this repo only): the `test-crate-dirs` flake check fails on a `Cargo.toml` in `crates/` at
    another depth, which cargo leaves out of the workspace without a word, or a package name that
    doesn't follow from its directory.
  - Review: look for a crate in a group other than its purpose's.
- **Example**: a port `job` is `job/job` (`uima-job`), and its impl on `client/postgres-sqlx` is
  `job/postgres-sqlx` (`uima-job-postgres-sqlx`). A directory doesn't repeat the `uima-` prefix
  (`crates/base/core`, not `crates/base/uima-core`).

## Naming

U-FW-CRATE-NAME picks from these patterns for a package name after `uima-`, in order:

- **A client: `client-<system>-<library>`**, in `client/`, as `client-postgres-sqlx`.
- **An impl: `<port>-<client's directory>`**, in the port's group with its directory named for the
  client, as `job-postgres-sqlx`. An impl works with only one client, so a second client for the
  same system gets impl crates of its own.
- **Narrower use of another crate: `<base>-<what>`**, appended to the full name of the base.
  `http-axum-api` is the JSON API layer of `http-axum`.
- **A purpose built on another group's crate: `<purpose>-<that crate's directory>`**, in the
  purpose's group. `auth/axum-api` gives the handlers of `http/axum-api` the request's access token.
- **Built around an edge library: `<purpose>-<library>`.** A crate is built around a library when
  apps call it directly or the crate's public API is made of its types, as with
  `log-tracing-subscriber` (apps set up `tracing-subscriber`) and `http-axum` (apps build axum
  `Router`s). A library that only lends the crate a few types, as utoipa does `http-api`, stays out
  of the name. A replacement library gets its own crate beside the old one, `<purpose>-<new>`.
- **Proc macros: `<name>-macro`**, named for the crate or concept whose items its macros generate
  code for, as `port-macro` for ports.
- **Otherwise a plain name** for what the crate does, as `queue` and `time`, also when it is built
  around a base library or its public API hides the library it uses, as `cancel` hides `tokio-util`.

### U-FW-CRATE-NAME: Name a crate by its pattern

A crate's package name, after `uima-`, follows the first pattern above that fits it, and
U-FW-CRATE-DIR turns it into the directory.

- **Level**: must.
- **Why**:
  - A reader tells from the name what a crate is built on, and which crates are alternatives.
  - A replacement library beside the old one lets apps on the old one keep getting fixes.
  - Cost: a name is hard to change once apps depend on it, so a wrong pattern stays.
- **How to check**: manual.
  - Review: look at a new crate's name, and for a library in a name that only lends a few types.

### U-FW-MACRO-PATH: Generated code takes `crate = <path>`

Code a proc macro generates names a framework crate by the path its `crate = <path>` attribute
gives, as serde does, and as `::uima_<crate>` without one.

- **Level**: must.
- **Why**:
  - An app that renames the dependency still uses the macros.
- **How to check**: partly automated.
  - Test: a macro crate's expansion tests, where it has them, expand with `crate = <path>` and fail
    on its own `uima_` path.
  - Test: the macros' tests derive through an alias (`use ... as` or `extern crate ... as`) with
    `crate = <path>`. They catch only a macro that refuses the attribute, since the test's crate can
    still name the `uima_` path.
  - Review: look for a new macro, or a new path in a macro's code, that no expansion test covers.

What the macro crates share, such as reading that attribute, is in `uima-macro-util`, which no app
depends on directly.

## Light and heavy crates

### U-FW-LIGHT: A crate is light unless its purpose is heavy

A crate is heavy when its purpose is a database, an HTTP API with its OpenAPI schema, or containers,
and says so with `heavy = true` under `[package.metadata.uima]`. Every other crate is light, and
pulls in none of them, through a library or a heavy crate.

- **Level**: must.
- **Why**:
  - An app that needs no database, OpenAPI or containers doesn't build them, even through another
    crate.
  - The JSON API's crates are heavy, as the apps that serve one also publish its schema, so an
    `openapi` feature would be on in every app that uses them.
  - Cost: a heavy part gets a crate of its own.
- **How to check**: partly automated.
  - CI: `test-crate-roles` fails on a light crate that depends on a library `nix/crate-roles.nix`
    lists as heavy, or on a crate marked heavy, and on a crate marked heavy that depends on neither.
  - Review: look for a crate marked heavy only to let a heavy dependency in, when its purpose isn't
    heavy.

## Database tables

A crate that keeps tables in Postgres takes a `Schema` from the app when it builds its store, and
the app runs its migrator there with `Postgres::migrate_in`. In SQLite, which has no schemas, the
app gives a `TablePrefix` instead, and runs the migrator with `Sqlite::migrate_in`. Its migrations
write `{prefix}` in front of every table and index name, which the client replaces. Migrations are
locked, as U-MIGRATIONS-LOCK says.

### U-FW-TABLE-SCHEMA: Tables go where the app says

A crate's tables are in the schema the app gives it in Postgres, and under the prefix the app gives
it in SQLite.

- **Level**: must.
- **Why**:
  - Two stores of one crate, such as refresh tokens for users and for admins, each have tables of
    their own.
  - In SQLite the tables stay in the app's file, where the app's transaction writes them together
    with its own.
- **How to check**: partly automated.
  - Test: `Sqlite::migrate_in` refuses a migration without `{prefix}`, so a crate's SQLite tests,
    which migrate, fail on one.
  - Review: look for a Postgres query naming a table without the schema, a Postgres migration naming
    a schema, which `migrate_in` sets for it, and a SQLite query, or a table or index in a SQLite
    migration, without `{prefix}`.

### U-FW-MIGRATIONS-TABLE: A crate records its migrations in its own table

A crate's migrator records what it ran in `_uima_<group>_migrations`, such as
`_uima_lock_migrations`.

- **Level**: must.
- **Why**:
  - Two crates can share a schema without their migrations colliding.
- **How to check**: partly automated.
  - CI (this repo only): the `test-migrations-tables` flake check fails on a
    `dangerous_set_table_name("...")` in `crates/<group>/` naming a table other than
    `_uima_<group>_migrations`.
  - Review: look for a migrator that keeps sqlx's `_sqlx_migrations`, names its table other than
    with a literal, or splits `dangerous_set_table_name(` and its literal across lines.

## Transactions

This design is still settling, so it isn't a rule yet.

A port whose writes go with the app's database transaction, such as a queue's tasks, has a second
trait named for the port with `On` (`TaskQueueOn`, `RefreshTokenIssuerOn`). It lends the port on a
connection it borrows, and a blanket impl makes every type with it a port too.

- The impl crate gives a type that holds the settings but no connection. Its `on(&client)` lends the
  port, or the store the port is built on, on the client's connection.
- The app keeps those settings beside its client, and implements the `On` trait once. Its context
  and its transaction then both serve the port.
- The framework forwards each of the port's methods, so a method added to the port changes nothing
  in the app.

## Test helpers

`uima-testing` holds test helpers any crate can use. A helper tied to one crate goes behind that
crate's `testing` feature. One tied to no crate but with a heavy dependency gets a crate of its own,
as `uima-migrations-lock` does for sqlx, so a crate using `uima-testing` doesn't build it.

### U-FW-TESTING: `uima-testing` depends on no other `uima-*` crate

Its dependencies and build-dependencies name no crate of this repo. Its dev-dependencies may.

- **Level**: must.
- **Why**:
  - Crates take `uima-testing` as a dev-dependency, and a dependency back on one would build that
    crate twice, with types that don't match.
- **How to check**: partly automated.
  - CI: `test-crate-roles` fails on `uima-testing` depending on a crate of this repo that its role
    allows, through its dependencies or build-dependencies; U-FW-ROLE fails on one its role doesn't
    allow.
  - Review: look for a dependency renamed in the workspace's `Cargo.toml`, which the check doesn't
    see.
