# Testing

## Where tests live

A module's tests sit in the module, where they can reach its private items.

A crate root's `tests/` holds a proc macro's expansion and compile-error tests, which
U-TESTS-MODULE's Exceptions name. Any other test there departs from U-TESTS-MODULE or
U-TESTS-PARENT, so its file's opening comment says why, as
`crates/log/tracing-subscriber/tests/testing.rs` does.

### U-TESTS-MODULE: Tests live in the module's `tests` submodule

By default, a module's tests live in its `tests` submodule, inline at the end of the file until the
suite is too big, then in `tests.rs`, then in `tests/` with `mod.rs` and a file per topic. Once the
suite is in a file of its own, the module declares `mod tests;` with the other `mod`s at the top of
the file. Its `testing` and `contract` modules grow the same way.

| Layout                                | Module `foo`'s tests             |
| ------------------------------------- | -------------------------------- |
| Inline `mod tests { ... }`            | `mod tests` in `src/foo.rs`      |
| `tests.rs`                            | `src/foo/tests.rs`               |
| `tests/` (`mod.rs` plus `<topic>.rs`) | `src/foo/tests/{mod,<topic>}.rs` |

- **Level**: should.
- **Why**:
  - A small suite stays in the file it tests, so there is one file to read.
  - A file's submodules are listed in one place, so a reader finds `tests` with the rest.
  - Cost: moving a suite to a file as it grows is a change of its own.
- **How to check**: manual.
  - Review: look for tests outside the module they test, a suite, `testing` or `contract` moved to a
    file while still small enough to stay inline, a module's `tests/` with no `mod.rs`, and a
    `mod tests;` below the file's items.
- **Exceptions**:
  - Another kind of test, such as proptest's `props` or a `shadowed` module that only has to
    compile, sits at the end of the file, after an inline `tests`.
  - A proc macro's expansion as an app writes it, and its compile errors, are tested in `tests/` at
    the crate root, since inside the crate the macro can't be used or names the crate as `crate`.
- **Example**:

  ```rust
  // Bad: the suite moved to a file, declared where the inline one was
  pub fn parse(input: &str) -> Result<Config, ParseError> { ... }

  #[cfg(test)]
  mod tests;

  // Good
  #[cfg(test)]
  mod tests;

  pub fn parse(input: &str) -> Result<Config, ParseError> { ... }
  ```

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
  - CI: the `testing-files` flake check fails on a file named `*_test.rs` or `*_tests.rs`, or a line
    of a `.rs` file starting with a `path` attribute or a `cfg_attr` that sets `path`.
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
- **Exceptions**: trybuild's cases and their expected output, which go in `tests/ui/` beside the
  test that runs them.

### U-TEST-ONLY-KEY: Name a test key `test-only-*`

A key or credential in `testdata/` is named `test-only-*`.

- **Level**: must.
- **Why**:
  - It reads as one no service trusts.
- **How to check**: partly automated.
  - CI: the `testing-files` flake check fails on a file in any `testdata/` holding a PEM private key
    whose name doesn't start with `test-only-`.
  - Review: look at the name of a new key or credential file in `testdata/` in another format, such
    as a JWK or a token.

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
  - Lint: clippy's `disallowed-macros`, from `uima-testing`'s `# Clippy` list (U-CLIPPY-TOML),
    rejects `std::assert_eq!` and `std::assert_ne!`.
  - Review: look in tests for `assert!` without `uima_testing::assert` in scope, which the lint
    can't reject since code outside tests checks invariants with it.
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

By default, check that a value matches a pattern with `assert!(let <pattern> = <value>)`, not with a
`match` or `let ... else` whose other arm panics.

- **Level**: should.
- **Why**:
  - On failure it prints the value that didn't match, and its bindings stay usable after it.
- **How to check**: manual.
  - Review: look in tests for a `match` or `let ... else` that only checks one pattern and panics
    otherwise.
