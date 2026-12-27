//! [`AccessTokenKey`], which signs and verifies a service's access tokens, and
//! [`Hs256AccessTokenKey`], which does it with a secret.

use std::fmt;
use std::time::Duration;

use jsonwebtoken::{Algorithm, DecodingKey, EncodingKey, Header, Validation};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uima_core::Secret;
use uima_time::jiff::{RoundMode, Timestamp, TimestampRound, Unit};

#[cfg(feature = "testing")]
pub mod contract;

/// The claims a JWT registers, which a payload can't hold.
const REGISTERED_CLAIMS: [&str; 7] = ["iss", "sub", "aud", "exp", "nbf", "iat", "jti"];

/// The `typ` of an access token (RFC 9068).
const TYP: &str = "at+jwt";

/// Signs and verifies a service's access tokens, which it issues to its users and
/// only it reads.
///
/// A token holds the service, the user, when it was issued and when it expires, and
/// beside them the fields of a payload the service defines, such as the user's
/// role. It stays valid until it expires, even after the user's role changes or
/// they sign out, so it lasts a short time.
///
/// A token says it is an access token with the `typ` `at+jwt` (RFC 9068), and only
/// such a token verifies, so another kind of token signed with the same key, such
/// as for a password reset, doesn't pass for one as long as it has another `typ`.
#[uima_port_macro::has_port]
pub trait AccessTokenKey: Send + Sync {
    /// A token for `subject`, such as the user's id, with `payload`'s fields, issued at
    /// `now` to the second.
    ///
    /// # Errors
    ///
    /// Fails with [`SignError::EmptySubject`] when `subject` is empty,
    /// [`SignError::Payload`] or [`SignError::NotAnObject`] when `payload` doesn't
    /// serialize to a JSON object, and [`SignError::HasRegisteredClaim`] when it has a
    /// field named as a registered claim of a JWT, such as `aud`.
    ///
    /// # Panics
    ///
    /// When the token would expire past the year 9999, which only a broken clock gives.
    fn sign<P: Serialize>(
        &self,
        subject: &str,
        payload: &P,
        now: Timestamp,
    ) -> Result<IssuedAccessToken, SignError>;

    /// The claims of `token`, checked to be signed by this service and not expired at
    /// `now`.
    ///
    /// `P` is read from the token's fields beside the registered claims, as serde reads
    /// a `#[serde(flatten)]` field, so it can't hold a `u128` or an `i128`, and its
    /// `#[serde(deny_unknown_fields)]` is ignored.
    ///
    /// # Errors
    ///
    /// Fails with [`VerifyError::Invalid`] when the token isn't one this service
    /// signed, or its payload isn't `P`, and with [`VerifyError::Expired`] when it is
    /// but has expired. There is no leeway past its expiry, so a user sends a token
    /// that has just expired again after a refresh.
    fn verify<P: DeserializeOwned>(
        &self,
        token: &str,
        now: Timestamp,
    ) -> Result<Claims<P>, VerifyError>;

    /// The claims of `token`, checked as [`verify`](Self::verify) does, but also taking
    /// a token that expired less than `grace` before `now`.
    ///
    /// For telling who sent a request, never for letting it in.
    ///
    /// # Errors
    ///
    /// Fails as [`verify`](Self::verify) does, except with [`VerifyError::Expired`]
    /// only once the token expired at least `grace` before `now`.
    fn verify_lapsed<P: DeserializeOwned>(
        &self,
        token: &str,
        now: Timestamp,
        grace: Duration,
    ) -> Result<Claims<P>, VerifyError>;
}

/// An [`AccessTokenKey`] for HS256 JWTs, signed with a secret.
#[derive(Clone)]
pub struct Hs256AccessTokenKey {
    encoding: EncodingKey,
    decoding: DecodingKey,
    validation: Validation,
    issuer: String,
    ttl: Duration,
}

impl Hs256AccessTokenKey {
    /// The key for tokens signed with `secret`, naming `issuer` as the service that
    /// issued them, each lasting `ttl`.
    #[expect(
        clippy::missing_panics_doc,
        reason = "U-DOC-SECTIONS: an AccessTokenSecret is never empty, so only a bug can panic"
    )]
    pub fn new(secret: AccessTokenSecret, issuer: impl Into<String>, ttl: AccessTtl) -> Self {
        let issuer = issuer.into();
        let key = secret.expose().as_bytes();

        let mut validation = Validation::new(Algorithm::HS256);
        validation.set_issuer(&[&issuer]);
        // `verify` checks the expiry itself, against the time it is given.
        validation.validate_exp = false;

        Self {
            encoding: EncodingKey::from_secret(key).expect("an AccessTokenSecret is never empty"),
            decoding: DecodingKey::from_secret(key).expect("an AccessTokenSecret is never empty"),
            validation,
            issuer,
            ttl: ttl.get(),
        }
    }
}

