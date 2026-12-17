# Architecture

How the crates in this repo are laid out and named. These rules hold for the framework's own crates,
not for a service built on them, so their IDs start with `U-FW-`. For how to write each crate's
`Cargo.toml` and code, and how an app depends on them, see the [rules](rules/README.md). Rules here
are written as [Rules](rules/README.md#rules) says.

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
crates the table above gives that role.

- **Level**: must.
- **Why**:
  - A crate's role tells a reader what it can know of without reading its dependencies.
  - Business code stays free of outside technologies, so a port's implementation can be swapped.
- **How to check**: automated.
  - CI: the `test-crate-roles` flake check fails on a crate without a role, or depending on one its
    role doesn't allow.

### U-FW-INSIDE-PURE: An inside crate connects to no outside system

An inside crate connects to no outside system, such as a database or a network service.

- **Level**: must.
- **Why**:
  - Business code that uses it builds and tests without one.
- **How to check**: partly automated.
  - CI: `test-crate-roles` fails on an inside crate depending on an outside technology it lists,
    such as `sqlx` or `reqwest`.
  - Review: look for an inside crate reaching an outside system some other way.

### U-FW-PORT-SPLIT: A port is inside, its implementations are impl crates

A port and its contract are in an inside crate, and each implementation is an impl crate, which
depends on exactly one client and runs the contract as U-CONTRACT-RUN-ALL in
[Testing](rules/testing.md#contract) says. An implementation that needs no library beyond what the
port crate has stays in the port crate, as `SystemClock` does in `time`.

- **Level**: must.
- **Why**:
  - An app picks an implementation by its dependencies, and builds only the one it picks, with only
    its client.
  - A second client for the same system gets impl crates of its own, so an app moves to it one port
    at a time.
- **How to check**: partly automated.
  - CI: `test-crate-roles` fails on an impl crate that doesn't depend on exactly one client.
  - Review: look for an implementation with a library of its own in the port crate, or a port
    outside an inside crate.

### U-FW-PORT-NO-CLIENT: A port knows no client

A port knows no client, and a client implements only the ports for its system's own concepts, such
as `Transaction` in `uima-core` for a database transaction. Every other port's implementation is an
impl crate.

- **Level**: must.
- **Why**:
  - A client stays usable for any purpose, and a port gets a new implementation without the client
    changing.
- **How to check**: manual.
  - Review: look for a port implemented in a client crate, and for a port naming a client's types.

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
  - Review: look for a package name that doesn't follow from its directory, and for a crate at
    another depth, which cargo leaves out of the workspace without a word.
- **Example**: a port `job` is `job/job` (`uima-job`), and its impl on `client/postgres-sqlx` is
  `job/postgres-sqlx` (`uima-job-postgres-sqlx`). A directory doesn't repeat the `uima-` prefix
  (`crates/base/core`, not `crates/base/uima-core`).

## Naming

U-FW-CRATE-NAME picks from these patterns, in order:

- **Built around an edge library: `<purpose>-<library>`.** A crate is built around a library when
  apps call it directly or the crate's public API is made of its types, as with
  `log-tracing-subscriber` (apps set up `tracing-subscriber`) and `http-axum` (apps build axum
  `Router`s). A library that only lends the crate a few types, as utoipa does `http-axum-api`, stays
  out of the name. A replacement library gets its own crate beside the old one, `<purpose>-<new>`.
- **A client: `<system>-<library>`** in `client/`, as `client/postgres-sqlx`.
- **An impl: `<port>-<client>`**, in the port's group with its directory named for the client, as
  `job/postgres-sqlx`. An impl works with only one client, so a second client for the same system
  gets impl crates of its own.
- **Narrower use of another crate: `<base>-<what>`**, appended to the full name of the base.
  `http-axum-api` is the JSON API layer of `http-axum`.
- **A purpose built on another group's crate: `<purpose>-<that crate's directory>`**, in the
  purpose's group. `auth/axum-api` gives the handlers of `http/axum-api` the request's access token.
- **Proc macros: `<name>-macro`**, as U-FW-MACRO-CRATE says.
- **Otherwise a plain name** for what the crate does, also when it is built around a base library or
  its public API hides the library it uses, as `cancel` hides `tokio-util`.

### U-FW-CRATE-NAME: Name a crate by its pattern

A crate's directory follows the first pattern above that fits it.

- **Level**: must.
- **Why**:
  - A reader tells from the name what a crate is built on, and which crates are alternatives.
  - A replacement library beside the old one lets apps on the old one keep getting fixes.
  - Cost: a name is hard to change once apps depend on it, so a wrong pattern stays.
- **How to check**: manual.
  - Review: look at a new crate's name, and for a library in a name that only lends a few types.

### U-FW-MACRO-CRATE: A proc macro crate is `<name>-macro`, and takes `crate = <path>`

A proc macro crate is `<name>-macro`, named for the crate or concept whose items its macros generate
code for. Code it generates names a framework crate as `::uima_<crate>` by default, and takes a
`crate = <path>` attribute, as serde does.

- **Level**: must.
- **Why**:
  - An app that renames the dependency still uses the macros.
- **How to check**: manual.
  - Review: look for a macro generating a `::uima_` path without reading `crate`.
- **Exceptions**: a macro whose code names no framework crate, as `port-macro`'s, needs no `crate`
  attribute.

What the macro crates share, such as reading that attribute, is in `uima-macro-util`, which no app
depends on directly.

## Light and heavy crates

### U-FW-LIGHT: Inside and common wiring crates stay light

Inside crates, and wiring crates every service uses, are light. A light crate pulls in no database
driver, OpenAPI or containers, and depends only on other light crates.

- **Level**: must.
- **Why**:
  - An app that needs no database or OpenAPI doesn't build them, even through another crate.
  - Cost: a heavy part gets a crate of its own.
- **How to check**: partly automated.
  - CI: `test-crate-roles` fails on an inside crate depending on `sqlx`, `utoipa` or
    `testcontainers` directly.
  - Review: look for a heavy dependency in a common wiring crate, and for one reaching a light crate
    through another crate, such as a helper like `uima-migrations-lock`.

## Database tables

A crate that keeps tables in Postgres takes a `Schema` from the app when it builds its store, and
the app runs its migrator there with `Postgres::migrate_in`. In SQLite, which has no schemas, the
app gives a `TablePrefix` instead, and runs the migrator with `Sqlite::migrate_in`. Its migrations
write `{prefix}` in front of every table and index name, which the client replaces. Migrations are
locked as [a service's are](rules/project.md#tests).

### U-FW-TABLE-SCHEMA: Tables go where the app says

A crate's tables are in the schema the app gives it in Postgres, and under the prefix the app gives
it in SQLite.

- **Level**: must.
- **Why**:
  - Two stores of one crate, such as refresh tokens for users and for admins, each have tables of
    their own.
  - In SQLite the tables stay in the app's file, where the app's transaction writes them together
    with its own.
- **How to check**: manual.
  - Review: look for a table name in a migration or query without the schema or `{prefix}`.

### U-FW-MIGRATIONS-TABLE: A crate records its migrations in its own table

A crate's migrator records what it ran in `_uima_<port>_migrations`, such as
`_uima_lock_migrations`.

- **Level**: must.
- **Why**:
  - Two crates can share a schema without their migrations colliding.
- **How to check**: manual.
  - Review: look for a migrations table with another name.

### U-FW-MIGRATIONS-TYPES: Migrations use only built-in types

A crate's migrations use only the database's built-in types.

- **Level**: must.
- **Why**:
  - A built-in type needs nothing installed in the app's database first.
- **How to check**: manual.
  - Review: look for `CREATE TYPE`, `CREATE DOMAIN` or `CREATE EXTENSION` in a migration.

## Transactions

A port's `On` trait lends the port on a connection it borrows, with a blanket impl of the port for
every type that has it. Its impl crate gives a type that holds the settings and no connection, whose
`on(&client)` lends the port, or the store the port is built on, on the client's connection
(`TaskQueueOn`, `RefreshTokenIssuerOn`). The app keeps the settings beside its client in a type
generic over where the client's connection comes from, and implements the `On` trait once for it, so
its context and its transaction both serve the port.

### U-FW-TX-ON: A port that writes with the app's transaction has an `On` trait

A port whose writes go with the app's database transaction, such as a queue's tasks, has a second
trait in its crate, named for the port with `On`.

- **Level**: must.
- **Why**:
  - The forwarding to each of the port's methods is the framework's, so a method added to the port
    changes nothing in the app.
- **How to check**: manual.
  - Review: look for a port whose impl takes the app's connection without an `On` trait.

## Test helpers

### U-FW-TESTING-CRATE: `uima-testing` depends on no framework crate

`uima-testing` holds test helpers any crate can use, and depends on no other `uima-*` crate. A
helper tied to one crate goes behind that crate's `testing` feature, and one tied to no crate but
with a heavy dependency gets a crate of its own, as `uima-migrations-lock` does for sqlx.

- **Level**: must.
- **Why**:
  - Crates use `uima-testing` as a dev-dependency, so a dependency back on one of them would build
    that crate twice, with two copies of its types that don't match.
  - A crate using `uima-testing` doesn't build a heavy dependency it doesn't need.
- **How to check**: partly automated.
  - CI: `test-crate-roles` fails on `uima-testing`, a helper, depending on a crate of another role.
  - Review: look for `uima-testing` depending on another framework helper, or on a heavy library.