- **Example**:

  ```rust
  // Bad
  let Err(VerifyError::Expired) = key.verify::<Access>(token, later) else {
      panic!("expected Expired");
  };

  // Good
  assert!(let Err(VerifyError::Expired) = key.verify::<Access>(token, later));
  ```

### U-GROUP-CASES: Group related cases in one test

Consider checking related cases in one test function named for the behavior, instead of one function
per case.

- **Level**: consider.
- **Why**:
  - The test name states the behavior once, and the cases read as a table of inputs.
  - Cost: a failure names the function, not the case, so each check passes its input as the message.
- **How to check**: manual.
  - Review: suggest it where several test functions differ only in their input.
- **Example**:

  ```rust
  // Bad
  #[test]
  fn new_rejects_an_empty_issuer() {
      check!(OidcIssuer::new("").is_err());
  }

  #[test]
  fn new_rejects_an_issuer_with_a_space() {
      check!(OidcIssuer::new("https://a b").is_err());
  }

  // Good
  #[test]
  fn new_rejects_invalid_input() {
      for invalid in ["", " https://a", "https://a b"] {
          check!(OidcIssuer::new(invalid).is_err(), "{invalid:?}");
      }
  }
  ```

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

Each external service has one harness, in the crate for that service, such as `TestPostgres` in
`uima-client-postgres-sqlx`. A crate that needs several services composes their harnesses into one
of its own, which holds them; its `start()` starts each, and its `isolated()` builds on each one's.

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

### U-HARNESS-START: Set up a harness with `start()` or `new()`

By default, a harness is set up once at the top of a test function with `start()`, which starts a
service that runs for the rest of the test, or with `new()` when nothing runs, such as over fakes.
`start()`, `new()` and `isolated()` each take what most tests need, such as `start(&migrator)`, and
a variant for a rarer setup is the same name with a suffix for what it takes, such as
`isolated_with(&config)`.

- **Level**: should.
- **Why**:
  - Every harness starts the same way, so a test reads the same whichever service it uses.
  - The common call stays short, and a variant is found by the name of the call it varies.
  - One service per test function, not per case, keeps the suite fast.
- **How to check**: manual.
  - Review: look at the names and arguments of a new harness's `start()`, `new()` and `isolated()`
    and of the methods that vary them, and at where tests call them.
- **Example**:

  ```rust
  // Bad
  let postgres = TestPostgres::with_migrations(&MIGRATOR).await;
  let db = postgres.new_db_configured(&config).await;

  // Good
  let postgres = TestPostgres::start(&MIGRATOR).await;
  let db = postgres.isolated_with(&config).await;
  ```

### U-HARNESS-ISOLATED: Setup panics; `isolated()` gives a case its own resource

A harness's `start()`, `new()` and `isolated()` panic on failure. `isolated()` returns a resource of
the case's own, such as a client on a new database, or, when it clears a shared one instead, says so
in its doc.

- **Level**: must.
- **Why**:
  - A panic fails the test at the line that couldn't set up, with no `Result` to unwrap.
  - Cases on their own resource can run at once without seeing each other's data; cases on a cleared
    shared one have to run one after another, which the caller learns only from the doc.
- **How to check**: manual.
  - Review: look at what a new harness's setup methods return, and at the doc of an `isolated()`
    that clears.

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

A port has a `pub mod contract` in the crate that defines it, behind the `testing` feature, whose
`run_all` runs every case in order through `uima_testing::Cases`, each on its own value from
`isolated`. A case takes the port through a `Has<Port>` bound, or takes the port itself when the
port has no `#[has_port]`.

- **Level**: must.
- **Why**:
  - Every implementation, fakes included, behaves the same as far as the port promises.
  - Through `Cases`, a failed case doesn't stop the rest; once all have run, it panics listing each
    failed case with the line that ran it.
  - With `Has<Port>` bounds, adding a port to one case changes only that case.
- **How to check**: manual.
  - Review: look for a new port without a `contract`, or a contract whose cases run some other way.
