# Conventions

## Declaration order

The example below follows U-DECL-ORDER and U-ASSOC-CONST.

```rust
/// Length of an invite code.
pub const INVITE_CODE_LEN: usize = 8;
/// Characters an invite code is made of, shared by generating and checking a code.
const INVITE_CODE_CHARS: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";

pub struct Invitation {
    code: InviteCode,
    expires_at: Timestamp,
    uses_left: u32,
}

impl Invitation {
    /// How many times one invitation can be redeemed.
    pub const MAX_USES: u32 = 10;
    const VALID_FOR: Duration = Duration::from_secs(7 * 24 * 60 * 60);

    pub fn new(now: Timestamp) -> Self { ... }
    pub fn redeem(&mut self, now: Timestamp) -> Result<(), RedeemError> { ... }
}

#[derive(Debug, thiserror::Error)]
pub enum RedeemError {
    #[error("invitation expired")]
    Expired,
    #[error("invitation used up")]
    UsedUp,
}

// private helpers, declared in the order they're first used above
fn check_not_expired(expires_at: Timestamp, now: Timestamp) -> Result<(), RedeemError> { ... }
fn take_one_use(uses_left: &mut u32) -> Result<(), RedeemError> { ... }
```

### U-DECL-ORDER: Order a file for the reader

By default, order a file top to bottom for the reader, with constants first, then public items
before private ones, and high-level logic before the supporting types and functions it uses.

- **Level**: should.
- **Why**:
  - Rust needs no forward declarations, so the order is free to serve the reader.
  - A private helper declared above the public item that uses it makes the reader hold onto context
    they can't place yet while they look for where it's used.
- **How to check**: manual.
  - Review: look for a private helper above the public item that uses it, or a constant below other
    items.

### U-ASSOC-CONST: A type's constant is an associated constant

By default, a constant that belongs to one type is an associated constant (`Invitation::MAX_USES`),
at the top of its `impl` block; other constants (`INVITE_CODE_LEN`, `INVITE_CODE_CHARS`) go at the
top of the file.

- **Level**: should.
- **Why**:
  - A use names the type it belongs to, and a reader finds a type's constants with the type.
- **How to check**: manual.
  - Review: look for a file-level constant used only with one type.

## Newtypes

The example below defines a newtype as U-NEWTYPE-MACRO says.

```rust
uima_core::text!(
    /// An invitation code of `INVITE_CODE_LEN` characters from `INVITE_CODE_CHARS`.
    pub InviteCode,
    len = INVITE_CODE_LEN..=INVITE_CODE_LEN,
    chars = |c| c.is_ascii() && INVITE_CODE_CHARS.contains(&(c as u8)),
);
```

### U-NEWTYPE: Wrap a primitive with a meaning in a newtype

By default, wrap a primitive in a newtype when the value has a meaning or a rule the primitive
doesn't, such as an ID, a count that can't go negative, or a name with a length limit.

- **Level**: should.
- **Why**:
  - The compiler catches a user ID passed where an invitation ID is expected.
  - A value that exists is a value that was checked, so code that takes an `InviteCode` doesn't
    check again.
  - Cost: a type for each such value, and a conversion where it enters and leaves.
- **How to check**: manual.
  - Review: look for a new field or parameter of a primitive type that holds an ID or has a rule.

### U-NEWTYPE-MACRO: Define a newtype with a `uima-core` macro

By default, define a newtype with one of `uima-core`'s macros, such as `uid!` for an ID or `text!`
for a string; `uima-core`'s docs list the others.

- **Level**: should.
- **Why**:
  - The field is private and the only way in is a constructor that checks the rule, so every value
    of the type is valid.
  - The constructor's error is `Invalid<T>`, whose message names the type and states the rule.
- **How to check**: manual.
  - Review: look for a hand-written struct with one field of a primitive type.

### U-PARSE-AT-EDGE: Convert at the edges

By default, parse a value into its newtype where it enters, such as an HTTP request, a database row
or config, and turn it back into a primitive only where it leaves.

- **Level**: should.
- **Why**:
  - The code in between works only on checked values.
- **How to check**: manual.
  - Review: look for a primitive passed inward from where it entered, or a newtype turned back into
    a primitive before it leaves.

### U-NO-DEREF: A newtype doesn't deref to its primitive

A newtype never implements `Deref` to the primitive it wraps.

