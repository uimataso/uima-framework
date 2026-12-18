# Testing

## Where tests live

### U-TESTS-MODULE: Tests live in the module's `tests` submodule

By default, a module's tests live in its `tests` submodule, inline at first, moved to a file only as
the suite grows. `testing` and `contract` grow the same way.

| Layout                                | Use when                                                           | Example for module `foo`           |
| ------------------------------------- | ------------------------------------------------------------------ | ---------------------------------- |
| Inline `mod tests { ... }`            | Default: the suite is small enough to sit at the end of the file   | `mod tests` in `src/foo.rs`        |
| `tests.rs`                            | One module's suite is too big to stay inline                       | `src/foo/tests.rs`                 |
| `tests/` (`mod.rs` plus `<topic>.rs`) | One module's tests need splitting into several files by topic      | `src/foo/tests/{mod,<topic>}.rs`   |
| `testing`                             | Not tests: shared test helpers and doubles                         | `mod testing` in `src/foo.rs`      |
| `contract`                            | Not tests: a port's test suite that every adapter runs             | `pub mod contract` in `src/foo.rs` |
| `tests/` at the crate root            | Only for code a crate can't test from inside, such as a proc macro | n/a                                |
| `testdata/` at the crate root         | Not code: files a test reads, such as migrations, keys or media    | `testdata/migrations/`             |

- **Level**: should.
- **Why**:
  - A module's tests sit next to it and can reach its private items.
  - A small suite stays in the file it tests, so there is one file to read.
- **How to check**: manual.
  - Review: look for tests outside the module they test, for a suite split into a file while still
    small enough to stay inline, and for a `tests/` with no `mod.rs`.
- **Exceptions**:
  - Code a crate can't test from inside, such as a proc macro, is tested in `tests/` at the crate
    root.
  - Another kind of test, such as proptest's `props` or a `shadowed` module that only has to
    compile, sits beside `tests` at the end of the file.

### U-TESTS-DECL: Declare `mod tests;` with the other modules

A `#[cfg(test)] mod tests;` declaration sits at the top of the file with the other `mod`
declarations, never at the end where the inline suite was.

- **Level**: must.
- **Why**:
  - A file's submodules are listed in one place at the top, so a reader finds `tests` with the rest.
- **How to check**: manual.
  - Review: when a suite moves to a file, look at where its `mod tests;` is.

### U-TESTS-PARENT: Tests that span modules go in their common parent

By default, tests that span several modules go in the `tests` of their closest common parent, such
as the crate root's `src/tests.rs` or `src/tests/<topic>.rs`. Name `<topic>` after the behavior or
scenario, not after a submodule.

- **Level**: should.
- **Why**:
  - The parent is the narrowest module that can reach every part the test uses.
  - A topic named after a submodule reads as that submodule's tests, which live in the submodule.
- **How to check**: manual.
  - Review: look for a test in one module's `tests` that mostly drives another module.

### U-NO-TEST-PATH: No topic test files beside the code, no `#[path]`

Never place tests in sibling files named by topic (`<topic>_test.rs`) or with `#[path]`.

- **Level**: must.
- **Why**:
  - Tests are found only through a module's `tests`, so a reader never searches for them.
- **How to check**: partly automated.
  - CI (this repo only): the `test-test-files` flake check fails on a file named `*_test.rs` or
    `*_tests.rs`, or a line in `crates/` starting with a `path` attribute or a `cfg_attr` that sets
    `path`.
  - Review: look for a new file of tests named for a topic some other way, and for a `path`
    attribute that doesn't start its line or a `cfg_attr` split across lines.

### U-TESTING-GATE: Gate `testing` by who uses it

A `testing` module other crates use is behind the `testing` feature; one used only by its own crate
is behind `cfg(test)`.

- **Level**: must.
- **Why**:
  - A crate's helpers stay out of what an app builds, unless the app asks for them.
- **How to check**: partly automated.
  - Compiler: another crate can't see a `testing` behind `cfg(test)`, so using it fails to build.
  - Review: look for a `testing` behind the feature that no other crate uses.

### U-TESTDATA: Files a test reads go in `testdata/`

By default, a file a test reads, such as a migration, a key or media, goes in `testdata/` at the
crate root.

- **Level**: should.
- **Why**:
  - A crate's test files are found in one place, apart from its code.
- **How to check**: manual.
  - Review: look at where a new `include_str!`, `include_bytes!` or file path in a test points.

### U-TEST-ONLY-KEY: Name a test key `test-only-*`

A key or credential in `testdata/` is named `test-only-*`.

- **Level**: must.
- **Why**:
  - It reads as one no service trusts.
