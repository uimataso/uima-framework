# Docs

## Rustdoc

A doc comment is the caller's contract, what they need to use the item correctly, most important
first. The example below follows U-DOC-READER, U-DOC-SUMMARY, U-DOC-CONTRACT and U-DOC-SECTIONS.

```rust
impl Invitation {
    /// Uses up one redemption of the invitation.
    ///
    /// # Errors
    ///
    /// Fails with [`RedeemError::Expired`] once the invitation has expired, and with
    /// [`RedeemError::UsedUp`] after [`MAX_USES`](Self::MAX_USES) redemptions.
    pub fn redeem(&mut self, now: Timestamp) -> Result<(), RedeemError> { ... }
}
```

### U-DOC-READER: Write for the caller, not the implementer

By default, write a doc comment for the reader who uses the item, describing what they can observe
in their terms. How the item works inside, such as its private helpers, constants and algorithms,
stays in the code, in a `//` comment where it needs one. Why the item was designed so goes in the
commit message.

- **Level**: should.
- **Why**:
  - The caller learns how to use the item without reading how it is built or how it came to be.
  - The doc doesn't change when the implementation does, so it doesn't go stale, and the
    implementation can change, as Go's `sort.Sort` can switch algorithms because its doc names none.
- **How to check**: manual.
  - Review: look for a doc that names a private item, explains how the code works inside, or says
    why the design is so, often in a clause starting "so" or "since".
- **Example**:

  ```rust
  // Bad: how it works inside, and how far node clocks shift it
  /// How long after a token was traded that it is taken again, within
  /// [`RefreshGrace::MIN`]`..=`[`RefreshGrace::MAX`], none to a minute.
  ///
  /// It runs from the time of the refresh that traded the token to the time of the
  /// next, so it shifts by as much as the clocks of the nodes that refresh drift
  /// apart. A longer one lets a stolen token traded within it go unnoticed.

  // Good
  /// How long after a token was traded that it is taken again, within
  /// [`RefreshGrace::MIN`]`..=`[`RefreshGrace::MAX`], none to a minute.
  ///
  /// A longer one lets a stolen token traded within it go unnoticed.

  // Bad: why it was designed so
  /// A limit above the max is taken as the max, so lowering the max later doesn't
  /// turn a client's request into an error.

  // Good
  /// A limit above the max is taken as the max.
  ```

### U-DOC-SUMMARY: Open with one sentence

By default, a doc comment opens with one sentence of what the item is or does, in the third person
present ("Returns", not "Return"), without repeating the item's name. Many items need nothing more.

- **Level**: should.
- **Why**:
  - rustdoc shows a doc's first paragraph as its summary in the module's item list and in search, so
    it has to stand alone.
  - The third person reads as the item's description, as std's docs do.
  - The name is already beside the summary wherever rustdoc shows it.
- **How to check**: manual.
  - Review: look for a doc whose first sentence doesn't say what the item is or does.
- **Example**:

  ```rust
  // Bad
  /// This function is used when a user wants to redeem an invitation, and it checks
  /// whether the invitation is still valid before it does.
  pub fn redeem(&mut self, now: Timestamp) -> Result<(), RedeemError> { ... }

  // Good
  /// Uses up one redemption of the invitation.
  pub fn redeem(&mut self, now: Timestamp) -> Result<(), RedeemError> { ... }
  ```

### U-DOC-CONTRACT: Add only what the signature can't show

By default, after a blank `///` line, a doc comment adds only what the signature can't show, such as
errors, edge cases, rejected values, and contracts like cancellation, retries or timing.

- **Level**: should.
- **Why**:
  - The caller reads only what they can't already see.
- **How to check**: manual.
  - Review: look for a doc that repeats the signature's types, parameters or return value.
- **Example**:

  ```rust
  // Bad
  /// Uses up one redemption of the invitation.
  ///
  /// Takes the current time `now` and returns a `Result`.

  // Good
  /// Uses up one redemption of the invitation.
  ///
  /// # Errors
  ///
  /// Fails with [`RedeemError::Expired`] once the invitation has expired, and with
  /// [`RedeemError::UsedUp`] after [`MAX_USES`](Self::MAX_USES) redemptions.
  ```

### U-DOC-SECTIONS: Errors, panics and safety get their own sections

By default, a public function that can fail has an `# Errors` section saying when, one that can
panic has a `# Panics` section, and an `unsafe` one has a `# Safety` section with what the caller
must uphold.