impl AccessTokenKey for Hs256AccessTokenKey {
    fn sign<P: Serialize>(
        &self,
        subject: &str,
        payload: &P,
        now: Timestamp,
    ) -> Result<IssuedAccessToken, SignError> {
        if subject.is_empty() {
            return Err(SignError::EmptySubject);
        }

        let Value::Object(fields) = serde_json::to_value(payload).map_err(SignError::Payload)?
        else {
            return Err(SignError::NotAnObject);
        };

        if let Some(name) = REGISTERED_CLAIMS
            .iter()
            .find(|name| fields.contains_key(**name))
        {
            return Err(SignError::HasRegisteredClaim(name));
        }

        let claims = RawClaims {
            iss: self.issuer.clone(),
            sub: subject.to_owned(),
            iat: whole_second(now),
            exp: whole_second(now + self.ttl),
            payload: fields,
        };

        let mut header = Header::new(Algorithm::HS256);
        header.typ = Some(TYP.to_owned());
        let token = jsonwebtoken::encode(&header, &claims, &self.encoding)
            .expect("HS256 signs any JSON object");

        Ok(IssuedAccessToken {
            token: Secret::new(token),
            expires_at: claims.exp,
        })
    }

    fn verify<P: DeserializeOwned>(
        &self,
        token: &str,
        now: Timestamp,
    ) -> Result<Claims<P>, VerifyError> {
        self.verify_lapsed(token, now, Duration::ZERO)
    }

    fn verify_lapsed<P: DeserializeOwned>(
        &self,
        token: &str,
        now: Timestamp,
        grace: Duration,
    ) -> Result<Claims<P>, VerifyError> {
        let decoded = jsonwebtoken::decode::<RawClaims<P>>(token, &self.decoding, &self.validation)
            .map_err(|_| VerifyError::Invalid)?;
        if !decoded.header.typ.as_deref().is_some_and(is_access_typ) {
            return Err(VerifyError::Invalid);
        }
        let claims = decoded.claims;

        // A grace reaching before the earliest time takes every token, which `exp + grace` would
        // overflow on.
        if now
            .checked_sub(grace)
            .is_ok_and(|start| start >= claims.exp)
        {
            return Err(VerifyError::Expired);
        }

        Ok(Claims {
            subject: claims.sub,
            payload: claims.payload,
            issued_at: claims.iat,
            expires_at: claims.exp,
        })
    }
}

/// Shows only the issuer and lifetime, since the keys sign tokens.
impl fmt::Debug for Hs256AccessTokenKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Hs256AccessTokenKey")
            .field("issuer", &self.issuer)
            .field("ttl", &self.ttl)
            .finish_non_exhaustive()
    }
}

uima_core::duration!(
    /// How long an access token lasts, within
    /// [`AccessTtl::MIN`]`..=`[`AccessTtl::MAX`].
    ///
    /// The shortest is a second, the unit of a token's times. The longest is a day,
    /// since a token can't be taken back before it expires. A token's times are whole
    /// seconds, rounded down, so it lasts up to a second less than its ttl.
    ///
    /// A constant one comes from [`from_secs`](Self::from_secs), and one read from
    /// config from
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
    /// The key a service signs its tokens with, 32 to 1024 visible ASCII characters,
    /// such as `openssl rand -base64 48` gives, with the whitespace around them
    /// trimmed.
    pub AccessTokenSecret,
    len = 32..=1024,
    chars = |c| c.is_ascii_graphic(),
);

/// A token [`AccessTokenKey::sign`] issued.
#[derive(Debug)]
pub struct IssuedAccessToken {
    /// The token, for the user to send back.
    pub token: Secret<String>,
    /// When it expires, to the second.
    pub expires_at: Timestamp,
}

/// What a token [`AccessTokenKey::verify`] verified holds.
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

/// Why [`AccessTokenKey::sign`] couldn't sign a payload.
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
    HasRegisteredClaim(&'static str),
}

/// Why [`AccessTokenKey::verify`] refused a token.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum VerifyError {
    /// This service didn't sign it, it isn't a JWT, or its payload isn't the one
    /// expected.
    #[error("the token is invalid")]
    Invalid,
    /// This service signed it, but it has expired, or for
    /// [`verify_lapsed`](AccessTokenKey::verify_lapsed) it expired at least its grace
    /// ago.
    #[error("the token has expired")]
    Expired,
}

/// The claims as they are in the token, with its times in whole seconds.
#[derive(Serialize, Deserialize)]
struct RawClaims<P> {
    iss: String,
    sub: String,
    #[serde(with = "uima_time::jiff::fmt::serde::timestamp::second::required")]
    iat: Timestamp,
    #[serde(with = "uima_time::jiff::fmt::serde::timestamp::second::required")]
    exp: Timestamp,
    #[serde(flatten)]
    payload: P,
}

