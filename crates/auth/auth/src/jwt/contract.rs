//! The cases an [`AccessTokenKey`] passes, run by each adapter.

use std::collections::HashMap;
use std::panic::AssertUnwindSafe;

use serde_json::{Map, json};
use uima_testing::{Cases, Report, assert, check};

use super::*;

/// [`now`] in whole seconds.
const NOW: i64 = 1_796_464_800;

const MICRO: Duration = Duration::from_micros(1);

/// A month, longer than any access token lasts.
const MONTH: Duration = Duration::from_secs(30 * 24 * 60 * 60);

/// Runs every case, each on its own key from `isolated`.
///
/// # Panics
///
/// When any case fails, once every case has run, listing each failed one.
pub async fn run_all<C: HasAccessTokenKey>(isolated: impl AsyncFn() -> C) {
    report_all(isolated).await.assert_all_passed();
}

/// Runs every case as [`run_all`] does, and reports each one's outcome rather than
/// failing.
pub(crate) async fn report_all<C: HasAccessTokenKey>(isolated: impl AsyncFn() -> C) -> Report {
    let mut cases = Cases::new(&isolated);
    cases.run(a_signed_token_verifies_with_its_claims).await;
    cases.run(a_token_s_times_are_whole_seconds_down).await;
    cases.run(a_token_expires_with_no_leeway).await;
    cases.run(a_lapsed_token_verifies_within_its_grace).await;
    cases
        .run(a_map_payload_holds_only_the_payload_s_fields)
        .await;
    cases.run(sign_refuses_what_a_token_can_t_hold).await;
    cases.run(sign_panics_past_the_year_9999).await;
    cases.run(a_token_not_signed_by_the_key_is_invalid).await;
    cases.run(a_token_whose_payload_is_not_p_is_invalid).await;
    cases.into_report()
}

async fn a_signed_token_verifies_with_its_claims<C: HasAccessTokenKey>(
    ctx: &C,
) -> anyhow::Result<()> {
    let key = ctx.access_token_key();
    // Kept as given, spaces and all.
    let issued = key.sign(" user 7 ", &member(), now())?;

    let claims = key.verify::<Access>(issued.token.expose(), now())?;
    check!(claims.subject == " user 7 ");
    check!(claims.payload == member());
    check!(claims.expires_at == issued.expires_at);
    check!(claims.issued_at < claims.expires_at);
    // Its claims stay the same however often, and whenever, it is verified.
    let again = key.verify::<Access>(issued.token.expose(), issued.expires_at - MICRO)?;
    check!((again.subject, again.issued_at) == (claims.subject, claims.issued_at));
    Ok(())
}

async fn a_token_s_times_are_whole_seconds_down<C: HasAccessTokenKey>(
    ctx: &C,
) -> anyhow::Result<()> {
    let key = ctx.access_token_key();

    // Down even just before the next second, and before 1970 too, so a token isn't
    // issued after its `now`.
    for (now, second) in [
        (now(), NOW),
        (Timestamp::from_millisecond(NOW * 1000 + 999)?, NOW),
        (Timestamp::from_millisecond(-1500)?, -2),
    ] {
        let issued = key.sign("user-7", &member(), now)?;
        let claims = key.verify::<Access>(issued.token.expose(), now)?;

        check!(claims.issued_at == Timestamp::from_second(second)?, "{now}");
        check!(issued.expires_at.subsec_nanosecond() == 0, "{now}");
    }
    Ok(())
}

async fn a_token_expires_with_no_leeway<C: HasAccessTokenKey>(ctx: &C) -> anyhow::Result<()> {
    let key = ctx.access_token_key();
    let issued = key.sign("user-7", &member(), now())?;
    let token = issued.token.expose().as_str();
    let expires_at = issued.expires_at;

    check!(key.verify::<Access>(token, expires_at - MICRO).is_ok());
    for later in [expires_at, expires_at + MICRO, expires_at + MONTH] {
        check!(let Err(VerifyError::Expired) = key.verify::<Access>(token, later), "{later}");
    }
    Ok(())
}

async fn a_lapsed_token_verifies_within_its_grace<C: HasAccessTokenKey>(
    ctx: &C,
) -> anyhow::Result<()> {
    let key = ctx.access_token_key();
    let issued = key.sign("user-7", &member(), now())?;
    let token = issued.token.expose().as_str();
    let expires_at = issued.expires_at;

    for at in [now(), expires_at, expires_at + MONTH - MICRO] {
        let lapsed = key.verify_lapsed::<Access>(token, at, MONTH);
        assert!(let Ok(lapsed) = lapsed, "{at}");
        check!(lapsed.subject == "user-7");
        check!(lapsed.payload == member());
        check!(lapsed.expires_at == expires_at);
    }
    let error = key.verify_lapsed::<Access>(token, expires_at + MONTH, MONTH);
    check!(let Err(VerifyError::Expired) = error);
    // A grace is not rounded to whole seconds.
    let within = key.verify_lapsed::<Access>(token, expires_at + MONTH, MONTH + MICRO);
    check!(within.is_ok());
    // No grace is `verify`.
    let error = key.verify_lapsed::<Access>(token, expires_at, Duration::ZERO);
    check!(let Err(VerifyError::Expired) = error);
    // A grace reaching before the earliest time takes the token all the same.
    for grace in [Duration::from_secs(i64::MAX as u64), Duration::MAX] {
        let forever = key.verify_lapsed::<Access>(token, expires_at + MONTH, grace);
        check!(forever.is_ok(), "{grace:?}");
    }
    Ok(())
}