- **Level**: should.
- **Why**:
  - A caller finds how an item fails in the same place on every item, as in std's docs.
  - Cost: a function whose failure fits in a sentence still gets a heading for it.
- **How to check**: manual.
  - Tool: clippy's `missing_errors_doc`, `missing_panics_doc` and `missing_safety_doc` find a
    missing section, run by hand until they are turned on.
  - Review: look for a public function returning `Result`, calling something that panics, or marked
    `unsafe`, without its section.
- **Exceptions**: a panic that only a bug in the crate itself can cause, such as an `expect` on an
  invariant the crate keeps.
- **Example**:

  ```rust
  // Bad
  /// Parses a cron expression. Fails with `CronError` on an unknown field.
  pub fn parse(expr: &str) -> Result<Cron, CronError> { ... }

  // Good
  /// Parses a cron expression.
  ///
  /// # Errors
  ///
  /// Fails with [`CronError`] on an unknown field.
  pub fn parse(expr: &str) -> Result<Cron, CronError> { ... }
  ```

### U-DOC-SIGNATURE: Let a long doc question the signature

Consider changing the signature when a doc comment has to explain a lot, such as a parameter's
allowed values, what a `bool` means, or which error comes from where. A newtype, an enum or a
narrower error type can carry it instead.

- **Level**: consider.
- **Why**:
  - The compiler checks what a type carries, and it can't check a doc.
- **How to check**: manual.
  - Review: suggest it where a doc explains a parameter's allowed values or a flag's meaning.
- **Example**:

  ```rust
  // Bad
  /// Lists the users.
  ///
  /// # Errors
  ///
  /// Fails with `ListError::BadLimit` unless `limit` is from 1 to 100.
  pub async fn list(&self, limit: u32) -> Result<Vec<User>, ListError> { ... }

  // Good
  /// Lists the users.
  ///
  /// # Errors
  ///
  /// Fails with [`PortError`] when the store can't be reached.
  pub async fn list(&self, limit: PageLimit) -> Result<Vec<User>, PortError> { ... }
  ```

### U-DOC-PLACE: Put a rule on the item it governs

By default, put each rule on the item it governs, a field's rule on the field and a rule shared by
siblings once on their parent.

- **Level**: should.
- **Why**:
  - A reader finds a rule where they look it up, and finds it once.
- **How to check**: manual.
  - Review: look for a field's rule on its struct, or a rule repeated on each sibling.
- **Example**:

  ```rust
  // Bad
  /// A page of results. `limit` is at most 100.
  pub struct PageRequest {
      pub limit: u32,
  }

  // Good
  /// A page of results.
  pub struct PageRequest {
      /// At most 100.
      pub limit: u32,
  }
  ```

### U-DOC-TERMS: Use precise terms and backticks

By default, use precise terms ("scheduling drift", not "error"), and backtick identifiers and
values.

- **Level**: should.
- **Why**:
  - A precise term says which problem it is, and a backticked name reads as code and is easy to
    search for.
- **How to check**: manual.
  - Review: look for a vague word where a precise one exists, and for an identifier or value without
    backticks.
- **Example**:

  ```rust
  // Bad
  /// # Errors
  ///
  /// Returns an error if the time is off.

  // Good
  /// # Errors
  ///
  /// Fails with [`ScheduleError::Drift`] when the run starts more than `max_drift` late.
  ```

### U-DOC-LINKS: Link the items a doc mentions

By default, link each item a doc mentions with an intra-doc link, such as ``[`SimulatedClock`]``,
but not the item being documented.

- **Level**: should.
- **Why**:
  - The reader can follow a mention to the item, and explore the crate from there without knowing
    its names.
  - rustdoc warns when an intra-doc link doesn't resolve, so a renamed item shows up in `cargo doc`.
- **How to check**: manual.
  - Review: look for an item named in backticks without a link.
- **Example**:

  ```rust
  // Bad
  /// The `Clock` that reads the system's time. Tests use `SimulatedClock` instead.
  pub struct SystemClock;

  // Good
  /// The [`Clock`] that reads the system's time. Tests use [`SimulatedClock`] instead.
  pub struct SystemClock;
  ```

### U-DOC-EXAMPLE: Show a public item's use in a doctest

By default, a public module, type, trait, function and macro has an example that shows its use, or
links one on another item. The example shows why a reader would use the item, not only how to call
it. The example propagates errors with `?`, not `unwrap`.

- **Level**: should.
- **Why**:
  - Examples run as doctests, so they stay correct.
  - A reader copies an example as it is, and `?` is what their code should do.
  - Cost: every public item gets an example to write and keep passing, or a reason at the site when
    it has none.
