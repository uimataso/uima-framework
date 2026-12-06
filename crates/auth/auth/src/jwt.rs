//! [`Jwt`], the access tokens a service signs and verifies.

use std::fmt;
use std::time::Duration;

use jsonwebtoken::{Algorithm, DecodingKey, EncodingKey, Header, Validation};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uima_core::Secret;
use uima_time::jiff::Timestamp;

/// The claims a JWT registers, which a payload can't hold.
const REGISTERED_CLAIMS: [&str; 7] = ["iss", "sub", "aud", "exp", "nbf", "iat", "jti"];

/// Signs and verifies a service's access tokens, HS256 JWTs it issues to its users and only it
/// reads.
///
/// A token holds the registered claims `iss` (the service), `sub` (the user), `iat` and `exp`, and
/// beside them the fields of a payload the service defines, such as the user's role. It stays
/// valid until it expires, even after the user's role changes or they sign out, so its
/// [`AccessTtl`] is short.
///
/// A token doesn't say what kind it is, so a service that signs other tokens, such as for a
/// password reset, signs them with another secret, or gives each payload a required field that
/// tells them apart.
#[derive(Clone)]
pub struct Jwt {
    encoding: EncodingKey,
    decoding: DecodingKey,
    validation: Validation,
    issuer: String,
    ttl: Duration,
}

impl Jwt {
    /// Tokens signed with `secret`, naming `issuer` as the service that issued them, each lasting
    /// `ttl`.
    pub fn new(secret: JwtSecret, issuer: impl Into<String>, ttl: AccessTtl) -> Self {
        let issuer = issuer.into();
        let key = secret.expose().as_bytes();
        let mut validation = Validation::new(Algorithm::HS256);
        validation.set_issuer(&[&issuer]);
        // `verify` checks the expiry itself, against the time it is given.
        validation.validate_exp = false;
        Self {
            encoding: EncodingKey::from_secret(key).expect("a JwtSecret is never empty"),
            decoding: DecodingKey::from_secret(key).expect("a JwtSecret is never empty"),
            validation,
            issuer,
            ttl: ttl.get(),
        }
    }

    /// A token for `subject`, such as the user's id, with `payload`'s fields, issued at `now` to
    /// the second.
    ///
    /// Fails when `subject` is empty, or `payload` isn't a JSON object, fails to serialize, such as
    /// a map whose keys aren't strings, or has a field named as a registered claim, such as `aud`,
    /// which `verify` would take as the claim and doesn't check.
    ///
    /// # Panics
    ///
    /// When the token would expire past the year 9999, which only a broken clock gives.
    pub fn sign<P: Serialize>(
        &self,
        subject: &str,
        payload: &P,
        now: Timestamp,
    ) -> Result<SignedJwt, SignError> {
        if subject.is_empty() {
            return Err(SignError::EmptySubject);
        }
        let Value::Object(mut claims) =
            serde_json::to_value(payload).map_err(SignError::Payload)?
        else {
            return Err(SignError::NotAnObject);
        };
        if let Some(name) = REGISTERED_CLAIMS
            .iter()
            .find(|name| claims.contains_key(**name))
        {
            return Err(SignError::RegisteredClaim(name));
        }
        let issued_at = now.as_second();
        let expires_at = issued_at + self.ttl.as_secs() as i64;
        let expires_at = Timestamp::from_second(expires_at).expect("a token expiring by 9999");
        claims.insert("iss".into(), self.issuer.as_str().into());
        claims.insert("sub".into(), subject.into());
        claims.insert("iat".into(), issued_at.into());
        claims.insert("exp".into(), expires_at.as_second().into());
        let token = jsonwebtoken::encode(&Header::new(Algorithm::HS256), &claims, &self.encoding)
            .expect("HS256 signs any JSON object");
        Ok(SignedJwt {
            token: Secret::new(token),
            expires_at,
        })
    }