- **Level**: must.
- **Why**:
  - `Deref` hands out the primitive at every use, which loses the point of the newtype.
- **How to check**: manual.
  - Review: look for `impl Deref for` on a newtype.

## Time

The example below follows U-TIME-TYPES.

```rust
use std::time::Duration;

use uima_time::TimestampExt as _;
use uima_time::jiff::Timestamp;

fn time_left(now: Timestamp, issued_at: Timestamp, ttl: Duration) -> Duration {
    let expires_at = issued_at + ttl;
    expires_at.saturating_duration_since(now)
}
```

### U-TIME-TYPES: `Timestamp` for a point, `Duration` for a length

A point in time is a `jiff::Timestamp` and a length of time is a `std::time::Duration`, never jiff's
`SignedDuration` or `Span`.

- **Level**: must.
- **Why**:
  - One type for each, so a time passes between crates and services without a conversion.
  - The type carries the unit, so no code reads seconds as milliseconds.
- **How to check**: partly automated.
  - Lint: clippy's `disallowed-types` in `clippy.toml` rejects `SystemTime`, `SignedDuration` and
    `Span`.
  - Review: look for another time crate, an integer that holds a time, a `Span` or `SignedDuration`
    the code never names, such as from `5.seconds()` or `duration_until`, or a `SystemTime` the code
    never names, such as from `Metadata::modified()` or `UNIX_EPOCH`.
- **Exceptions**:
  - An integer where a time enters or leaves, such as a database column or a JSON field, or the
    argument of a test helper, such as `advance(5)` or `set(-3600)`.
  - A length that can be negative, such as how far a test sets a clock back, is a `SignedDuration`.
  - A conversion inside a function, for an API that takes only jiff's types, such as parsing and
    formatting a length in `uima-core`, and the tests that write a length in jiff's formats.
- **Example**:

  ```rust
  // Bad
  struct Session { token_ttl_secs: u64 }

  // Good
  struct Session { token_ttl: Duration }
  ```

### U-JIFF-VIA-TIME: jiff comes from `uima-time`

By default, a crate takes jiff from `uima-time`, which re-exports it, rather than depending on jiff
itself.

- **Level**: should.
- **Why**:
  - A crate keeps no jiff version or features of its own, and moves to a new jiff with the
    framework. An app still on its own `jiff = "1"` after the framework moves to jiff 2 builds two
    jiffs, whose types don't match.
- **How to check**: manual.
  - Review: look for `jiff` in a `Cargo.toml`, and for a comment there saying why.
- **Exceptions**: `uima-time` itself, and `uima-core`, which `uima-time` depends on.

### U-CLOCK: The current time comes from a `Clock`

The current time comes from a `Clock` in the context, through `HasClock`, never `Timestamp::now()`.

- **Level**: must.
- **Why**:
  - A test controls the time with a `SimulatedClock`.
- **How to check**: partly automated.
  - Lint: clippy's `disallowed-methods` in `clippy.toml` rejects `Timestamp::now()`,
    `ZonedDateTime::now()`, and std's `SystemTime::now()` and `SystemTime::elapsed()`. Clippy
    doesn't lint a doc example.
  - Review: look for the current time read another way, such as another time crate's `now`.
- **Exceptions**:
  - `SystemClock`, the `Clock` that reads it, and its tests.
  - A doc example, which shows how to use the item rather than testing it.

### U-TOKIO-TIME: Measure and wait with tokio's clock

Measuring or waiting out a length of time, such as a timeout or a retry delay, always uses tokio's
`Instant` and `sleep`, never a `Clock` or std's.

- **Level**: must.
- **Why**:
  - The wall clock can jump, and tokio's clock can't.
  - A test controls tokio's clock with `#[tokio::test(start_paused = true)]`. std's `Instant`
    doesn't follow it, so a paused test would measure nothing.
- **How to check**: partly automated.
  - Lint: clippy's `disallowed-types` and `disallowed-methods` in `clippy.toml` reject std's
    `Instant` and `thread::sleep`.
  - Review: look for a length measured from two `Clock` readings, or std's clock reached another
    way, such as `into_std()` or a std `*_timeout` wait.
- **Exceptions**: a test that has to block the runtime's thread, such as holding up a driver so its
  reply goes unread, uses `std::thread::sleep` on the real clock, which the paused clock can't do.