- **How to check**: partly automated.
  - CI (this repo only): the `test-test-files` flake check fails on a file in a crate's `testdata/`
    holding a PEM private key whose name doesn't start with `test-only-`.
  - Review: look at the name of a new key or credential file in `testdata/` in another format, such
    as a JWK or a token, and of a new key in a `testdata/` elsewhere.

## Assertions

### U-CHECK: Assert with `uima_testing::check!`

Tests assert with `uima_testing::check!` and `uima_testing::assert!`, never `std::assert!`,
`std::assert_eq!` or `std::assert_ne!`.

- **Level**: must.
- **Why**:
  - On failure they print each side's expression and value, so a failed test says what differed
    without a rerun.
  - `check!` keeps the test running, so it reports every failed check.
  - Cost: code after a failed `check!` still runs, so use `assert!` where the lines after it depend
    on it holding.
- **How to check**: partly automated.
  - Lint: clippy's `disallowed-macros` in `clippy.toml` rejects `std::assert_eq!` and
    `std::assert_ne!`.
  - Review: `std::assert!` stays allowed because code outside tests checks invariants with it, so
    look in `tests` modules for `assert!` without `use uima_testing::assert` in scope.
- **Exceptions**: a doc example asserts with std's macros, which every reader knows, since it shows
  how to use the item rather than testing it.
- **Example**:

  ```rust
  // Bad
  assert_eq!(user.name(), "ada");

  // Good
  check!(user.name() == "ada");
  ```

### U-ASSERT-LET: Match a pattern with `assert!(let ...)`

Check that a value matches a pattern with `assert!(let <pattern> = <value>)` by default, not with a
`match` or `let ... else` that panics.

- **Level**: should.
- **Why**:
  - On failure it prints the value that didn't match, and its bindings stay usable after it.
- **How to check**: manual.
  - Review: look in tests for a `match` or `let ... else` whose other arm panics.
- **Example**:

  ```rust
  // Bad
  let Err(VerifyError::Expired) = error else { panic!("expected Expired") };

  // Good
  assert!(let Err(VerifyError::Expired) = error);
  ```

### U-GROUP-CASES: Group related cases in one test

Consider checking related cases in one test function named for the behavior, such as
`new_rejects_invalid_input` checking several inputs in a row, instead of one function per case.

- **Level**: consider.
- **Why**:
  - The test name states the behavior once, and the cases read as a table of inputs.
- **How to check**: manual.
  - Review: suggest it where several test functions differ only in their input.

## Test harness

A harness sets up the systems the code under test connects to, such as a database in a container or
an HTTP server, and gives the test what reaches them, such as a client or a URL. It lives in a
`testing` module.

```rust
#[tokio::test]
async fn saves_and_finds_a_user() {
    let postgres = TestPostgres::start(&MIGRATOR).await;

    let repo = PostgresUserRepo::new(postgres.isolated().await);
    // ...
}
```

### U-TESTCONTAINERS: A test starts the services it needs