    /// The claims of `token`, checked to be signed by this service and not expired at `now`.
    ///
    /// Fails with [`VerifyError::Invalid`] when the token isn't one this service signed, or its
    /// payload isn't `P`, and with [`VerifyError::Expired`] when it is but has expired. There is no
    /// leeway past its `exp`, so a user sends a token that has just expired again after a refresh.
    ///
    /// `P` is read from the token's fields beside the registered claims, as serde reads a
    /// `#[serde(flatten)]` field, so it can't hold a `u128` or an `i128`, and its
    /// `#[serde(deny_unknown_fields)]` is ignored.
    pub fn verify<P: DeserializeOwned>(
        &self,
        token: &str,
        now: Timestamp,
    ) -> Result<Claims<P>, VerifyError> {
        let raw = jsonwebtoken::decode::<RawClaims<P>>(token, &self.decoding, &self.validation)
            .map_err(|_| VerifyError::Invalid)?
            .claims;
        let issued_at = Timestamp::from_second(raw.iat).map_err(|_| VerifyError::Invalid)?;
        let expires_at = Timestamp::from_second(raw.exp).map_err(|_| VerifyError::Invalid)?;
        if now >= expires_at {
            return Err(VerifyError::Expired);
        }
        Ok(Claims {
            subject: raw.sub,
            payload: raw.payload,
            issued_at,
            expires_at,
        })
    }
}

/// Only the issuer and lifetime, since the keys sign tokens.
impl fmt::Debug for Jwt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Jwt")
            .field("issuer", &self.issuer)
            .field("ttl", &self.ttl)
            .finish_non_exhaustive()
    }
}

uima_core::duration!(
    /// How long an access token lasts, within [`AccessTtl::MIN`]`..=`[`AccessTtl::MAX`].
    ///
    /// The shortest is a second, the unit of a token's times. The longest is a day, since a token
    /// can't be taken back before it expires. A token's times are whole seconds, rounded down, so
    /// it lasts up to a second less than its ttl.
    ///
    /// A constant one comes from [`from_secs`](Self::from_secs), and one read from config from
    /// [`new`](Self::new).
    ///
    /// ```
    /// use std::time::Duration;
    ///
    /// use uima_auth::jwt::AccessTtl;
    ///
    /// const ACCESS_TTL: AccessTtl = AccessTtl::from_secs(60 * 60);
    ///
    /// assert_eq!(ACCESS_TTL.get(), Duration::from_secs(3600));
    /// assert!(AccessTtl::new(Duration::ZERO).is_err());
    /// ```
    ///
    /// A constant out of range doesn't compile:
    ///
    /// ```compile_fail
    /// const TTL: uima_auth::jwt::AccessTtl = uima_auth::jwt::AccessTtl::from_secs(0);
    /// # let _ = TTL;
    /// ```
    pub AccessTtl, range = Duration::from_secs(1)..=Duration::from_secs(24 * 60 * 60)
);

uima_core::secret!(
    /// The key a service signs its tokens with, 32 to 1024 visible ASCII characters, such as
    /// `openssl rand -base64 48` gives, with the whitespace around them trimmed.
    ///
    /// It mustn't hold the placeholder `change_me` that example env files ship, in any case, so a
    /// copy of an example fails even when it is long enough.
    ///
    /// ```
    /// use uima_auth::jwt::{JwtSecret, Placeholder};
    /// use uima_core::SecretErrorKind;
    ///
    /// let error = JwtSecret::new("JWT_SECRET=change_me_to_a_long_random_key").unwrap_err();
    /// assert_eq!(error.kind(), &SecretErrorKind::Rule(Placeholder));
    /// ```
    pub JwtSecret,
    len = 32..=1024,
    chars = |c| c.is_ascii_graphic(),
    rule: Placeholder = |s| {
        if s.to_ascii_lowercase().contains("change_me") { Err(Placeholder) } else { Ok(()) }
    },
);

/// A [`JwtSecret`] holding the placeholder `change_me`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Placeholder;

impl fmt::Display for Placeholder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("holds the placeholder `change_me`")
    }
}

/// A token [`Jwt::sign`] signed.
#[derive(Debug)]
pub struct SignedJwt {
    /// The token, for the user to send back.
    pub token: Secret<String>,
    /// When it expires, to the second.
    pub expires_at: Timestamp,
}

/// What a token [`Jwt::verify`] verified holds.
#[derive(Debug)]
pub struct Claims<P> {
    /// Its `sub`, such as the user's id.
    pub subject: String,
    /// The service's own fields.
    pub payload: P,
    /// When it was issued, to the second.
    pub issued_at: Timestamp,
    /// When it expires, to the second.
    pub expires_at: Timestamp,
}