- **How to check**: manual.
  - Review: look for a new public item without an example or a link to one, and for `unwrap` or
    `expect` in an example.
- **Exceptions**: an item whose use its signature and summary already show, such as a getter.
- **Example**:

  ````rust
  /// Defines a newtype over a string with a length limit.
  ///
  /// ```
  /// uima_core::text!(pub DisplayName, len = 1..=32, chars = |c| !c.is_control());
  ///
  /// let name = DisplayName::new("uima")?;
  /// # Ok::<_, uima_core::Invalid<DisplayName>>(())
  /// ```
  ````

### U-CRATE-DOC: A crate's doc has a sentence, examples and features

By default, a crate's `lib.rs` doc has one short sentence of what the crate is for, enough for a
reader to tell whether it is the crate they need, then `# Examples` with its common use and
`# Features` listing what each feature adds. It adds a section only for what no single item holds,
such as a rule shared by several items or how they fit together. A public module's doc has the same
shape, without `# Features`.

- **Level**: should.
- **Why**:
  - Every crate's front page reads the same way, from what it is for to how to use it.
- **How to check**: manual.
  - Review: look at a new crate's `lib.rs` doc, and at a new feature's line in `# Features`.
- **Exceptions**: a crate an app doesn't use directly, such as a proc macro crate whose macros
  another crate re-exports, keeps to its sentence, which says where to use it from.
- **Example**:

  ````rust
  //! Signed access tokens and rotating refresh tokens.
  //!
  //! # Examples
  //!
  //! ```
  //! // the common use: issue a token, then verify it
  //! ```
  //!
  //! # Features
  //!
  //! - `testing`: `TestAccessTokenKey` and the refresh store's `contract`.
  ````

## Markdown

### U-MD-LINK: State the rule and link the details

By default, a doc under `docs/` states the rule and points at where the details live. It leaves out
what will go out of date soon, what is more specific than the reader needs, and what a file already
holds, and links the `justfile`, `Cargo.toml` or config instead of copying it.

- **Level**: should.
- **Why**:
  - A copy goes stale the first time the file changes, and the doc then disagrees with the code; a
    wrong doc is worse than none.
- **How to check**: manual.
  - Review: look for a copied recipe, dependency list or config block.
- **Example**:

  ```markdown
  <!-- Bad -->

  `just ci` runs `nix flake check`, then `cargo nextest run --profile ci --all-features`, then
  `cargo test --doc --all-features`.

  <!-- Good -->

  CI runs `just ci`; see the [`justfile`](../../justfile) for what it runs.
  ```

### U-MD-ONCE: Say each thing once

By default, say each thing once, in the section it belongs to, and link it from elsewhere. Where
repeating it helps the reader, such as a one-line summary of another section, the copy links the
place that holds it, so a change there finds the copy.

- **Level**: should.
- **Why**:
  - A change is made in one place, so two sections can't disagree.
- **How to check**: manual.
  - Review: look for a sentence that restates another section's.
- **Example**:

  ```markdown
  <!-- Bad: Toolchain repeats Lints' reason -->

  ## Toolchain

  Pin an exact release, so a new release's lints can't break a build that passed.

  ## Lints

  Keep the lints at `warn`, and pin an exact release, so new lints can't break a build.

  <!-- Good -->

  ## Lints

  Keep the lints at `warn`; the toolchain is pinned, as [Toolchain](#toolchain) says.
  ```

### U-MD-NO-LISTS: Don't list what a rule applies to

By default, a rule doesn't list the things it applies to, such as which services use a tool.

- **Level**: should.
- **Why**:
  - The list goes stale as things are added, and the rule holds without it, whatever is added later.
- **How to check**: manual.
  - Review: look for a list of services, crates or files a rule applies to.
- **Example**:

  ```markdown
  <!-- Bad -->

  `uima-auth-postgres-sqlx`, `uima-lock-postgres-sqlx` and `uima-queue-postgres-sqlx` keep their
  tables in a schema the app gives.

  <!-- Good -->

  A crate that keeps tables in Postgres puts them in a schema the app gives.
  ```

### U-MD-REASON: Give the reason, not the history

By default, a doc gives a rule's reason when it helps apply the rule, in its Why or in a clause, and
leaves how the decision was reached to the commit message.

- **Level**: should.
- **Why**:
  - The reason helps a reader apply the rule to a case it doesn't name; the history doesn't.
  - A rules doc is a reference, which describes; the history of a decision is explanation, which
    belongs elsewhere.
