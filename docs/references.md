# References

The standards the framework follows, for an app to read when it works on the same thing, and
background reading for writing Rust. Each standard's entry says what the framework takes from it;
the crate's rustdoc says how.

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
- [RFC 9700][rfc9700], OAuth 2.0 security best current practice. A refresh token rotates on each
  refresh, and a spent one traded again revokes its whole sign-in, as section 4.14 asks.
- [RFC 7009][rfc7009], token revocation. Revoking a token the service doesn't know succeeds, as
  section 2.2 asks, so a client can retry signing out.
- [NIST SP 800-63B][nist-800-63b], passwords. `PasswordHasher` normalizes a password to NFKC, as
  revision 3 asked; revision 4, linked here, asks for NFC.
- [OWASP Password Storage Cheat Sheet][owasp-password]. `PasswordHasher::new` uses its first
  Argon2id parameters.

## HTTP API

- [RFC 7396][rfc7396], JSON Merge Patch. A PATCH request leaves out a field to keep it, gives it to
  set it, and gives `null` to remove it, with `Patch` and `PatchOption` in `uima-http-api`.

## Rust

General background reading, not specific to the [rules](rules/README.md); where they disagree with
them, the rules win.

- [Canonical's Rust best practices][canonical]
- [Rust API guidelines][api-guidelines]

[api-guidelines]: https://rust-lang.github.io/api-guidelines/about.html
[canonical]: https://canonical.github.io/rust-best-practices/introduction.html
[nist-800-63b]: https://pages.nist.gov/800-63-4/sp800-63b.html
[owasp-password]: https://cheatsheetseries.owasp.org/cheatsheets/Password_Storage_Cheat_Sheet.html
[rfc6750]: https://www.rfc-editor.org/rfc/rfc6750
[rfc7009]: https://www.rfc-editor.org/rfc/rfc7009
[rfc7396]: https://www.rfc-editor.org/rfc/rfc7396
[rfc7515]: https://www.rfc-editor.org/rfc/rfc7515
[rfc7519]: https://www.rfc-editor.org/rfc/rfc7519
[rfc8725]: https://www.rfc-editor.org/rfc/rfc8725
[rfc9068]: https://www.rfc-editor.org/rfc/rfc9068
[rfc9700]: https://www.rfc-editor.org/rfc/rfc9700