/// `time` rounded down to a whole second, as a token holds it.
fn whole_second(time: Timestamp) -> Timestamp {
    time.round(
        TimestampRound::new()
            .smallest(Unit::Second)
            .mode(RoundMode::Floor),
    )
    .expect("a timestamp rounds down to a whole second")
}

/// Whether `typ` is [`TYP`], as a media type is compared, with or without its
/// `application/` (RFC 7515, section 4.1.9).
fn is_access_typ(typ: &str) -> bool {
    let subtype = match typ.split_at_checked("application/".len()) {
        Some((prefix, subtype)) if prefix.eq_ignore_ascii_case("application/") => subtype,
        _ => typ,
    };
    subtype.eq_ignore_ascii_case(TYP)
}

/// What tests need, behind the `testing` feature.
#[cfg(any(test, feature = "testing"))]
pub mod testing {
    use super::*;

    /// An [`Hs256AccessTokenKey`] with a fixed secret, issuer and TTL, for a test's
    /// context, which often needs a `Default` one.
    ///
    /// Never use it outside tests.
    ///
    /// ```
    /// use uima_auth::jwt::AccessTokenKey as _;
    /// use uima_auth::jwt::testing::TestAccessTokenKey;
    /// use uima_time::jiff::Timestamp;
    ///
    /// let key = TestAccessTokenKey::default();
    /// let now = Timestamp::now();
    /// let issued = key.sign("user-7", &serde_json::json!({}), now)?;
    /// let claims = key.verify::<serde_json::Value>(issued.token.expose(), now)?;
    /// assert_eq!(claims.subject, "user-7");
    /// # Ok::<_, Box<dyn std::error::Error>>(())
    /// ```
    #[derive(Debug, Clone)]
    pub struct TestAccessTokenKey(Hs256AccessTokenKey);

    impl TestAccessTokenKey {
        /// How long its tokens last.
        pub const TTL: Duration = Duration::from_secs(60 * 60);
    }

    impl Default for TestAccessTokenKey {
        fn default() -> Self {
            let secret = AccessTokenSecret::new("test-only-access-secret-0123456789")
                .expect("a valid secret");
            let ttl = AccessTtl::new(Self::TTL).expect("a valid TTL");
            Self(Hs256AccessTokenKey::new(secret, "test", ttl))
        }
    }

    impl AccessTokenKey for TestAccessTokenKey {
        fn sign<P: Serialize>(
            &self,
            subject: &str,
            payload: &P,
            now: Timestamp,
        ) -> Result<IssuedAccessToken, SignError> {
            self.0.sign(subject, payload, now)
        }

        fn verify<P: DeserializeOwned>(
            &self,
            token: &str,
            now: Timestamp,
        ) -> Result<Claims<P>, VerifyError> {
            self.0.verify(token, now)
        }

        fn verify_lapsed<P: DeserializeOwned>(
            &self,
            token: &str,
            now: Timestamp,
            grace: Duration,
        ) -> Result<Claims<P>, VerifyError> {
            self.0.verify_lapsed(token, now, grace)
        }
    }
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
    /// `now` in whole seconds.
    const NOW: i64 = 1_796_464_800;

    #[derive(Debug, PartialEq, Serialize, Deserialize)]
    struct Access {
        role: String,
    }

    fn key() -> Hs256AccessTokenKey {
        Hs256AccessTokenKey::new(AccessTokenSecret::new(SECRET).unwrap(), "sowah", TTL)
    }

    fn member() -> Access {
        Access {
            role: "member".into(),
        }
    }

    /// 2026-12-05 10:00:00.5 UTC, half a second past, so a test sees the token's whole
    /// seconds.
    fn now() -> Timestamp {
        Timestamp::from_millisecond(NOW * 1000 + 500).unwrap()
    }

    /// An access token holding `claims`, signed with the test's secret, as only a
    /// holder of the key can.
    fn mint(algorithm: Algorithm, claims: &Value) -> String {
        mint_typed(algorithm, Some(TYP), claims)
    }

    /// A token of `typ` holding `claims`, signed with the test's secret.
    fn mint_typed(algorithm: Algorithm, typ: Option<&str>, claims: &Value) -> String {
        let key = EncodingKey::from_secret(SECRET.as_bytes()).unwrap();
        let mut header = Header::new(algorithm);
        header.typ = typ.map(str::to_owned);
        jsonwebtoken::encode(&header, claims, &key).unwrap()
    }

    /// The claims `key().sign("user-7", &member(), now())` gives.
    fn claims() -> Value {
        json!({ "iss": "sowah", "sub": "user-7", "iat": NOW, "exp": NOW + 3600, "role": "member" })
    }