/// Why [`Jwt::sign`] couldn't sign a payload.
#[derive(Debug, thiserror::Error)]
pub enum SignError {
    #[error("the subject is empty")]
    EmptySubject,
    #[error("failed to serialize the payload")]
    Payload(#[source] serde_json::Error),
    #[error("the payload isn't a JSON object")]
    NotAnObject,
    /// The payload has a field named as this registered claim.
    #[error("the payload has the registered claim `{0}`")]
    RegisteredClaim(&'static str),
}

/// Why [`Jwt::verify`] refused a token.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum VerifyError {
    /// This service didn't sign it, it isn't a JWT, or its payload isn't the one expected.
    #[error("the token is invalid")]
    Invalid,
    /// This service signed it, but it has expired.
    #[error("the token has expired")]
    Expired,
}

/// The claims as they are in the token.
#[derive(Deserialize)]
struct RawClaims<P> {
    #[expect(
        dead_code,
        reason = "jsonwebtoken checks it, and here it stays out of the payload"
    )]
    iss: String,
    sub: String,
    iat: i64,
    exp: i64,
    #[serde(flatten)]
    payload: P,
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::time::Duration;

    use jsonwebtoken::{Algorithm, EncodingKey, Header};
    use serde::{Deserialize, Serialize};
    use serde_json::{Map, Value, json};
    use uima_testing::{assert, check};
    use uima_time::jiff::Timestamp;

    use super::*;

    const SECRET: &str = "test-only-secret-0123456789abcdef";
    const TTL: AccessTtl = AccessTtl::from_secs(60 * 60);
    /// [`now`] in whole seconds.
    const NOW: i64 = 1_796_464_800;

    #[derive(Debug, PartialEq, Serialize, Deserialize)]
    struct Access {
        role: String,
    }

    fn jwt() -> Jwt {
        Jwt::new(JwtSecret::new(SECRET).unwrap(), "sowah", TTL)
    }

    fn member() -> Access {
        Access {
            role: "member".into(),
        }
    }

    /// 2026-12-05 10:00:00.5 UTC, half a second past, so a test sees the token's whole seconds.
    fn now() -> Timestamp {
        Timestamp::from_millisecond(NOW * 1000 + 500).unwrap()
    }

    /// A token holding `claims`, signed with the test's secret, as only a holder of the key can.
    fn mint(algorithm: Algorithm, claims: &Value) -> String {
        let key = EncodingKey::from_secret(SECRET.as_bytes()).unwrap();
        jsonwebtoken::encode(&Header::new(algorithm), claims, &key).unwrap()
    }

    /// The claims `jwt().sign("user-7", &member(), now())` gives.
    fn claims() -> Value {
        json!({ "iss": "sowah", "sub": "user-7", "iat": NOW, "exp": NOW + 3600, "role": "member" })
    }

    #[test]
    fn a_secret_is_long_visible_ascii_and_not_the_placeholder() {
        check!(JwtSecret::new(SECRET).is_ok());
        check!(JwtSecret::new(&SECRET[..32]).is_ok());
        check!(JwtSecret::new("a".repeat(1024)).is_ok());

        let short = JwtSecret::new(&SECRET[..31]).unwrap_err();
        check!(short.to_string() == "JwtSecret must have at least 32 characters");
        let long = JwtSecret::new("a".repeat(1025)).unwrap_err();
        check!(long.to_string() == "JwtSecret must have at most 1024 characters");
        for secret in [
            format!("a b{SECRET}"),
            format!("{SECRET}é"),
            format!("{SECRET}\t-"),
        ] {
            let error = JwtSecret::new(&secret).unwrap_err();
            check!(error.to_string() == "JwtSecret has a character that isn't allowed");
        }
        // The length is checked first, so the bare placeholder is too short.
        let bare = JwtSecret::new("CHANGE_ME").unwrap_err();
        check!(bare.to_string() == "JwtSecret must have at least 32 characters");
        let padded = JwtSecret::new(format!(" {SECRET}\n")).unwrap();
        check!(padded.expose() == SECRET);
        let placeholder = JwtSecret::new("my-Change_Me-secret-that-is-long-enough").unwrap_err();
        let message = "JwtSecret holds the placeholder `change_me`";
        check!(placeholder.to_string() == message);
    }

    #[test]
    fn an_access_ttl_is_a_second_to_a_day() {
        check!(AccessTtl::new(Duration::from_secs(1)).is_ok());
        check!(AccessTtl::new(Duration::from_secs(24 * 60 * 60)).is_ok());

        check!(AccessTtl::new(Duration::ZERO).is_err());
        check!(AccessTtl::new(Duration::from_millis(999)).is_err());
        check!(AccessTtl::new(Duration::from_secs(24 * 60 * 60 + 1)).is_err());
    }

    #[test]
    fn a_signed_token_verifies_with_its_claims() {
        let jwt = jwt();

        let signed = jwt.sign("user-7", &member(), now()).unwrap();
        let claims = jwt
            .verify::<Access>(signed.token.expose(), now() + Duration::from_secs(60))
            .unwrap();

        check!(claims.subject == "user-7");
        check!(claims.payload == member());
        check!(claims.issued_at == Timestamp::from_second(NOW).unwrap());
        check!(claims.expires_at == claims.issued_at + TTL.get());
        check!(signed.expires_at == claims.expires_at);
    }

    /// The payload's fields sit beside the registered claims, as in any JWT.
    #[test]
    fn a_token_holds_its_payload_beside_the_registered_claims() {
        let signed = jwt().sign("user-7", &member(), now()).unwrap();

        let token = signed.token.expose().as_str();
        let body: Value = jsonwebtoken::dangerous::insecure_decode_claims(token).unwrap();
        check!(body == claims());
    }

    /// A map payload gets back the service's own fields of a token this crate signed, so it can be
    /// signed again.
    #[test]
    fn a_map_payload_holds_only_the_service_s_fields() {
        let jwt = jwt();
        let signed = jwt.sign("user-7", &member(), now()).unwrap();

        let claims = jwt
            .verify::<Map<String, Value>>(signed.token.expose(), now())
            .unwrap();

        check!(Value::Object(claims.payload.clone()) == json!({ "role": "member" }));
        check!(jwt.sign("user-7", &claims.payload, now()).is_ok());
    }

    #[test]
    fn a_token_expires_after_its_ttl() {
        let jwt = jwt();
        let signed = jwt.sign("user-7", &member(), now()).unwrap();
        let token = signed.token.expose().as_str();
        let expires_at = signed.expires_at;

        let last = expires_at - Duration::from_micros(1);
        check!(jwt.verify::<Access>(token, last).is_ok());
        let error = jwt.verify::<Access>(token, expires_at).unwrap_err();
        check!(error == VerifyError::Expired);
        check!(error.to_string() == "the token has expired");
        let later = expires_at + Duration::from_secs(30 * 24 * 60 * 60);
        assert!(let Err(VerifyError::Expired) = jwt.verify::<Access>(token, later));
    }

    /// A ttl that isn't whole seconds still gives a token's times to the second, rounded down.
    #[test]
    fn a_token_s_times_are_whole_seconds() {
        check!(now().subsec_nanosecond() != 0);
        let ttl = AccessTtl::new(Duration::from_millis(1600)).unwrap();
        let jwt = Jwt::new(JwtSecret::new(SECRET).unwrap(), "sowah", ttl);

        let signed = jwt.sign("user-7", &member(), now()).unwrap();
        let claims = jwt.verify::<Access>(signed.token.expose(), now()).unwrap();

        check!(claims.issued_at == Timestamp::from_second(NOW).unwrap());
        check!(signed.expires_at == Timestamp::from_second(NOW + 1).unwrap());
        check!(claims.expires_at == signed.expires_at);
    }

    #[test]
    fn a_token_from_elsewhere_is_invalid() {
        let jwt = jwt();
        let other_issuer = Jwt::new(JwtSecret::new(SECRET).unwrap(), "nova-el", TTL);
        let other_key = Jwt::new(JwtSecret::new(SECRET.to_uppercase()).unwrap(), "sowah", TTL);
        let signed = jwt.sign("user-7", &member(), now()).unwrap();
        let token = signed.token.expose().as_str();
        let (head, _) = token.rsplit_once('.').unwrap();
        let forged = format!("{head}.AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA");
        let (_, rest) = token.split_once('.').unwrap();
        // {"alg":"none","typ":"JWT"}, which a careless verifier takes unsigned.
        let unsigned = format!("eyJhbGciOiJub25lIiwidHlwIjoiSldUIn0.{rest}");
        // Signed with the key, but not as HS256.
        let hs384 = mint(Algorithm::HS384, &claims());
        let hs512 = mint(Algorithm::HS512, &claims());

        for (verifier, token) in [
            (&other_issuer, token),
            (&other_key, token),
            (&jwt, forged.as_str()),
            (&jwt, unsigned.as_str()),
            (&jwt, hs384.as_str()),
            (&jwt, hs512.as_str()),
            (&jwt, "not-a-token"),
            (&jwt, ""),
        ] {
            let result = verifier.verify::<Access>(token, now());
            check!(let Err(VerifyError::Invalid) = result, "{token}");
        }
        check!(VerifyError::Invalid.to_string() == "the token is invalid");
        // Expired as well as signed elsewhere is still invalid, not expired.
        let late = signed.expires_at + Duration::from_secs(1);
        check!(let Err(VerifyError::Invalid) = other_key.verify::<Access>(token, late));
    }

    /// Even signed with the key, a token missing a registered claim, or with an `iss` that isn't
    /// the service's name alone, is invalid.
    #[test]
    fn a_token_without_its_registered_claims_is_invalid() {
        let jwt = jwt();
        check!(
            jwt.verify::<Access>(&mint(Algorithm::HS256, &claims()), now())
                .is_ok()
        );

        for name in ["iss", "sub", "iat", "exp"] {
            let mut claims = claims();
            claims.as_object_mut().unwrap().remove(name);
            let result = jwt.verify::<Access>(&mint(Algorithm::HS256, &claims), now());
            check!(let Err(VerifyError::Invalid) = result, "without {name}");
        }
        for name in ["iat", "exp"] {
            let mut claims = claims();
            claims[name] = json!(i64::MAX);
            let result = jwt.verify::<Access>(&mint(Algorithm::HS256, &claims), now());
            check!(let Err(VerifyError::Invalid) = result, "{name} out of range");
        }
        let mut claims = claims();
        claims["iss"] = json!(["nova-el", "sowah"]);
        let result = jwt.verify::<Access>(&mint(Algorithm::HS256, &claims), now());
        check!(let Err(VerifyError::Invalid) = result);
    }

    #[test]
    fn a_token_whose_payload_is_not_p_is_invalid() {
        #[derive(Debug, Deserialize)]
        struct Staff {
            #[expect(dead_code, reason = "only deserialized")]
            badge: u32,
        }
        let jwt = jwt();
        let signed = jwt.sign("user-7", &member(), now()).unwrap();

        let result = jwt.verify::<Staff>(signed.token.expose(), now());

        check!(let Err(VerifyError::Invalid) = result);
    }

    #[test]
    fn sign_refuses_a_payload_that_isn_t_a_json_object_of_its_own_fields() {
        #[derive(Serialize)]
        struct Sneaky {
            exp: u64,
        }
        let jwt = jwt();

        for name in ["iss", "sub", "aud", "exp", "nbf", "iat", "jti"] {
            let payload = json!({ name: 1 });
            let error = jwt.sign("user-7", &payload, now()).unwrap_err();
            check!(error.to_string() == format!("the payload has the registered claim `{name}`"));
        }
        let error = jwt.sign("user-7", &Sneaky { exp: 1 }, now()).unwrap_err();
        check!(let SignError::RegisteredClaim("exp") = error);
        let error = jwt.sign("user-7", &7, now()).unwrap_err();
        check!(error.to_string() == "the payload isn't a JSON object");
        let unserializable = HashMap::from([((1, 2), 3)]);
        let error = jwt.sign("user-7", &unserializable, now()).unwrap_err();
        check!(error.to_string() == "failed to serialize the payload");
        check!(std::error::Error::source(&error).is_some());
        check!(let SignError::Payload(_) = error);
        let error = jwt.sign("", &member(), now()).unwrap_err();
        check!(error.to_string() == "the subject is empty");
        check!(jwt.sign("user-7", &json!({}), now()).is_ok());
    }

    #[test]
    fn the_key_and_token_stay_out_of_debug() {
        let signed = jwt().sign("user-7", &member(), now()).unwrap();

        check!(format!("{:?}", jwt()) == r#"Jwt { issuer: "sowah", ttl: 3600s, .. }"#);
        check!(!format!("{signed:?}").contains(signed.token.expose().as_str()));
    }
}
