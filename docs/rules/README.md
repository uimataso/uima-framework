# Rules

How code is written in uima-framework and every service built on it, and what each one's repo has
around its code.

How strictly a rule holds depends on its level; see [Rules](#rules).

- [Conventions](conventions.md): how code is organized and written.
- [Docs](docs.md): how rustdoc, Markdown docs and other prose are written.
- [Testing](testing.md): how tests are organized, written and run.
- [Project](project.md): what a project's repo has around its code, and how an app depends on the
  framework.

How this repo's own crates are laid out and named is in [docs/architecture.md](../architecture.md).

[Index](index.md) lists every rule with its level and how it is checked, generated from the rules.

## Rules

Each rule has a heading with its ID and a short title, the rule in one or two sentences, then its
fields:

```markdown
### U-<NAME>: <the rule in a few words>

<The rule, naming where it applies.>

- **Level**: must, should or consider.
- **Why**:
  - <What it gains or what it prevents.>
  - Cost: <what it costs, when it has a cost.>
- **How to check**: <automated, partly automated or manual>.
  - <Kind>: <how this kind of check finds a violation.>
- **Exceptions**: <the cases the rule doesn't cover>. Optional.
- **Example**: <bad and good code>. Optional.
```

The level says what not following the rule takes:

| Level    | Not following it                                                                                          |
| -------- | --------------------------------------------------------------------------------------------------------- |
| must     | Only in a case its Exceptions field lists. A case the rule didn't foresee changes the rule, not the code. |
| should   | Allowed with the reason at the site, in `#[expect(lint, reason = "...")]` or a comment.                   |
| consider | Allowed with no reason; review may suggest it.                                                            |

A rule's own text, such as its bad example or the characters its check looks for, breaks the rule on
purpose, so it never counts as a violation.

A rule is for a choice that comes up again and has settled, which it has once the owner says so. A
design still settling is described in prose that says so, which isn't a rule, not even a should one,
so nothing holds it in place until it settles.

The rule's wording matches its level. A must rule says "always" or "never", or states the rule
plainly; a should rule says "prefer" or "by default"; a consider rule says "consider".

Why and How to check are always lists, even with one item. Why's items say what the rule gains or
prevents, and a last item starting `Cost:` says what it costs, when it has a cost.

How to check starts with one of three words:

- **automated**: CI rejects every violation.
- **partly automated**: CI rejects some violations, and the items say how to find the rest.
- **manual**: CI rejects none.

A consider rule is always manual, since CI would reject what the rule allows.

Each of its items starts with the kind of check and says how it finds a violation. The kinds are
`Compiler`, `Lint`, `Test`, `CI` (another CI check, such as treefmt), `Review`, `Tool` (one run by
hand, such as `just mutants`) and `Audit` (a pass over the whole codebase, not over one change). A
lint or check that enforces a rule names its ID in its message, e.g.
`reason = "U-CHECK: use uima_testing::check"` in `clippy.toml`, or, where the message is fixed, in a
comment beside the lint.

IDs are `U-` and a name, unique across these rules and [docs/architecture.md](../architecture.md),
whose rules hold only for the framework's own crates and start with `U-FW-`. Refer to a rule by its
ID, not by a link to its heading, since the anchor changes with the title. An ID is never reused; a
removed rule goes in [Retired rules](#retired-rules).

A rule a tool enforces with a message that already says how to fix it, such as formatting, isn't
written out; one rule says to run the tool.

### Retired rules

| ID                | Retired    | Why, or what replaced it                                                                      |
| ----------------- | ---------- | --------------------------------------------------------------------------------------------- |
| U-DOC-READER      | 2026-12-18 | Merged into U-DOC-CONTRACT, which now also leaves out how the item works and why.             |
| U-DOC-TERMS       | 2026-12-18 | Its backticks moved to U-DOC-LINKS; "precise terms" was too vague to review.                  |
| U-MD-LINK         | 2026-12-18 | Merged into U-MD-ONCE, as linking a file is saying a thing once.                              |
| U-MD-NO-LISTS     | 2026-12-18 | Merged into U-MD-DURABLE, as a list of what a rule applies to goes stale.                     |
| U-FW-CLIENT-PORTS | 2026-12-18 | Merged into U-FW-PORT-SPLIT, which says where each implementation goes.                       |
| U-TESTS-DECL      | 2026-12-18 | Folded into U-TESTS-MODULE, as where `mod tests;` sits is part of the module's layout.        |
| U-HARNESS-VARIANT | 2026-12-18 | Merged into U-HARNESS-START, as `start()`, `new()` and `isolated()` are how a harness starts. |
| U-NO-DEREF        | 2026-12-18 | Merged into U-NEWTYPE-MACRO, as its macros generate no `Deref` and no newtype has one.        |
