# Docs

## Rustdoc

A doc comment is the caller's contract, what they need to use the item correctly, most important
first. The example below follows U-DOC-SUMMARY, U-DOC-CONTRACT and U-DOC-SECTIONS.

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

### U-DOC-SUMMARY: Open with one sentence

By default, a doc comment opens with one sentence of what the item is or does, alone in its
paragraph, in the third person present ("Returns", not "Return"), without repeating the item's name.
Many items need nothing more. A note on a test, a test module, a test crate in a crate root's
`tests/`, or a function that only has to compile goes in a `//` comment instead, since rustdoc shows
none of them, and says only what the name doesn't, such as why. A `compile_fail` doctest stays in a
`///` doc, since rustdoc runs one only from a doc comment.

- **Level**: should.
- **Why**:
  - rustdoc shows a doc's first paragraph as its summary in the module's item list and in search, so
    it has to stand alone.
  - The third person reads as the item's description, as std's docs do.
  - The name is already beside the summary wherever rustdoc shows it.
- **How to check**: partly automated.
  - Lint: clippy's `too_long_first_doc_paragraph` rejects a first paragraph over about 200
    characters on a public module, type, function or other top-level item whose doc has a second
    paragraph.
  - Review: look for a first paragraph of more than one sentence where the lint doesn't reach it,
    that is one under about 200 characters, or one on a method, a trait item, a field, a variant, a
    private item, a crate's `lib.rs` doc or a doc of one paragraph. Look for a first sentence that
    doesn't say what the item is or does, isn't in the third person, or repeats the item's name.
    Look for a `///` or `//!` on a test, a test module, a test crate, or a function that only has to
    compile.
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

### U-DOC-CONTRACT: Say only what the caller can't see

By default, a doc comment says what the caller can observe that the signature can't show, such as
errors, edge cases, rejected values, cancellation, retries or timing. It leaves out the signature's
types, how the item works inside, which goes in a `//` comment where it needs one, and why it was
designed so, which goes in the commit message.

- **Level**: should.
- **Why**:
  - The caller learns how to use the item without reading what they already see, how it is built, or
    how it came to be.
  - A doc that names no implementation doesn't go stale when the implementation changes, and leaves
    it free to change, as Go's `sort.Sort` can switch algorithms because its doc names none.
  - Cost: the reason for a design is only in git's history, for a reader who looks there.
- **How to check**: manual.
  - Review: look for a doc that repeats the signature's types, parameters or return value, names a
    private item, explains how the code works inside, or says why the design is so, often in a
    clause starting "so" or "since".
- **Example**:

  ```rust
  // Bad: repeats the signature
  /// Uses up one redemption of the invitation.
  ///
  /// Takes the current time `now` and returns a `Result`.

  // Bad: how it works inside
  /// Uses up one redemption of the invitation.
  ///
  /// Counts `self.used` up by one, after comparing `now` with `self.expires_at`.

  // Good
  /// Uses up one redemption of the invitation.
  ///
  /// # Errors
  ///
  /// Fails with [`RedeemError::Expired`] once the invitation has expired, and with
  /// [`RedeemError::UsedUp`] after [`MAX_USES`](Self::MAX_USES) redemptions.

  // Bad: why it was designed so
  /// A limit above the max is taken as the max, so lowering the max later doesn't
  /// turn a client's request into an error.

  // Good
  /// A limit above the max is taken as the max.
  ```

### U-DOC-SECTIONS: Errors, panics and safety get their own sections

A public function that can fail has an `# Errors` section saying when, one that can panic has a
`# Panics` section, and an `unsafe` one has a `# Safety` section with what the caller must uphold.

- **Level**: must.
- **Why**:
  - A caller finds how an item fails in the same place on every item, as in std's docs.
  - Cost: a function whose failure fits in a sentence still gets a heading for it.
- **How to check**: partly automated.
  - Lint: clippy's `missing_errors_doc`, `missing_panics_doc` and `missing_safety_doc` find a
    missing section.
  - Review: look for a section that doesn't say when the function fails or panics, and for what the
    lints miss:
    - a trait method declared `-> impl Future<Output = Result<..>>`;
    - a function a `macro_rules!` macro defines, which `missing_panics_doc` never checks and
      `missing_errors_doc` misses only for a macro from another crate;
    - an impl a derive generates;
    - a panic in a trait's implementations, which the trait's section covers, or in a default
      method;
    - a panic through a called function, indexing, `debug_assert!`, or overflowing arithmetic such
      as `Timestamp + Duration`.
- **Exceptions**: a panic that only a bug in the crate itself can cause, such as an `expect` on an
  invariant the crate keeps. Where the lint flags it, its site has
  `#[expect(clippy::missing_panics_doc, reason = "U-DOC-SECTIONS: ...")]` saying why only a bug can
  cause it; elsewhere the `expect` message or a `//` comment at the panic says so.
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

Consider changing the signature when a doc comment has to explain a lot, such as what a `bool`
means, a parameter's allowed values, or which error comes from where. An enum, a newtype or a
narrower error type can carry it instead.

