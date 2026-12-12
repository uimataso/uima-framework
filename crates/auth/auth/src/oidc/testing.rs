//! Test helpers for code that signs users in.

use std::collections::HashMap;

use uima_core::{PortError, PortResult};
use uima_time::jiff::Timestamp;

use super::{InvalidIdToken, OidcIssuer, OidcSubject, OidcVerifier, VerifiedUser};

/// An [`OidcVerifier`] that takes any token as the subject of a user, so `alice` signs alice in.
/// Never use it outside tests.
///
/// A token that can't be an [`OidcSubject`], such as an empty one, is invalid.
#[derive(Debug, Clone, Default)]
pub struct FakeOidcVerifier {
    /// The tokens it treats otherwise, with the user or `None` for an invalid one.
    tokens: HashMap<String, Option<VerifiedUser>>,
}

impl FakeOidcVerifier {
    /// The issuer of a user whose token is the subject.
    pub const ISSUER: &str = "https://fake-oidc.test";

    pub fn new() -> Self {
        Self::default()
    }

    /// Takes `token` as `user`'s.
    pub fn with_user(mut self, token: impl Into<String>, user: VerifiedUser) -> Self {
        self.tokens.insert(token.into(), Some(user));
        self
    }

    /// Takes `token` as invalid.
    pub fn refusing(mut self, token: impl Into<String>) -> Self {
        self.tokens.insert(token.into(), None);
        self
    }
}

impl OidcVerifier for FakeOidcVerifier {
    async fn verify(
        &self,
        token: &str,
        _now: Timestamp,
    ) -> PortResult<VerifiedUser, InvalidIdToken> {
        let user = match self.tokens.get(token) {
            Some(user) => user.clone(),
            None => OidcSubject::new(token).ok().map(|subject| VerifiedUser {
                issuer: OidcIssuer::new(Self::ISSUER).expect("ISSUER is a valid issuer"),
                subject,
                email: None,
                name: None,
                provider: None,
            }),
        };
        user.ok_or(PortError::Contract(InvalidIdToken))
    }
}

#[cfg(test)]
mod tests {
    use uima_testing::{assert, check};

    use super::*;
    use crate::oidc::SignInProvider;

    #[tokio::test]
    async fn the_fake_takes_a_token_as_the_subject_unless_told_otherwise() {
        let amy = VerifiedUser {
            issuer: OidcIssuer::new("https://securetoken.google.com/demo").unwrap(),
            subject: OidcSubject::new("x1Vb3QxZ").unwrap(),
            email: Some("amy@example.com".to_owned()),
            name: Some("Amy".to_owned()),
            provider: Some(SignInProvider::Google),
        };
        let verifier = FakeOidcVerifier::new()
            .with_user("amy", amy.clone())
            .refusing("expired");
        let verify = async |token| verifier.verify(token, Timestamp::UNIX_EPOCH).await;

        assert!(let Ok(alice) = verify("alice").await);
        check!(alice.issuer.as_str() == FakeOidcVerifier::ISSUER);
        check!(alice.subject.as_str() == "alice");
        check!((alice.email, alice.name, alice.provider) == (None, None, None));

        assert!(let Ok(user) = verify("amy").await);
        check!(user == amy);

        for invalid in ["expired", "", "a\0"] {
            assert!(let Err(PortError::Contract(InvalidIdToken)) = verify(invalid).await);
        }
    }
}