### U-CONFIG-DURATION: Parse lengths and time zones in config the same way

By default, a length in config parses with `uima_core::parse_duration` (`30s`, `1h 30m`, `30d`) and
a time zone with `NamedTimeZone`.

- **Level**: should.
- **Why**:
  - Every service's config writes lengths and time zones the same way.
- **How to check**: manual.
  - Review: look at the type and parser of a new length or time zone in a config struct.

## Logging

The example below follows U-TRACING-IMPORT.

```rust
use tracing::{info, warn};

info!(%url, %database, "connected to postgres");
```

### U-TRACING-IMPORT: Call `tracing` macros by name

By default, import the `tracing` macros a file logs with and call them by name.

- **Level**: should.
- **Why**:
  - A log line reads the same in every file, and stays short.
- **How to check**: manual.
  - Review: look for `tracing::info!` and the other macros called by path.

## Lint attributes

### U-EXPECT: Silence a lint with `expect`

By default, silence a lint with `#[expect(lint, reason = "...")]`, not `#[allow(...)]`.

- **Level**: should.
- **Why**:
  - Once the lint no longer fires, `expect` warns, so the attribute doesn't outlive its reason.
- **How to check**: partly automated.
  - Lint: clippy's `allow_attributes`, set in the workspace's `Cargo.toml`, rejects `#[allow(...)]`.
  - Review: look for `#![allow(...)]`, which `allow_attributes` doesn't lint.

## Dependencies

The example below follows U-DEP-BLOCKS and U-DEP-SHARED.

```toml
[features]
# test helpers
testing = ["dep:testcontainers"]

[dependencies]
# local crates
uima-cancel = { workspace = true }
uima-core = { workspace = true }

# workspace dependencies
anyhow = { workspace = true }
tokio = { workspace = true, features = ["time"] }
tower = { workspace = true }
tracing = { workspace = true }

# crate-local dependencies
base64 = "0.22"
thiserror = "2"

# testing-only, behind the `testing` feature
testcontainers = { version = "0.29", optional = true }

[dev-dependencies]
uima-testing = { workspace = true }

[lints]
workspace = true
```

A dependency U-DEP-SHARED doesn't cover can go either way. A workspace dependency keeps its version
in one place, but a major bump then moves every crate at once; a crate-local one lets each crate
bump on its own.

### U-DEP-BLOCKS: Group dependencies in blocks

By default, each dependency table goes in blocks under a comment, in the order local crates,
workspace dependencies, crate-local dependencies, then those behind the `testing` feature, with no
comment needed when it has one kind. The root `[workspace.dependencies]` has local crates, workspace
dependencies, then dev dependencies.

- **Level**: should.
- **Why**:
  - A reader takes in a crate's dependencies by kind at a glance, such as which local crates it
    builds on.
- **How to check**: manual.
  - Review: look for a dependency in the wrong block, or a table that mixes kinds without blocks.

### U-DEP-SHARED: Share a dependency whose types or state cross crates

A dependency that more than one crate takes directly, and whose types pass between them or that
holds global state, is in the root `[workspace.dependencies]`, and each crate takes it with
`workspace = true`.

- **Level**: must.
- **Why**:
  - Cargo builds one version for each semver-compatible range. Two crates on different majors build
    two copies, whose types don't match and whose state, such as `tracing`'s subscriber, is apart.
  - Cost: a major bump of it moves every crate at once.
- **How to check**: manual.
  - Review: look for a crate-local dependency that another crate also takes, whose types appear in a
    `pub` item or that holds global state.
- **Example**:

  ```toml
  # Bad: uima-macro-util takes and returns syn's types, and each crate picks its own syn
  syn = { version = "3", features = ["full"] }

  # Good
  syn = { workspace = true, features = ["full"] }
  ```

### U-RUSTLS: TLS is rustls

A project's TLS is rustls, never OpenSSL.

- **Level**: must.
- **Why**:
  - Neither the build nor the image needs a system library, so building for aarch64 needs nothing
    beyond cargo, and the image holds only the binary and the CA certificates.
  - A TLS fix is a `Cargo.lock` bump, not a nixpkgs update.
  - Every crate shares one TLS stack, with one way to configure certificates.
- **How to check**: manual.
  - Review: look for a package named `openssl`, `openssl-sys` or `native-tls` in `Cargo.lock`.