    #[test]
    fn a_secret_is_long_visible_ascii() {
        check!(AccessTokenSecret::new(SECRET).is_ok());
        check!(AccessTokenSecret::new(&SECRET[..32]).is_ok());
        check!(AccessTokenSecret::new("a".repeat(1024)).is_ok());

        let short = AccessTokenSecret::new(&SECRET[..31]).unwrap_err();
        check!(short.to_string() == "AccessTokenSecret must have at least 32 characters");
        let long = AccessTokenSecret::new("a".repeat(1025)).unwrap_err();
        check!(long.to_string() == "AccessTokenSecret must have at most 1024 characters");
        for secret in [
            format!("a b{SECRET}"),
            format!("{SECRET}é"),
            format!("{SECRET}\t-"),
        ] {
            let error = AccessTokenSecret::new(&secret).unwrap_err();
            check!(error.to_string() == "AccessTokenSecret has a character that isn't allowed");
        }
        let padded = AccessTokenSecret::new(format!(" {SECRET}\n")).unwrap();
        check!(padded.expose() == SECRET);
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
        let key = key();

        let issued = key.sign("user-7", &member(), now()).unwrap();
        let claims = key
            .verify::<Access>(issued.token.expose(), now() + Duration::from_secs(60))
            .unwrap();

        check!(claims.subject == "user-7");
        check!(claims.payload == member());
        check!(claims.issued_at == Timestamp::from_second(NOW).unwrap());
        check!(claims.expires_at == claims.issued_at + TTL.get());
        check!(issued.expires_at == claims.expires_at);
    }

    #[test]
    fn a_token_holds_its_payload_beside_the_registered_claims() {
        let issued = key().sign("user-7", &member(), now()).unwrap();

        let token = issued.token.expose().as_str();
        let body: Value = jsonwebtoken::dangerous::insecure_decode_claims(token).unwrap();
        check!(body == claims());
    }

    // A map payload holding only the service's fields can be signed again.
    #[test]
    fn a_map_payload_holds_only_the_service_s_fields() {
        let key = key();
        let issued = key.sign("user-7", &member(), now()).unwrap();

        let claims = key
            .verify::<Map<String, Value>>(issued.token.expose(), now())
            .unwrap();

        check!(Value::Object(claims.payload.clone()) == json!({ "role": "member" }));
        check!(key.sign("user-7", &claims.payload, now()).is_ok());
    }

    #[test]
    fn a_token_expires_after_its_ttl() {
        let key = key();
        let issued = key.sign("user-7", &member(), now()).unwrap();
        let token = issued.token.expose().as_str();
        let expires_at = issued.expires_at;

        let last = expires_at - Duration::from_micros(1);
        check!(key.verify::<Access>(token, last).is_ok());
        let error = key.verify::<Access>(token, expires_at).unwrap_err();
        check!(error == VerifyError::Expired);
        check!(error.to_string() == "the token has expired");
        let later = expires_at + Duration::from_secs(30 * 24 * 60 * 60);
        assert!(let Err(VerifyError::Expired) = key.verify::<Access>(token, later));
    }

    #[test]
    fn a_lapsed_token_verifies_within_its_grace() {
        const GRACE: Duration = Duration::from_secs(30 * 24 * 60 * 60);
        let key = key();
        let issued = key.sign("user-7", &member(), now()).unwrap();
        let token = issued.token.expose().as_str();
        let expires_at = issued.expires_at;

        check!(key.verify_lapsed::<Access>(token, now(), GRACE).is_ok());
        let lapsed = key
            .verify_lapsed::<Access>(token, expires_at, GRACE)
            .unwrap();
        check!(lapsed.subject == "user-7");
        check!(lapsed.payload == member());
        check!(lapsed.expires_at == expires_at);
        let last = expires_at + GRACE - Duration::from_micros(1);
        check!(key.verify_lapsed::<Access>(token, last, GRACE).is_ok());

        let error = key.verify_lapsed::<Access>(token, expires_at + GRACE, GRACE);
        check!(let Err(VerifyError::Expired) = error);
        // No grace is `verify`.
        let error = key.verify_lapsed::<Access>(token, expires_at, Duration::ZERO);
        check!(let Err(VerifyError::Expired) = error);
        // A grace reaching before the earliest time takes every token this key signed, whether
        // `now - grace` is out of range or the grace itself is.
        for grace in [Duration::from_secs(i64::MAX as u64), Duration::MAX] {
            let forever = key.verify_lapsed::<Access>(token, expires_at, grace);
            check!(forever.is_ok(), "{grace:?}");
        }
    }