async fn a_map_payload_holds_only_the_payload_s_fields<C: HasAccessTokenKey>(
    ctx: &C,
) -> anyhow::Result<()> {
    let key = ctx.access_token_key();
    let issued = key.sign("user-7", &member(), now())?;

    let claims = key.verify::<Map<String, Value>>(issued.token.expose(), now())?;

    check!(Value::Object(claims.payload.clone()) == json!({ "role": "member", "team": 7 }));
    // So it can be signed again.
    check!(key.sign("user-7", &claims.payload, now()).is_ok());
    Ok(())
}

async fn sign_refuses_what_a_token_can_t_hold<C: HasAccessTokenKey>(ctx: &C) {
    let key = ctx.access_token_key();

    check!(let Err(SignError::EmptySubject) = key.sign("", &member(), now()));
    // Only an empty subject, as a blank one is kept as given.
    check!(key.sign(" ", &member(), now()).is_ok());
    check!(let Err(SignError::NotAnObject) = key.sign("user-7", &7, now()));
    let unserializable = HashMap::from([((1, 2), 3)]);
    check!(let Err(SignError::Payload(_)) = key.sign("user-7", &unserializable, now()));
    for name in REGISTERED_CLAIMS {
        let result = key.sign("user-7", &json!({ name: 1 }), now());
        assert!(let Err(SignError::HasRegisteredClaim(claim)) = result, "{name}");
        check!(claim == name);
    }
    check!(key.sign("user-7", &json!({}), now()).is_ok());
}

async fn sign_panics_past_the_year_9999<C: HasAccessTokenKey>(ctx: &C) {
    let key = ctx.access_token_key();

    let signed = std::panic::catch_unwind(AssertUnwindSafe(|| {
        key.sign("user-7", &member(), Timestamp::MAX)
    }));

    check!(signed.is_err());
}

async fn a_token_not_signed_by_the_key_is_invalid<C: HasAccessTokenKey>(
    ctx: &C,
) -> anyhow::Result<()> {
    let key = ctx.access_token_key();
    let issued = key.sign("user-7", &member(), now())?;
    let token = issued.token.expose().as_str();
    let tampered = tamper(token);
    // Its own header and claims, with a signature tampered with, or with none.
    let (signed, signature) = token.rsplit_once('.').expect("a JWT");
    let resigned = format!("{signed}.{}", tamper(signature));
    let unsigned = format!("{signed}.");

    for token in [
        tampered.as_str(),
        resigned.as_str(),
        unsigned.as_str(),
        "not-a-token",
        "",
    ] {
        for at in [now(), issued.expires_at + MONTH] {
            let result = key.verify::<Access>(token, at);
            check!(let Err(VerifyError::Invalid) = result, "{token} at {at}");
            let result = key.verify_lapsed::<Access>(token, at, Duration::MAX);
            check!(let Err(VerifyError::Invalid) = result, "lapsed {token} at {at}");
        }
    }
    Ok(())
}

async fn a_token_whose_payload_is_not_p_is_invalid<C: HasAccessTokenKey>(
    ctx: &C,
) -> anyhow::Result<()> {
    #[derive(Debug, Deserialize)]
    struct Staff {
        #[expect(dead_code, reason = "only deserialized")]
        badge: u32,
    }
    let key = ctx.access_token_key();
    let issued = key.sign("user-7", &member(), now())?;

    let result = key.verify::<Staff>(issued.token.expose(), now());

    check!(let Err(VerifyError::Invalid) = result);
    Ok(())
}

/// The payload the cases sign.
#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct Access {
    role: String,
    team: u32,
}

/// 2026-12-05 10:00:00.5 UTC, half a second past, so a case sees a token's whole
/// seconds.
fn now() -> Timestamp {
    Timestamp::from_millisecond(NOW * 1000 + 500).expect("a valid time")
}

fn member() -> Access {
    Access {
        role: "member".to_owned(),
        team: 7,
    }
}

/// `text` with the character in its middle changed, as a forger would.
fn tamper(text: &str) -> String {
    let mut chars: Vec<char> = text.chars().collect();
    let middle = chars.len() / 2;
    chars[middle] = if chars[middle] == 'A' { 'B' } else { 'A' };
    chars.into_iter().collect()
}