- **How to check**: manual.
  - Review: look for a paragraph on what was tried or considered.
- **Example**:

  ```markdown
  <!-- Bad -->

  We first tried `deny`, but it broke code in progress, so after some discussion we moved to `warn`.

  <!-- Good -->

  Keep the lints at `warn`, not `deny`, so code in progress still builds.
  ```

## Text

These rules cover comments, docs, commit messages and PR descriptions. Unicode is fine where it
means something, such as a name, a math symbol or a diagram, but not as decoration; each rule's
Exceptions say where its own characters are fine.

### U-NO-EMOJI: No emoji

Never use emoji in text.

- **Level**: must.
- **Why**:
  - Emoji are decoration, and add no meaning.
- **How to check**: partly automated.
  - CI (this repo only): the `test-text-chars` flake check fails on an emoji in a Markdown file
    outside code, or in a comment line of code or of another file commented with `#`, such as the
    `justfile`, outside backticks.
  - Review: look for emoji in a trailing or block comment, in a file the check doesn't read, in
    backticks or a code block unless it's a value the code handles, and in a change's commit message
    and PR description.
- **Exceptions**: a value the code handles, such as test data.
- **Example**:

  ```text
  Bad:  ✅ Tests pass 🎉
  Good: Tests pass.
  ```

### U-NO-DASH: No em or en dashes

Never use em or en dashes in text, or `--` in a sentence.

- **Level**: must.
- **Why**:
  - A comma, semicolon or parentheses reads better.
- **How to check**: partly automated.
  - CI (this repo only): the `test-text-chars` flake check fails on `—` or `–` in a Markdown file
    outside code, or in a comment line of code or of another file commented with `#`, such as the
    `justfile`, outside backticks.
  - Review: look for `--` in a sentence, and for `—` or `–` in a trailing or block comment, in a
    file the check doesn't read, in backticks or a code block unless it's a value the code handles,
    and in a change's commit message and PR description, and for Chinese text outside a `*.zh-TW.md`
    file, which the check flags.
- **Exceptions**: `--` in code, such as a command's flag, and Chinese text, such as a `*.zh-TW.md`
  file, which uses `——`, `……` and `“”` as its own punctuation.
- **Example**:

  ```text
  Bad:  The cache is cleared on deploy — not on restart.
  Good: The cache is cleared on deploy, not on restart.
  ```

### U-NO-COLON-JOIN: Join a sentence's parts without a colon

By default, join a sentence's parts with a comma or start a new sentence, rather than a colon.

- **Level**: should.
- **Why**:
  - A colon in the middle of a sentence makes the reader guess how its parts relate; two sentences,
    or a comma, say it more directly.
- **How to check**: manual.
  - Review: look for a colon inside a sentence.
- **Exceptions**: a colon after a label, or at the end of a line with a list below.
- **Example**:

  ```text
  Bad:  The lease was lost: the driver ran late.
  Good: The lease was lost, because the driver ran late.
  ```

### U-NO-FILLER: Cut filler words

Consider cutting words that add no meaning, such as "simply", "just", "easy", "obviously" and
"please note".

- **Level**: consider.
- **Why**:
  - The sentence says the same without them, and "easy" tells a reader who finds it hard that they
    are at fault.
- **How to check**: manual.
  - Review: suggest cutting them.
- **Example**:

  ```text
  Bad:  Please note that you can simply call `start()`.
  Good: Call `start()`.
  ```

### U-ASCII-PUNCT: Straight quotes and three dots

Always use straight quotes and `...`, never curly quotes or the ellipsis character.

- **Level**: must.
- **Why**:
  - Code needs straight quotes, and tools that turn them curly often get it wrong.
  - In review it's hard to see whether a mark is straight or curly.
- **How to check**: partly automated.
  - CI (this repo only): the `test-text-chars` flake check fails on `‘`, `’`, `“`, `”` or `…` in a
    Markdown file outside code, or in a comment line of code or of another file commented with `#`,
    such as the `justfile`, outside backticks.
  - Review: look for them in a trailing or block comment, in a file the check doesn't read, in
    backticks or a code block unless it's a value the code handles, and in a change's commit message
    and PR description, and for Chinese text outside a `*.zh-TW.md` file, which the check flags.
- **Exceptions**: a value the code handles, such as the `…` a truncated text ends with, and Chinese
  text, such as a `*.zh-TW.md` file, which uses `——`, `……` and `“”` as its own punctuation.
- **Example**:

  ```text
  Bad:  The “default” filter applies…
  Good: The "default" filter applies...
  ```