    // The times round down, even for a ttl that isn't whole seconds.
    #[test]
    fn a_token_s_times_are_whole_seconds() {
        check!(now().subsec_nanosecond() != 0);
        let ttl = AccessTtl::new(Duration::from_millis(1600)).unwrap();
        let key = Hs256AccessTokenKey::new(AccessTokenSecret::new(SECRET).unwrap(), "sowah", ttl);

        let issued = key.sign("user-7", &member(), now()).unwrap();
        let claims = key.verify::<Access>(issued.token.expose(), now()).unwrap();

        check!(claims.issued_at == Timestamp::from_second(NOW).unwrap());
        check!(issued.expires_at == Timestamp::from_second(NOW + 2).unwrap());
        check!(claims.expires_at == issued.expires_at);

        // Down even just before the next second.
        let late = Timestamp::from_millisecond(NOW * 1000 + 999).unwrap();
        let issued = key.sign("user-7", &member(), late).unwrap();
        let claims = key.verify::<Access>(issued.token.expose(), late).unwrap();

        check!(claims.issued_at == Timestamp::from_second(NOW).unwrap());
        check!(issued.expires_at == Timestamp::from_second(NOW + 2).unwrap());

        // Rounded down before 1970 too, so a token isn't issued after its `now`.
        let before_1970 = Timestamp::from_millisecond(-1500).unwrap();
        let issued = key.sign("user-7", &member(), before_1970).unwrap();
        let claims = key
            .verify::<Access>(issued.token.expose(), before_1970)
            .unwrap();

        check!(claims.issued_at == Timestamp::from_second(-2).unwrap());
        check!(issued.expires_at == Timestamp::from_second(0).unwrap());
    }

    #[test]
    fn a_token_from_elsewhere_is_invalid() {
        let key = key();
        let other_issuer =
            Hs256AccessTokenKey::new(AccessTokenSecret::new(SECRET).unwrap(), "nova-el", TTL);
        let other_key = Hs256AccessTokenKey::new(
            AccessTokenSecret::new(SECRET.to_uppercase()).unwrap(),
            "sowah",
            TTL,
        );
        let issued = key.sign("user-7", &member(), now()).unwrap();
        let token = issued.token.expose().as_str();
        let (head, _) = token.rsplit_once('.').unwrap();
        let forged = format!("{head}.AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA");
        let (_, rest) = token.split_once('.').unwrap();
        // {"alg":"none","typ":"JWT"}, which a careless verifier takes unsigned.
        let unsigned = format!("eyJhbGciOiJub25lIiwidHlwIjoiSldUIn0.{rest}");
        // Signed with the key, but not as HS256.
        let hs384 = mint(Algorithm::HS384, &claims());
        let hs512 = mint(Algorithm::HS512, &claims());
        // Signed with the key, but for an audience, which `sign` never gives.
        let mut for_audience = claims();
        for_audience["aud"] = json!("sowah");
        let for_audience = mint(Algorithm::HS256, &for_audience);

        for (verifier, token) in [
            (&other_issuer, token),
            (&other_key, token),
            (&key, forged.as_str()),
            (&key, unsigned.as_str()),
            (&key, hs384.as_str()),
            (&key, hs512.as_str()),
            (&key, for_audience.as_str()),
            (&key, "not-a-token"),
            (&key, ""),
        ] {
            let result = verifier.verify::<Access>(token, now());
            check!(let Err(VerifyError::Invalid) = result, "{token}");
            let result = verifier.verify_lapsed::<Access>(token, now(), Duration::MAX);
            check!(let Err(VerifyError::Invalid) = result, "lapsed {token}");
        }
        check!(VerifyError::Invalid.to_string() == "the token is invalid");
        // Expired as well as signed elsewhere is still invalid, not expired.
        let late = issued.expires_at + Duration::from_secs(1);
        check!(let Err(VerifyError::Invalid) = other_key.verify::<Access>(token, late));
    }

    #[test]
    fn a_signed_token_says_it_is_an_access_token() {
        let issued = key().sign("user-7", &member(), now()).unwrap();
        let header = jsonwebtoken::decode_header(issued.token.expose()).unwrap();
        check!(header.typ.as_deref() == Some("at+jwt"));
    }

    #[test]
    fn only_a_token_typed_as_an_access_token_verifies() {
        for typ in [
            "at+jwt",
            "AT+JWT",
            "application/at+jwt",
            "Application/At+Jwt",
        ] {
            let token = mint_typed(Algorithm::HS256, Some(typ), &claims());
            check!(key().verify::<Access>(&token, now()).is_ok(), "{typ}");
        }

        // Another kind of token signed with the same key, such as for a password reset.
        let others = [
            None,
            Some("JWT"),
            Some("reset+jwt"),
            Some("at+jwt2"),
            Some("application/jwt"),
            Some("xpplication/at+jwt"),
            Some(""),
        ];
        for typ in others {
            let token = mint_typed(Algorithm::HS256, typ, &claims());
            let result = key().verify::<Access>(&token, now());
            check!(let Err(VerifyError::Invalid) = result, "{typ:?}");
            let result = key().verify_lapsed::<Access>(&token, now(), Duration::MAX);
            check!(let Err(VerifyError::Invalid) = result, "lapsed {typ:?}");
        }
    }

