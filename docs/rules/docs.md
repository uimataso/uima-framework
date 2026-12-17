# Docs

## Rustdoc

A doc comment is the caller's contract, what they need to use the item correctly, most important
first. The example below follows U-DOC-SUMMARY and U-DOC-CONTRACT.

```rust
impl Invitation {
    /// Uses up one redemption of the invitation.
    ///
    /// Fails with `RedeemError::Expired` once the invitation has expired, and with
    /// `RedeemError::UsedUp` after `MAX_USES` redemptions.
    pub fn redeem(&mut self, now: Timestamp) -> Result<(), RedeemError> { ... }
}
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

### U-DOC-CONTRACT: Add only what the signature can't show

By default, after a blank `///` line, a doc comment adds only what the signature can't show, such as
errors, edge cases, rejected values, and contracts like cancellation, retries or timing. It
describes them as the caller observes them; private helpers, constants and algorithms stay in the
code.

- **Level**: should.
- **Why**:
  - The caller reads what they need and nothing that changes when the implementation does.
- **How to check**: manual.
  - Review: look for a doc that repeats the signature, or names a private item or how the code works
    inside.

### U-DOC-PLACE: Put a rule on the item it governs

By default, put each rule on the item it governs, a field's rule on the field and a rule shared by
siblings once on their parent.

- **Level**: should.
- **Why**:
  - A reader finds a rule where they look it up, and finds it once.
- **How to check**: manual.
  - Review: look for a field's rule on its struct, or a rule repeated on each sibling.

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

### U-DOC-LINKS: Name and link only what the reader needs

Consider naming a parameter only when its name leaves its meaning unclear, and linking another item
only when the reader would be lost without it.

- **Level**: consider.
- **Why**:
  - Every name and link is one more thing to read, and the signature already shows the parameters.
- **How to check**: manual.
  - Review: suggest cutting a parameter's name or a link the reader doesn't need.

### U-DOC-EXAMPLE: Add an example when it shows the use faster

Consider adding an example when it shows the use faster than prose can, such as how to call a macro
or how types fit together.

- **Level**: consider.
- **Why**:
  - Examples run as doctests, so they stay correct.
- **How to check**: manual.
  - Review: suggest one where the prose explains how to call something.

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

### U-MD-ONCE: Say each thing once

By default, say each thing once, in the section it belongs to, and link it from elsewhere.

- **Level**: should.
- **Why**:
  - A change is made in one place, so two sections can't disagree.
- **How to check**: manual.
  - Review: look for a sentence that restates another section's.

### U-MD-NO-LISTS: Don't list what a rule applies to

By default, a rule doesn't list the things it applies to, such as which services use a tool.

- **Level**: should.
- **Why**:
  - The list goes stale as things are added, and the rule holds without it.
- **How to check**: manual.
  - Review: look for a list of services, crates or files a rule applies to.

### U-MD-REASON: Give the reason, not the history

By default, a doc gives a rule's reason when it helps apply the rule, in its Why or in a clause, and
leaves how the decision was reached to the commit message.

- **Level**: should.
- **Why**:
  - The reason helps a reader apply the rule to a case it doesn't name; the history doesn't.
- **How to check**: manual.
  - Review: look for a paragraph on what was tried or considered.

## Text

These rules cover comments, docs, commit messages and PR descriptions. Unicode is fine where it
means something, such as a name, a math symbol, a diagram, or a value the code handles, but not as
decoration.

### U-NO-EMOJI: No emoji

Never use emoji in text.

- **Level**: must.
- **Why**:
  - Emoji are decoration, and add no meaning.
- **How to check**: manual.
  - Review: look for emoji in a change's comments, docs, commit message and PR description.
- **Exceptions**: a value the code handles, such as test data.

### U-NO-DASH: No em or en dashes

Never use em or en dashes, or `--`, in a sentence.

- **Level**: must.
- **Why**:
  - A comma, semicolon or parentheses reads better.
- **How to check**: manual.
  - Review: look for `—`, `–` or `--` in a change's text.

### U-NO-COLON-JOIN: Join a sentence's parts without a colon

By default, join a sentence's parts with a comma or start a new sentence, rather than a colon.

- **Level**: should.
- **Why**:
  - A colon in the middle of a sentence makes the reader guess how its parts relate.
- **How to check**: manual.
  - Review: look for a colon inside a sentence.
- **Exceptions**: a colon after a label, or at the end of a line with a list below.

### U-ASCII-PUNCT: Straight quotes and three dots

Always use straight quotes and `...`, never curly quotes or the ellipsis character.

- **Level**: must.
- **Why**:
  - They type the same on every keyboard, and search finds them.
- **How to check**: manual.
  - Review: look for `‘`, `’`, `“`, `”` or `…` in a change's text.
- **Exceptions**: a value the code handles, such as the `…` a truncated text ends with.