- **Level**: consider.
- **Why**:
  - The compiler checks what a type carries, and it can't check a doc.
- **How to check**: manual.
  - Review: suggest it where a doc explains a flag's meaning or a parameter's allowed values.
- **Example**:

  ```rust
  // Bad
  /// The invitations of the team, with the expired ones too when `include_expired`
  /// is `true`.
  pub fn invitations(&self, include_expired: bool) -> impl Iterator<Item = &Invitation> { ... }

  // Good
  /// The invitations of the team that `filter` keeps.
  pub fn invitations(&self, filter: InvitationFilter) -> impl Iterator<Item = &Invitation> { ... }

  /// Which of a team's invitations to list.
  pub enum InvitationFilter {
      /// Only those that haven't expired.
      NotExpired,
      /// Every one, the expired ones too.
      All,
  }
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
  /// A page of results. `next` is `None` on the last page.
  pub struct Page<T> {
      pub items: Vec<T>,
      pub next: Option<Cursor>,
  }

  // Good
  /// A page of results.
  pub struct Page<T> {
      pub items: Vec<T>,
      /// The cursor of the next page, `None` on the last one.
      pub next: Option<Cursor>,
  }
  ```

### U-DOC-LINKS: Backtick code, and link the items a doc mentions

By default, write identifiers and values in backticks, and link each item a doc mentions with an
intra-doc link, such as ``[`SimulatedClock`]``, but not the item being documented.

- **Level**: should.
- **Why**:
  - A name in backticks reads as code, and is easy to search for.
  - The reader can follow a mention to the item, and explore the crate from there without knowing
    its names.
  - rustdoc warns when an intra-doc link doesn't resolve, so a renamed item shows up in `cargo doc`.
- **How to check**: partly automated.
  - Lint: clippy's `doc_markdown` rejects a CamelCase or snake_case word outside backticks, unless
    clippy's defaults or `doc-valid-idents` in `clippy.toml` name it.
  - CI: the `doc` flake check runs `cargo doc` on private items too, with rustdoc's warnings as
    errors, so it fails on an intra-doc link that doesn't resolve.
  - Review: look for a value or another identifier without backticks, an item named in backticks
    without a link, or a link in an item `cargo doc` leaves out, such as a `#[doc(hidden)]` item, a
    test, or a binary named like its package's library.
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

By default, a public type, trait, function or macro has an example that shows why a reader would use
it, not only how to call it, or links one on another item. Every doc example, the crate's too,
propagates errors with `?`, not `unwrap`.

- **Level**: should.
- **Why**:
  - Examples run as doctests, so they stay correct.
  - A reader copies an example as it is, and `?` is what their code should do.
  - Cost: every public item gets an example to write and keep passing, or a reason at the site when
    it has none.
- **How to check**: manual.
  - Review: look for a new public item without an example or a link to one, for `unwrap` in an
    example, and for `expect` on what can fail.
- **Exceptions**:
  - An item whose use its signature and summary already show, such as a getter, has no example.
  - An example about an error takes it with `unwrap_err`, and a hidden `#` setup line the reader
    doesn't copy, such as a test double's `lock().unwrap()`, can `unwrap`.
  - An example `expect`s what can't fail, such as parsing a literal URL, with a message saying why,
    as the reader's code should.
- **Example**:

  ````rust
  // Bad
  /// Defines a newtype over a string with a length limit.
  ///
  /// ```
  /// uima_core::text!(pub DisplayName, len = 1..=32, chars = |c| !c.is_control());
  ///
  /// let name = DisplayName::new("uima").unwrap();
  /// ```

  // Good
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

By default, a crate's `lib.rs` doc opens with one sentence of what the crate is for, then has
`# Examples` with its common use and `# Features` listing what each feature adds. It adds a section
only for what no single item holds, such as how several items fit together. When projects are to ban
a dependency's items in favor of a crate's, the crate lists the `clippy.toml` entries that ban them
in `# Clippy`, each with its reason. A public module's doc opens with a sentence of what it holds,
and leaves the examples to its items.

- **Level**: should.
- **Why**:
  - Every crate's front page reads the same way, from what it is for to how to use it.
  - The sentence is enough for a reader to tell whether it is the crate they need.
  - A project finds the bans a crate asks for in the crate's own doc.
- **How to check**: manual.
  - Review: look at a new crate's `lib.rs` doc, a new feature's line in `# Features`, and a new
    public module's opening sentence, and at `# Clippy` when a crate gains an item that replaces a
    dependency's.
- **Exceptions**: a crate an app doesn't use directly, such as `uima-macro-util`, or a proc macro
  crate whose macros another crate re-exports, has no `# Examples`, and its sentence says what uses
  it.
- **Example**:

  ````rust
  //! Signed access tokens and rotating refresh tokens.
  //!
  //! # Examples
  //!
  //! ```
  //! // the common use, issuing a token and verifying it
  //! ```
  //!
  //! # Features
  //!
  //! - `testing`: `TestAccessTokenKey` and the refresh store's `contract`.
  ````

## Markdown

### U-MD-ONCE: Say each thing once, and link it

