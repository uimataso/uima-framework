//! Test helpers for code that signs users in.

use std::collections::HashMap;

use uima_core::{PortError, PortResult};
use uima_time::jiff::Timestamp;

use super::{InvalidIdToken, OidcIssuer, OidcSubject, OidcVerifier, VerifiedUser};

/// An [`OidcVerifier`] that takes any token as the subject of a user, so `alice`
/// signs alice in.
///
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

    // The tests of the fake once it is told of the provider's tokens, next to its other
    // tests.
    #[cfg(feature = "testing")]
    mod provider {
        use super::*;
        use crate::oidc::HasOidcVerifier;
        use crate::oidc::contract::{self, IssuedIdToken, Provider};

        #[derive(uima_port_macro::HasPort)]
        struct FakeProvider {
            #[has_port(OidcVerifier)]
            verifier: FakeOidcVerifier,
        }

        impl FakeProvider {
            fn new() -> Self {
                let unverified = VerifiedUser {
                    email: None,
                    ..amy()
                };
                Self {
                    verifier: FakeOidcVerifier::new()
                        .with_user("amy", amy())
                        .with_user("amy-again", amy())
                        .with_user("amy-unverified", unverified)
                        .refusing("for-another-service")
                        .refusing("forged"),
                }
            }
        }

        impl Provider for FakeProvider {
            fn now(&self) -> Timestamp {
                Timestamp::UNIX_EPOCH
            }

            fn issued(&self) -> IssuedIdToken {
                IssuedIdToken {
                    token: "amy".to_owned(),
                    user: amy(),
                }
            }

            fn issued_again(&self) -> String {
                "amy-again".to_owned()
            }

            fn issued_to_another_user(&self) -> String {
                "bob".to_owned()
            }

            fn with_an_unverified_email(&self) -> String {
                "amy-unverified".to_owned()
            }

            fn for_another_service(&self) -> String {
                "for-another-service".to_owned()
            }

            fn forged(&self) -> String {
                "forged".to_owned()
            }
        }

        // The test runs no `contract::expiry`, as the fake doesn't tell when a token expires.
        #[tokio::test]
        async fn the_fake_passes_the_contract() {
            contract::run_all(async || FakeProvider::new()).await;
        }

        #[tokio::test]
        async fn the_contract_fails_a_fake_taking_a_forged_token() {
            let taking_forged = async || FakeProvider {
                verifier: FakeProvider::new().verifier.with_user("forged", amy()),
            };

            let report = contract::report_all(taking_forged).await;

            check!(report.failed() == ["a_token_the_provider_didn_t_issue_is_invalid"]);
        }

        #[tokio::test]
        async fn run_all_panics_on_a_fake_taking_a_forged_token() {
            let taking_forged = async || FakeProvider {
                verifier: FakeProvider::new().verifier.with_user("forged", amy()),
            };

            let ran = tokio::spawn(contract::run_all(taking_forged)).await;

            check!(ran.is_err_and(|error| error.is_panic()));
        }
    }

    fn amy() -> VerifiedUser {
        VerifiedUser {
            issuer: OidcIssuer::new("https://securetoken.google.com/demo").unwrap(),
            subject: OidcSubject::new("x1Vb3QxZ").unwrap(),
            email: Some("amy@example.com".to_owned()),
            name: Some("Amy".to_owned()),
            provider: Some(SignInProvider::Google),
        }
    }

    #[tokio::test]
    async fn the_fake_takes_a_token_as_the_subject_unless_told_otherwise() {
        let amy = amy();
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
