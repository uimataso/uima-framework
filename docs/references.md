# References

The standards the framework follows, for an app to read when it works on the same thing, and
background reading for writing Rust. Each standard's entry says what the framework takes from it;
each crate's rustdoc says how.

## Auth

- [RFC 6750][rfc6750], bearer tokens. `uima-auth-axum-api` takes the access token from
  `Authorization: Bearer`, and `uima-http-axum-api` answers a request without a valid one with the
  `WWW-Authenticate` header it asks for.
- [RFC 7519][rfc7519], JSON Web Token. An access token is a JWT.
- [RFC 9068][rfc9068], the JWT profile for access tokens. An access token has the `typ` `at+jwt`.
- [RFC 8725][rfc8725], JWT best current practices. Section 3.11 is why a token of another `typ`
  doesn't verify as an access token.
- [RFC 7515][rfc7515], JSON Web Signature. Section 4.1.9 is why `application/at+jwt` counts as
  `at+jwt`.
- [RFC 9700][rfc9700], OAuth 2.0 security best current practice. As section 4.14.2 recommends, a
  refresh token rotates on each refresh, a spent one traded again revokes its whole sign-in, and a
  sign-in expires once it goes too long without a refresh. The framework also takes the last spent
  one again within a short grace, which the RFC doesn't have; `RefreshGrace::ZERO` turns it off.
- [RFC 7009][rfc7009], token revocation. `RefreshTokenIssuer::revoke` gives `None`, not an error,
  for a token it doesn't know, so a sign-out endpoint can answer success for it, as section 2.2
  asks.
- [NIST SP 800-63B][nist-800-63b], passwords. `PasswordHasher` normalizes a password to NFKC, one of
  the two forms revision 3 allowed; revision 4, linked here, asks for NFC.
- [OWASP Password Storage Cheat Sheet][owasp-password]. `PasswordHasher::new` uses its Argon2id
  option of 19 MiB of memory, 2 passes and 1 lane.

## HTTP API

- [RFC 7396][rfc7396], JSON Merge Patch. `Patch` and `PatchOption` in `uima-http-api` read a PATCH
  body's field as it does, a field left out keeping its value and a `null` removing a
  `PatchOption`'s; a `Patch` refuses `null`, since its field always has a value.

## Rust

Background reading for writing Rust, and where some of the [rules](rules/README.md) come from; where
they disagree with the rules, the rules win.

- [Canonical's Rust best practices][canonical]
- [Rust API guidelines][api-guidelines]. Its documentation chapter is where U-DOC-SECTIONS,
  U-DOC-LINKS and U-DOC-EXAMPLE come from.
- [RFC 1574][rfc1574], API documentation conventions, such as the third person summary in
  U-DOC-SUMMARY.
- [The rustdoc book's "How to write documentation"][rustdoc-how-to], the crate doc's shape in
  U-CRATE-DOC.
- [The std-dev-guide's "How to write documentation"][std-dev-docs], how std writes its own docs.

[api-guidelines]: https://rust-lang.github.io/api-guidelines/about.html
[canonical]: https://canonical.github.io/rust-best-practices/introduction.html
[nist-800-63b]: https://pages.nist.gov/800-63-4/sp800-63b.html
[owasp-password]: https://cheatsheetseries.owasp.org/cheatsheets/Password_Storage_Cheat_Sheet.html
[rfc1574]: https://rust-lang.github.io/rfcs/1574-more-api-documentation-conventions.html
[rfc6750]: https://www.rfc-editor.org/rfc/rfc6750
[rfc7009]: https://www.rfc-editor.org/rfc/rfc7009
[rfc7396]: https://www.rfc-editor.org/rfc/rfc7396
[rfc7515]: https://www.rfc-editor.org/rfc/rfc7515
[rfc7519]: https://www.rfc-editor.org/rfc/rfc7519
[rfc8725]: https://www.rfc-editor.org/rfc/rfc8725
[rfc9068]: https://www.rfc-editor.org/rfc/rfc9068
[rfc9700]: https://www.rfc-editor.org/rfc/rfc9700
[rustdoc-how-to]: https://doc.rust-lang.org/rustdoc/how-to-write-documentation.html
[std-dev-docs]: https://std-dev-guide.rust-lang.org/development/how-to-write-documentation.html
