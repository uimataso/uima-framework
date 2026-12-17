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
top of the file. Within either, the order is U-DECL-ORDER's.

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

By default, define a newtype with a `uima-core` macro, `uid!` for an ID, `count!` for a count,
`number!` for an integer within a range, `duration!` for a length of time within a range, `text!`
for a string, and `secret!` for a string that must stay out of logs, such as a password or a token.

- **Level**: should.
- **Why**:
  - The field is private and the only way in is a constructor that checks the rule, so every value
    of the type is valid.
  - The constructor's error is `Invalid<InviteCode>`, whose message names the type and states the
    rule.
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
`SignedDuration` or `Span`. A timestamp plus or minus a `Duration` uses jiff's own operators, and
the `Duration` between two timestamps comes from `TimestampExt`.

- **Level**: must.
- **Why**:
  - One type for each, so a time passes between crates and services without a conversion.
- **How to check**: manual.
  - Review: look for `SystemTime`, another time crate, `SignedDuration`, `Span`, or an integer that
    holds a time.
- **Exceptions**:
  - An integer where a time enters or leaves, such as a database column or a JSON field, or the
    argument of a test helper that builds a `Timestamp`.
  - A length that can be negative, such as how far a test sets a clock back, is a `SignedDuration`.
  - A conversion inside a function, for an API that takes only jiff's types, such as formatting a
    length in `uima-core`.

### U-JIFF-VIA-TIME: jiff comes from `uima-time`

jiff comes from `uima-time`, which re-exports it; a crate never depends on jiff itself.

- **Level**: must.
- **Why**:
  - Every app has the same jiff version as the framework.
- **How to check**: manual.
  - Review: look for `jiff` in a `Cargo.toml`.
- **Exceptions**: `uima-time` itself, and `uima-core`, which `uima-time` depends on.

### U-CLOCK: The current time comes from a `Clock`

The current time comes from a `Clock` in the context, through `HasClock`, never `Timestamp::now()`.

- **Level**: must.
- **Why**:
  - A test controls the time with a `SimulatedClock`.
- **How to check**: manual.
  - Review: look for `Timestamp::now()`.
- **Exceptions**:
  - `SystemClock`, the `Clock` that reads it.
  - A doc example, which shows how to use the item rather than testing it.

### U-TOKIO-TIME: Measure and wait with tokio's clock

Measuring or waiting out a length of time, such as a timeout or a retry delay, always uses tokio's
`Instant` and `sleep`, never a `Clock` or std's.

- **Level**: must.
- **Why**:
  - The wall clock can jump, and tokio's clock can't.
  - A test controls tokio's clock with `#[tokio::test(start_paused = true)]`. std's `Instant`
    doesn't follow it, so a paused test would measure nothing.
- **How to check**: manual.
  - Review: look for a length measured from two `Clock` readings, or for std's `Instant` or
    `thread::sleep`.
- **Exceptions**: a test that has to block the runtime's thread, such as holding up a driver so its
  reply goes unread, uses `std::thread::sleep` on the real clock, which the paused clock can't do.

### U-DURATION-NAME: Name a length for what it is

By default, name a length for what it is, `token_ttl: Duration`, not `token_ttl_secs: u64`, and turn
it into a number of seconds only where it leaves, such as a JSON field or a provider's request.

- **Level**: should.
- **Why**:
  - The type carries the unit, so no code reads seconds as milliseconds.
- **How to check**: manual.
  - Review: look for a name ending in a unit, such as `_secs` or `_ms`.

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
