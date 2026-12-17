# Docs

## Rustdoc

A doc comment is the caller's contract, what they need to use the item correctly, most important
first. The example below follows U-DOC-READER, U-DOC-SUMMARY and U-DOC-CONTRACT.

```rust
impl Invitation {
    /// Uses up one redemption of the invitation.
    ///
    /// Fails with `RedeemError::Expired` once the invitation has expired, and with
    /// `RedeemError::UsedUp` after `MAX_USES` redemptions.
    pub fn redeem(&mut self, now: Timestamp) -> Result<(), RedeemError> { ... }
}
```

### U-DOC-READER: Write for the caller, not the implementer

By default, write a doc comment for the reader who uses the item, describing what they can observe
in their terms. How the item works inside, such as its private helpers, constants and algorithms,
stays in the code, in a `//` comment where it needs one.

- **Level**: should.
- **Why**:
  - The caller learns how to use the item without reading how it is built.
  - The doc doesn't change when the implementation does, so it doesn't go stale.
- **How to check**: manual.
  - Review: look for a doc that names a private item, or explains how the code works inside.
- **Example**:

  ```rust
  // Bad
  /// Uses up one redemption of the invitation.
  ///
  /// Calls `check_not_expired`, then decrements `uses_left` with `take_one_use`.

  // Good
  /// Uses up one redemption of the invitation.
  ///
  /// Fails with `RedeemError::Expired` once the invitation has expired.
  ```

### U-DOC-SUMMARY: Open with one sentence

By default, a doc comment opens with one sentence of what the item is or does. Many items need
nothing more.

- **Level**: should.
- **Why**:
  - rustdoc shows a doc's first paragraph as its summary in the module's item list and in search, so
    it has to stand alone.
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
  /// Fails with `RedeemError::Expired` once the invitation has expired, and with
  /// `RedeemError::UsedUp` after `MAX_USES` redemptions.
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
  /// `limit` must be from 1 to 100, or this fails with `ListError::BadLimit`.
  pub async fn list(&self, limit: u32) -> Result<Vec<User>, ListError> { ... }

  // Good
  /// Lists the users.
  pub async fn list(&self, limit: PageLimit) -> Result<Vec<User>, ListError> { ... }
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
  /// Returns an error if the time is off.

  // Good
  /// Fails with `ScheduleError::Drift` when the run starts more than `max_drift` late.
  ```

### U-DOC-LINKS: Name and link only what the reader needs

Consider naming a parameter only when its name leaves its meaning unclear. Link another item when
the reader would be lost without it, or when it is where they would go next to explore the crate,
such as the other half of a pair or the type to use instead; leave the other items unlinked.

- **Level**: consider.
- **Why**:
  - Every name and link is one more thing to read, and the signature already shows the parameters
    and links their types.
  - A link to the next item lets the reader find what the crate offers without knowing its name.
- **How to check**: manual.
  - Review: suggest cutting a parameter's name or a link the reader doesn't need, and adding one to
    the item they would look for next.
- **Example**:

  ```rust
  // Bad: links what the signature already shows, and not the test clock
  /// Reads the [`Timestamp`] from the system, as a [`Clock`].
  pub struct SystemClock;

  // Good
  /// The `Clock` that reads the system's time. Tests use [`SimulatedClock`] instead.
  pub struct SystemClock;
  ```

### U-DOC-EXAMPLE: Add an example when it shows the use faster

Consider adding an example when it shows the use faster than prose can, such as how to call a macro
or how types fit together.

- **Level**: consider.
- **Why**:
  - Examples run as doctests, so they stay correct.
- **How to check**: manual.
  - Review: suggest one where the prose explains how to call something.
- **Example**:

  ````rust
  /// Defines a newtype over a string with a length limit.
  ///
  /// ```
  /// uima_core::text!(pub DisplayName, len = 1..=32);
  ///
  /// assert!(DisplayName::new("uima").is_ok());
  /// ```
  ````

### U-CRATE-DOC: A crate's doc has a sentence, examples and features

By default, a crate's `lib.rs` doc has one short sentence of what the crate is for, then
`# Examples` with its common use and `# Features` listing what each feature adds. It adds a section
only for what no single item holds, such as a rule shared by several items or how they fit together.
A public module's doc has the same shape, without `# Features`.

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
  - A copy goes stale the first time the file changes, and the doc then disagrees with the code.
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

By default, say each thing once, in the section it belongs to, and link it from elsewhere.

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
  - The list goes stale as things are added, and the rule holds without it.
- **How to check**: manual.
  - Review: look for a list of services, crates or files a rule applies to.
- **Example**:

  ```markdown
  <!-- Bad -->

  sowah, nova-el and techo run their tests with nextest.

  <!-- Good -->

  A project runs its tests with nextest.
  ```

### U-MD-REASON: Give the reason, not the history

By default, a doc gives a rule's reason when it helps apply the rule, in its Why or in a clause, and
leaves how the decision was reached to the commit message.

- **Level**: should.
- **Why**:
  - The reason helps a reader apply the rule to a case it doesn't name; the history doesn't.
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
means something, such as a name, a math symbol, a diagram, a value the code handles, or a rule's bad
example, but not as decoration.

### U-NO-EMOJI: No emoji

Never use emoji in text.

- **Level**: must.
- **Why**:
  - Emoji are decoration, and add no meaning.
- **How to check**: manual.
  - Review: look for emoji in a change's comments, docs, commit message and PR description.
- **Exceptions**: a value the code handles, such as test data.
- **Example**:

  ```text
  Bad:  ✅ Tests pass 🎉
  Good: Tests pass.
  ```

### U-NO-DASH: No em or en dashes

Never use em or en dashes, or `--`, in a sentence.

- **Level**: must.
- **Why**:
  - A comma, semicolon or parentheses reads better.
- **How to check**: manual.
  - Review: look for `—`, `–` or `--` in a change's text.
- **Example**:

  ```text
  Bad:  The cache is cleared on deploy — not on restart.
  Good: The cache is cleared on deploy, not on restart.
  ```

### U-NO-COLON-JOIN: Join a sentence's parts without a colon

By default, join a sentence's parts with a comma or start a new sentence, rather than a colon.

- **Level**: should.
- **Why**:
  - A colon in the middle of a sentence makes the reader guess how its parts relate.
- **How to check**: manual.
  - Review: look for a colon inside a sentence.
- **Exceptions**: a colon after a label, or at the end of a line with a list below.
- **Example**:

  ```text
  Bad:  Tools come from the flake: run them with `nix develop -c`.
  Good: Tools come from the flake. Run them with `nix develop -c`.
  ```

### U-ASCII-PUNCT: Straight quotes and three dots

Always use straight quotes and `...`, never curly quotes or the ellipsis character.

- **Level**: must.
- **Why**:
  - They type the same on every keyboard, and search finds them.
- **How to check**: manual.
  - Review: look for `‘`, `’`, `“`, `”` or `…` in a change's text.
- **Exceptions**: a value the code handles, such as the `…` a truncated text ends with.
- **Example**:

  ```text
  Bad:  The “default” filter applies…
  Good: The "default" filter applies...
  ```
