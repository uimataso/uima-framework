# Style Guide

How Rust is written in uima-framework and every service built on it.

The guide is guidance, applied with judgement. When a case doesn't fit a rule, decide it in the
change and leave the guide as it is, since a guide full of exceptions is hard to read.

- [Cargo](cargo.md): features and `Cargo.toml`.
- [Conventions](conventions.md): how code is organized and written.
- [Docs](docs.md): how rustdoc, Markdown docs and other prose are written.
- [Testing](testing.md): how tests are organized and written.

How this repo's own crates are laid out and named is in [docs/crates.md](../crates.md).

## Resources

General background reading, not specific to this guide; where they disagree with it, this guide
wins:

- [Canonical's Rust best practices][canonical]
- [Rust API guidelines](https://rust-lang.github.io/api-guidelines/about.html)

[canonical]: https://canonical.github.io/rust-best-practices/introduction.html