- **Exceptions**: a port whose every implementation is, or forwards to, one generic over a port with
  a contract, such as `Lock` over `LockProvider`, has no contract of its own; its crate's tests
  cover it.

### U-CONTRACT-RUN-ALL: Every adapter runs every case

Every adapter of a port, fakes included, calls `run_all`, and every case is in `run_all`, or in the
`report_all` it wraps (U-CONTRACT-BREAKS). A case a test calls on its own is `pub(crate)`.

- **Level**: must.
- **Why**:
  - A case left out of `run_all`, or an adapter that doesn't call it, is a promise no one checks.
- **How to check**: partly automated.
  - Lint: a case left out of `run_all` or `report_all` is dead code in the crate's build without its
    tests, even a `pub(crate)` one its tests call, which `just check-lint` rejects.
  - Review: look for an adapter, fakes included, with no test calling `run_all`, and for a `pub`
    case or one under `#[expect(dead_code)]`, which the lint can't see.

### U-CONTRACT-BREAKS: A contract's own tests check each break fails exactly the cases listed for it

A contract its crate tests with broken implementations runs its cases in a `pub(crate) report_all`,
which `run_all` wraps with `assert_all_passed`. The test of each broken implementation checks that
`report_all`'s `failed()` is exactly the cases listed for it, in the order they run. Several ways of
breaking one are the variants of a `Break` enum, whose `fails` lists each one's cases. `Break::ALL`
lists every variant that breaks it but one that carries data, such as one for each registered claim,
which the test makes from that data's own list instead.

- **Level**: must.
- **Why**:
  - A break that fails several cases hides any one of them being emptied when the test checks only
    that the run panicked. With refresh's `rotate_keeps_each_token_at_its_generation` emptied,
    `RotateForgets` still failed the other cases it breaks.
  - A break that fails a case it isn't listed for shows too, so each list says what its break
    catches.
- **How to check**: partly automated.
  - Lint: a variant left out of `Break::ALL` is never constructed, which `just check-lint` rejects,
    as long as checks only match a break against a pattern (`match`, `matches!` or `if let`) and
    never build one. `Report` and its `failed()` are `#[must_use]`, so a `run_all` that drops the
    report, or discards `failed()`, fails the lint too.
  - Review: look for a test of a broken implementation that checks only that `run_all` panicked, or
    a `Break` deriving `PartialEq`.
- **Example**:

  ```rust
  // Bad: still passes with one of the cases `RotateForgets` fails emptied
  let ran = tokio::spawn(contract::run_all(async move || Broken::new(breaks))).await;
  check!(ran.is_err_and(|error| error.is_panic()));

  // Good
  let report = contract::report_all(async move || Broken::new(breaks)).await;
  check!(report.failed() == breaks.fails(), "{breaks:?}: {report}");
  ```

### U-CONTRACT-CAPABILITY: Cases for some adapters go in a capability module

Cases that only some adapters support, such as ones needing real concurrency or foreign keys, always
go in a submodule named for that capability (`contract::concurrency`, `contract::foreign_keys`) with
its own `run_all`. An adapter calls the `run_all` of each capability it has.

- **Level**: must.
- **Why**:
  - An adapter skips only a whole capability it doesn't have, by name, never a single case quietly.
- **How to check**: manual.
  - Review: look for a case in `run_all` that an adapter works around, or a capability an adapter
    has but doesn't run.
- **Example**:

  ```rust
  // Bad: in `contract::run_all`, a case only some adapters pass, made to pass on the others
  async fn concurrent_writes_both_land<R: UserRepo>(repo: R) {
      if std::any::type_name::<R>().contains("Sqlite") {
          return;
      }
      // ...
  }

  // Good: in `contract::concurrency::run_all`
  cases.run(concurrent_writes_both_land).await;

  // and in an adapter with real concurrency
  contract::run_all(async || PostgresUserRepo::new(postgres.isolated().await)).await;
  contract::concurrency::run_all(async || PostgresUserRepo::new(postgres.isolated().await)).await;
  ```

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