    // A token missing a registered claim is invalid even signed with the key, and so
    // is one with an `iss` that isn't the service's name alone.
    #[test]
    fn a_token_without_its_registered_claims_is_invalid() {
        let key = key();
        check!(
            key.verify::<Access>(&mint(Algorithm::HS256, &claims()), now())
                .is_ok()
        );

        for name in ["iss", "sub", "iat", "exp"] {
            let mut claims = claims();
            claims.as_object_mut().unwrap().remove(name);
            let result = key.verify::<Access>(&mint(Algorithm::HS256, &claims), now());
            check!(let Err(VerifyError::Invalid) = result, "without {name}");
        }
        for name in ["iat", "exp"] {
            let mut claims = claims();
            claims[name] = json!(i64::MAX);
            let result = key.verify::<Access>(&mint(Algorithm::HS256, &claims), now());
            check!(let Err(VerifyError::Invalid) = result, "{name} out of range");
        }
        let mut claims = claims();
        claims["iss"] = json!(["nova-el", "sowah"]);
        let result = key.verify::<Access>(&mint(Algorithm::HS256, &claims), now());
        check!(let Err(VerifyError::Invalid) = result);
    }

    #[test]
    fn sign_refuses_a_payload_that_isn_t_a_json_object_of_its_own_fields() {
        #[derive(Serialize)]
        struct Sneaky {
            exp: u64,
        }
        let key = key();

        for name in ["iss", "sub", "aud", "exp", "nbf", "iat", "jti"] {
            let payload = json!({ name: 1 });
            let error = key.sign("user-7", &payload, now()).unwrap_err();
            check!(error.to_string() == format!("the payload has the registered claim `{name}`"));
        }
        let error = key.sign("user-7", &Sneaky { exp: 1 }, now()).unwrap_err();
        check!(let SignError::HasRegisteredClaim("exp") = error);
        let error = key.sign("user-7", &7, now()).unwrap_err();
        check!(error.to_string() == "the payload isn't a JSON object");
        let unserializable = HashMap::from([((1, 2), 3)]);
        let error = key.sign("user-7", &unserializable, now()).unwrap_err();
        check!(error.to_string() == "failed to serialize the payload");
        check!(std::error::Error::source(&error).is_some());
        check!(let SignError::Payload(_) = error);
        let error = key.sign("", &member(), now()).unwrap_err();
        check!(error.to_string() == "the subject is empty");
        check!(key.sign("user-7", &json!({}), now()).is_ok());
    }