A test that needs a service running as its own process, such as Postgres, starts it with
[testcontainers](https://github.com/testcontainers/testcontainers-rs) through its harness.

- **Level**: must.
- **Why**:
  - A test runs the same on every machine and in CI, with nothing to start by hand.
  - Cost: the tests need Docker, and each run waits for the containers to start.
- **How to check**: manual.
  - Review: look for a test reading a service's address from the environment, or a service in a
    compose file the tests need.

### U-HARNESS-ONE: One harness per external service

Each external service has one harness, in the crate for that service (e.g. `TestPostgres` in
`uima-client-postgres-sqlx`). A crate that needs several composes them into its own harness, which
holds the harnesses it starts; its `start()` starts theirs, and its `isolated()` builds on theirs.

- **Level**: must.
- **Why**:
  - How to run a service in a test is written once, and every crate testing against it gets its
    fixes.
- **How to check**: manual.
  - Review: look for a new harness that starts a service another crate's harness already starts.

### U-HARNESS-NAME: Name a harness `Test<Service>` or `Test<Role>`

Name a harness `Test<Service>` for one external service (`TestPostgres`, `TestS3`) and `Test<Role>`
for a composed one (`TestServices`, `TestApp`), never `<Service>TestContext` or
`<Service>Container`.

- **Level**: must.
- **Why**:
  - A harness is found by one name pattern across every crate and service.
- **How to check**: manual.
  - Review: look at the name of a new harness.

### U-HARNESS-START: Start a harness with `start()` or `new()`

By default, a harness is set up with `start()`, which starts a service that runs for the rest of the
test and panics on failure, or with `new()` when nothing runs, e.g. over fakes or in-memory
implementations. Call it at the top of the test function and share it between that function's cases.

- **Level**: should.
- **Why**:
  - Every harness starts the same way, so a test reads the same whichever service it uses.
  - A panic fails the test at the line that couldn't set up, with no `Result` to unwrap.
  - One service per test function, not per case, keeps the suite fast.
- **How to check**: manual.
  - Review: look at a new harness's constructors and at where tests call them.

### U-HARNESS-VARIANT: Name a variant after the call it varies

By default, `start()`, `new()` and `isolated()` take what most tests need as arguments, e.g.
`start(&migrator)`, and a variant for a rarer setup is the same name with a suffix for what it
takes, e.g. `isolated_with(&config)`.

- **Level**: should.
- **Why**:
  - The common call stays short, and a variant is found by the name of the call it varies.
- **How to check**: manual.
  - Review: look at the name of a new harness method that sets up what `start()`, `new()` or
    `isolated()` does.

### U-HARNESS-ISOLATED: `isolated()` gives a case its own resource

`isolated()`, when cases need their own resource, returns one, e.g. a client on a new database, and
panics on failure like `start()`. If it clears a shared resource instead of creating a new one, its
doc says so.

- **Level**: must.
- **Why**:
  - Cases on their own resource can run at once without seeing each other's data.
  - Cases on a cleared shared resource must run one after another, which the caller can only learn
    from the doc.
- **How to check**: manual.
  - Review: look at what a new `isolated()` returns, and at its doc when it clears.

### U-HARNESS-PRIVATE: A harness's fields are private

A harness's fields are always private; it exposes what tests need through methods such as `client()`
and `url()`.

- **Level**: must.
- **Why**:
  - The harness can change how it runs the service without changing the tests.
- **How to check**: manual.
  - Review: look for `pub` fields on a harness.

## Contract

A port's `contract` is the test suite every implementation of the port must pass.

```rust
// in the crate that defines the port
pub mod contract {
    pub async fn run_all<C>(isolated: impl AsyncFn() -> C)
    where
        C: HasTransaction<Tx: HasUserRepo> + HasUserRepo,
    {
        let mut cases = Cases::new(&isolated);
        cases.run(create_then_get_roundtrips).await;
        // ...
    }

    async fn create_then_get_roundtrips<C: HasUserRepo>(ctx: &C) { /* ... */ }
}

// in an adapter crate
#[tokio::test]
async fn contract() {
    let postgres = TestPostgres::start(&MIGRATOR).await;
    contract::run_all(async || PostgresUserRepo::new(postgres.isolated().await)).await;
}
```

### U-CONTRACT: A port has a `contract` with `run_all`

A port's contract is a `pub mod contract` in the crate that defines the port, behind the `testing`
feature. It exposes `run_all`, which runs every case in order, each on its own value from
`isolated`, through `uima_testing::Cases`. Cases take `ctx: &C` with `Has<Port>` bounds; a port
without `#[has_port]` has no `Has<Port>`, so its cases take the port directly.

- **Level**: must.
- **Why**:
  - Every implementation, fakes included, behaves the same as far as the port promises.
  - Through `Cases`, a failed case doesn't stop the rest; once all have run, it panics listing each
    failed case with the line in `run_all` that ran it.
  - With `Has<Port>` bounds, adding a port to one case changes only that case.
- **How to check**: manual.
  - Review: look for a new port without a `contract`, or a contract whose cases run some other way.

### U-CONTRACT-RUN-ALL: Every adapter runs every case

Every adapter of a port, fakes included, calls `run_all`, and every case is in `run_all`. A case the
crate's own tests call directly is `pub(crate)`.

- **Level**: must.
- **Why**:
  - A case left out of `run_all`, or an adapter that doesn't call it, is a promise no one checks.
- **How to check**: partly automated.
  - Lint: cases are private, so one left out of `run_all` is dead code, which `just check-lint`
    rejects.
  - Review: look for an adapter, fakes included, with no test calling `run_all`.

### U-CONTRACT-CAPABILITY: Cases for some adapters go in a capability module

Cases that only some adapters support, e.g. ones needing real concurrency or foreign keys, always go
in a submodule named for that capability (`contract::concurrency`, `contract::foreign_keys`) with
its own `run_all`. An adapter calls the `run_all` of each capability it has.

- **Level**: must.
- **Why**:
  - An adapter skips only a whole capability it doesn't have, by name, never a single case quietly.
- **How to check**: manual.
  - Review: look for a case in `run_all` that an adapter works around, or a capability an adapter
    has but doesn't run.

## Running tests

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

[nextest]: https://nexte.st