By default, a Markdown doc states the point and links the file that holds the details, such as the
`justfile`, `Cargo.toml` or config, instead of copying it, and says each thing once, in the section
it belongs to, linking it from elsewhere. Where repeating a thing helps the reader, such as a
one-line summary of another section, the copy links the place that holds it, so a change there finds
the copy.

- **Level**: should.
- **Why**:
  - A change is made in one place, so two sections, or a doc and the file it describes, can't
    disagree; a wrong doc is worse than none.
- **How to check**: manual.
  - Review: look for a sentence that restates another section's, and a copied recipe, dependency
    list or config block.
- **Example**:

  ```markdown
  <!-- Bad: copies the justfile -->

  `just ci` runs `nix flake check`, then `cargo nextest run --profile ci --all-features`, then
  `cargo test --doc --all-features`.

  <!-- Good -->

  CI runs `just ci`; see the [`justfile`](../../justfile) for what it runs.

  <!-- Bad: Toolchain repeats Lints' reason -->

  ## Toolchain

  Pin an exact release, so a new release's lints can't break a build that passed.

  ## Lints

  Keep the lints at `warn`, and pin an exact release, so new lints can't break a build.

  <!-- Good -->

  ## Lints

  Keep the lints at `warn`; the toolchain is pinned, as [Toolchain](#toolchain) says.
  ```

### U-MD-DURABLE: Leave out what will go stale

By default, a Markdown doc leaves out what will soon go stale or is more specific than the reader
needs, such as a version, a count, or a list of the things a rule applies to, which it names by
their kind instead.

- **Level**: should.
- **Why**:
  - A doc without the details that change often, or that the reader doesn't need, has less to go
    wrong.
  - A rule that names the kind of thing it applies to, not a list, holds for whatever is added
    later.
- **How to check**: manual.
  - Review: look for a list of the services, crates or files a rule applies to, and a detail that
    will soon go stale, such as a version or a count.
- **Example**:

  ```markdown
  <!-- Bad: lists the crates the rule applies to -->

  `uima-auth-postgres-sqlx`, `uima-lock-postgres-sqlx` and `uima-queue-postgres-sqlx` keep their
  tables in a schema the app gives.

  <!-- Good -->

  A crate that keeps tables in Postgres puts them in a schema the app gives.
  ```

### U-MD-REASON: Leave the history to the commit message

By default, a doc under `docs/` leaves out how a decision was reached, such as what was tried or
discussed, which goes in the commit message. The reason a rule holds stays, in its Why or in a
clause.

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
  - CI: the `text-chars` flake check fails on an emoji in a Markdown file outside code, or in a
    comment line of code or of another file commented with `#`, such as the `justfile`, outside
    backticks.
  - Review: look for emoji where the check doesn't look:
    - in a trailing or block comment, or a file the check doesn't read;
    - in backticks or a code block, unless it's a value the code handles;
    - in a change's commit message and PR description.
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
  - CI: the `text-chars` flake check fails on `—` or `–` in a Markdown file outside code, or in a
    comment line of code or of another file commented with `#`, such as the `justfile`, outside
    backticks.
  - Review: look for `--` in a sentence, and for `—` or `–` where the check doesn't look:
    - in a trailing or block comment, or a file the check doesn't read;
    - in backticks or a code block, unless it's a value the code handles;
    - in a change's commit message and PR description.
- **Exceptions**: `--` in code, such as a command's flag, and a `*.zh-TW.md` file, whose Chinese
  uses `——`, `……` and `“”` as its own punctuation.
- **Example**:

  ```text
  Bad:  The cache is cleared on deploy — not on restart.
  Good: The cache is cleared on deploy, not on restart.
  ```

### U-NO-COLON-JOIN: Join a sentence's parts without a colon

By default, join a sentence's parts with a comma, a semicolon or a conjunction, or start a new
sentence, rather than a colon.

- **Level**: should.
- **Why**:
  - A colon in the middle of a sentence makes the reader guess how its parts relate; two sentences,
    or a comma, a semicolon or a conjunction such as "because", say it more directly.
- **How to check**: manual.
  - Review: look for a colon inside a sentence.
- **Exceptions**: a colon after a label, or at the end of a line with a list below.
- **Example**:

  ```text
  Bad:  The lease was lost: the driver ran late.
  Good: The lease was lost because the driver ran late.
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
  - CI: the `text-chars` flake check fails on `‘`, `’`, `“`, `”` or `…` in a Markdown file outside
    code, or in a comment line of code or of another file commented with `#`, such as the
    `justfile`, outside backticks.
  - Review: look for them where the check doesn't look:
    - in a trailing or block comment, or a file the check doesn't read;
    - in backticks or a code block, unless it's a value the code handles;
    - in a change's commit message and PR description.
- **Exceptions**: a value the code handles, such as the `…` a truncated text ends with, and a
  `*.zh-TW.md` file, whose Chinese uses `——`, `……` and `“”` as its own punctuation.
- **Example**:

  ```text
  Bad:  The “default” filter applies…
  Good: The "default" filter applies...
  ```