    #[test]
    fn the_key_and_token_stay_out_of_debug() {
        let issued = key().sign("user-7", &member(), now()).unwrap();

        check!(
            format!("{:?}", key()) == r#"Hs256AccessTokenKey { issuer: "sowah", ttl: 3600s, .. }"#
        );
        check!(!format!("{issued:?}").contains(issued.token.expose().as_str()));
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    async fn the_keys_pass_the_contract() {
        contract::run_all(async || key()).await;
        contract::run_all(async || testing::TestAccessTokenKey::default()).await;
    }

    /// How a `Broken` key gets the port wrong, if at all.
    #[cfg(feature = "testing")]
    #[derive(Debug, Clone, Copy)]
    enum Break {
        /// Breaks nothing.
        Nothing,
        /// Trims the spaces around a subject that isn't blank.
        TrimsSubject,
        /// Rounds a token's times up to the whole second, not down.
        RoundsTimesUp,
        /// In `verify`, takes a token less than a second past its expiry.
        Leeway,
        /// In `verify`, reports an expired token as `Invalid`, not `Expired`.
        ReportsExpiredAsInvalid,
        /// In `verify_lapsed` with a grace, reports a token past it as `Invalid`, not
        /// `Expired`.
        ReportsPastGraceAsInvalid,
        /// In `verify_lapsed` with no grace, reports an expired token as `Invalid`, not
        /// `Expired`.
        ReportsNoGraceExpiryAsInvalid,
        /// Puts a field of its own in every object it signs.
        AddsAField,
        /// Reports an empty subject as `NotAnObject`, not `EmptySubject`.
        ReportsEmptySubjectAsNotAnObject,
        /// Refuses a blank subject as `EmptySubject`.
        RefusesBlankSubject,
        /// Reports a payload that isn't an object as `EmptySubject`, not `NotAnObject`.
        ReportsNonObjectAsEmptySubject,
        /// Reports a payload that doesn't serialize as `NotAnObject`, not `Payload`.
        ReportsUnserializableAsNotAnObject,
        /// Refuses an empty object as `NotAnObject`.
        RefusesEmptyObject,
        /// Signs a payload with this registered claim by dropping the field.
        AcceptsClaim(&'static str),
        /// Names `iss` as the registered claim, whichever it was.
        MisnamesClaim,
        /// Signs at `Timestamp::MAX` as at `NOW`, not panicking.
        SignsPastYear9999,
        /// In `verify`, reports a token it didn't sign as `Expired`, not `Invalid`.
        ReportsForgedAsExpired,
        /// In `verify_lapsed`, reports a token it didn't sign as `Expired`, not `Invalid`.
        ReportsForgedLapsedAsExpired,
        /// In `verify`, reports a signed token whose payload isn't `P` as `Expired`, not
        /// `Invalid`.
        ReportsWrongPayloadAsExpired,
    }

    #[cfg(feature = "testing")]
    impl Break {
        /// Every way the test key breaks but [`Break::AcceptsClaim`], which the test makes
        /// for each registered claim.
        const ALL: &[Self] = &[
            Break::TrimsSubject,
            Break::RoundsTimesUp,
            Break::Leeway,
            Break::ReportsExpiredAsInvalid,
            Break::ReportsPastGraceAsInvalid,
            Break::ReportsNoGraceExpiryAsInvalid,
            Break::AddsAField,
            Break::ReportsEmptySubjectAsNotAnObject,
            Break::RefusesBlankSubject,
            Break::ReportsNonObjectAsEmptySubject,
            Break::ReportsUnserializableAsNotAnObject,
            Break::RefusesEmptyObject,
            Break::MisnamesClaim,
            Break::SignsPastYear9999,
            Break::ReportsForgedAsExpired,
            Break::ReportsForgedLapsedAsExpired,
            Break::ReportsWrongPayloadAsExpired,
        ];

        /// The one contract case this break fails.
        fn fails(self) -> &'static str {
            match self {
                Self::Nothing => unreachable!("the contract passes `Nothing`"),
                Self::TrimsSubject => "a_signed_token_verifies_with_its_claims",
                Self::RoundsTimesUp => "a_token_s_times_are_whole_seconds_down",
                Self::Leeway | Self::ReportsExpiredAsInvalid => "a_token_expires_with_no_leeway",
                Self::ReportsPastGraceAsInvalid | Self::ReportsNoGraceExpiryAsInvalid => {
                    "a_lapsed_token_verifies_within_its_grace"
                }
                Self::AddsAField => "a_map_payload_holds_only_the_payload_s_fields",
                Self::ReportsEmptySubjectAsNotAnObject
                | Self::RefusesBlankSubject
                | Self::ReportsNonObjectAsEmptySubject
                | Self::ReportsUnserializableAsNotAnObject
                | Self::RefusesEmptyObject
                | Self::AcceptsClaim(_)
                | Self::MisnamesClaim => "sign_refuses_what_a_token_can_t_hold",
                Self::SignsPastYear9999 => "sign_panics_past_the_year_9999",
                Self::ReportsForgedAsExpired | Self::ReportsForgedLapsedAsExpired => {
                    "a_token_not_signed_by_the_key_is_invalid"
                }
                Self::ReportsWrongPayloadAsExpired => "a_token_whose_payload_is_not_p_is_invalid",
            }
        }
    }

    /// The HS256 key broken as `breaks` says.
    #[cfg(feature = "testing")]
    struct Broken {
        key: Hs256AccessTokenKey,
        breaks: Break,
    }

    #[cfg(feature = "testing")]
    impl AccessTokenKey for Broken {
        fn sign<P: Serialize>(
            &self,
            subject: &str,
            payload: &P,
            now: Timestamp,
        ) -> Result<IssuedAccessToken, SignError> {
            let subject = match self.breaks {
                Break::TrimsSubject if !subject.trim().is_empty() => subject.trim(),
                Break::ReportsEmptySubjectAsNotAnObject if subject.is_empty() => {
                    return Err(SignError::NotAnObject);
                }
                Break::RefusesBlankSubject if subject.trim().is_empty() => {
                    return Err(SignError::EmptySubject);
                }
                _ => subject,
            };
            let now = match self.breaks {
                // Near `Timestamp::MAX`, `now` is left for the key, which panics there as it should.
                Break::RoundsTimesUp => now
                    .checked_add(Duration::from_nanos(999_999_999))
                    .unwrap_or(now),
                Break::SignsPastYear9999 if now == Timestamp::MAX => {
                    Timestamp::from_second(NOW).unwrap()
                }
                _ => now,
            };
            let mut payload = match serde_json::to_value(payload) {
                Ok(payload) => payload,
                Err(_) if matches!(self.breaks, Break::ReportsUnserializableAsNotAnObject) => {
                    return Err(SignError::NotAnObject);
                }
                Err(error) => return Err(SignError::Payload(error)),
            };
            match (self.breaks, &mut payload) {
                (Break::ReportsNonObjectAsEmptySubject, payload) if !payload.is_object() => {
                    return Err(SignError::EmptySubject);
                }
                (Break::RefusesEmptyObject, Value::Object(fields)) if fields.is_empty() => {
                    return Err(SignError::NotAnObject);
                }
                (Break::AcceptsClaim(name), Value::Object(fields)) => {
                    fields.remove(name);
                }
                (Break::AddsAField, Value::Object(fields)) => {
                    fields.insert("extra".to_owned(), json!(true));
                }
                _ => {}
            }
            self.key
                .sign(subject, &payload, now)
                .map_err(|error| match (self.breaks, error) {
                    (Break::MisnamesClaim, SignError::HasRegisteredClaim(_)) => {
                        SignError::HasRegisteredClaim("iss")
                    }
                    (_, error) => error,
                })
        }

        fn verify<P: DeserializeOwned>(
            &self,
            token: &str,
            now: Timestamp,
        ) -> Result<Claims<P>, VerifyError> {
            let verified = match self.breaks {
                Break::Leeway => self.key.verify_lapsed(token, now, Duration::from_secs(1)),
                _ => self.key.verify(token, now),
            };
            match (self.breaks, verified) {
                (Break::ReportsExpiredAsInvalid, Err(VerifyError::Expired)) => {
                    Err(VerifyError::Invalid)
                }
                (Break::ReportsWrongPayloadAsExpired, Err(VerifyError::Invalid))
                    if self.signed(token) =>
                {
                    Err(VerifyError::Expired)
                }
                (Break::ReportsForgedAsExpired, Err(VerifyError::Invalid))
                    if !self.signed(token) =>
                {
                    Err(VerifyError::Expired)
                }
                (_, verified) => verified,
            }
        }

        fn verify_lapsed<P: DeserializeOwned>(
            &self,
            token: &str,
            now: Timestamp,
            grace: Duration,
        ) -> Result<Claims<P>, VerifyError> {
            match (self.breaks, self.key.verify_lapsed(token, now, grace)) {
                (Break::ReportsPastGraceAsInvalid, Err(VerifyError::Expired))
                    if !grace.is_zero() =>
                {
                    Err(VerifyError::Invalid)
                }
                (Break::ReportsNoGraceExpiryAsInvalid, Err(VerifyError::Expired))
                    if grace.is_zero() =>
                {
                    Err(VerifyError::Invalid)
                }
                (Break::ReportsForgedLapsedAsExpired, Err(VerifyError::Invalid))
                    if !self.signed(token) =>
                {
                    Err(VerifyError::Expired)
                }
                (_, verified) => verified,
            }
        }
    }

    #[cfg(feature = "testing")]
    impl Broken {
        /// Whether the key signed `token` as an access token of its issuer, whatever its
        /// payload and times.
        fn signed(&self, token: &str) -> bool {
            self.key
                .verify_lapsed::<Map<String, Value>>(token, Timestamp::MIN, Duration::ZERO)
                .is_ok()
        }
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    async fn the_contract_passes_an_unbroken_key_and_fails_each_break_in_its_case() {
        contract::run_all(async || Broken {
            key: key(),
            breaks: Break::Nothing,
        })
        .await;

        for breaks in Break::ALL
            .iter()
            .copied()
            .chain(REGISTERED_CLAIMS.map(Break::AcceptsClaim))
        {
            let report = contract::report_all(async move || Broken { key: key(), breaks }).await;

            check!(
                report.failed() == [breaks.fails()],
                "{breaks:?}: {report:?}"
            );
        }
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    async fn run_all_panics_on_a_broken_key() {
        let ran = tokio::spawn(contract::run_all(async || Broken {
            key: key(),
            breaks: Break::ALL[0],
        }))
        .await;

        check!(ran.is_err_and(|error| error.is_panic()));
    }

    #[test]
    fn the_test_key_s_tokens_last_its_ttl_and_need_it() {
        use testing::TestAccessTokenKey;

        let test_key = TestAccessTokenKey::default();
        let issued = test_key.sign("user-7", &member(), now()).unwrap();
        let token = issued.token.expose();

        let last = now() + TestAccessTokenKey::TTL - Duration::from_secs(1);
        check!(test_key.verify::<Access>(token, last).is_ok());
        let error = test_key.verify::<Access>(token, last + Duration::from_secs(1));
        assert!(let Err(VerifyError::Expired) = error);
        assert!(let Err(VerifyError::Invalid) = key().verify::<Access>(token, now()));
    }
}
