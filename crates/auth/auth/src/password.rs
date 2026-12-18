//! [`PasswordHasher`], which hashes users' passwords with Argon2id and checks a
//! password against its hash.
//!
//! # Examples
//!
//! A service hashes a password when a user sets it, stores the hash, and checks the
//! password the user signs in with against it:
//!
//! ```
//! use uima_auth::password::{HashedPassword, Password, PasswordHasher, Verified};
//!
//! # #[derive(Debug)]
//! # struct WrongPassword;
//! # impl std::fmt::Display for WrongPassword {
//! #     fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
//! #         f.write_str("wrong password")
//! #     }
//! # }
//! # impl std::error::Error for WrongPassword {}
//! # struct Users;
//! # impl Users {
//! #     async fn replace_password_hash(&self, _old: &HashedPassword, _new: &HashedPassword) {}
//! # }
//! # #[tokio::main(flavor = "current_thread")]
//! # async fn main() -> Result<(), Box<dyn std::error::Error>> {
//! # let users = Users;
//! let hasher = PasswordHasher::new();
//! let hash = hasher.hash(&Password::new("correct horse")?).await;
//! let stored = hash.expose().to_owned();
//!
//! // Later, with the hash read back, or `None` when no user has that email.
//! let hash = HashedPassword::new(stored)?;
//! let typed = Password::new("correct horse")?;
//! match hasher.verify(&typed, Some(&hash)).await {
//!     Verified::Mismatch => return Err(WrongPassword.into()),
//!     Verified::Match => {}
//!     // Only where the user's hash is still the one checked, so a password changed since isn't
//!     // undone.
//!     Verified::Rehashed(new_hash) => users.replace_password_hash(&hash, &new_hash).await,
//! }
//! assert_eq!(hasher.verify(&typed, None).await, Verified::Mismatch);
//! # Ok(())
//! # }
//! ```

use std::fmt;
use std::num::NonZero;
use std::sync::Arc;

use argon2::password_hash::phc;
use argon2::{Algorithm, Argon2, Params, PasswordHasher as _, PasswordVerifier as _, Version};
use tokio::sync::Semaphore;
use unicode_normalization::UnicodeNormalization as _;

/// The most memory, in KiB, passes and lanes a [`HashedPassword`] may ask for, so a
/// foreign or tampered one can't make [`PasswordHasher::verify`] take gigabytes or
/// hours.
const MAX_M_COST: u32 = 64 * 1024;
const MAX_T_COST: u32 = 16;
const MAX_P_COST: u32 = 16;

/// The algorithm a hasher hashes with.
const ALGORITHM: Algorithm = Algorithm::Argon2id;
/// The Argon2 version a hasher hashes at.
const VERSION: Version = Version::V0x13;

/// Hashes passwords with Argon2id and checks a password against its hash, on
/// tokio's blocking threads, so a hash's tens of milliseconds don't hold up other
/// tasks.
///
/// It hashes as many passwords at once as the machine has CPUs, and the rest wait
/// their turn, so a burst of sign-ins takes neither Argon2's memory beyond that nor
/// every blocking thread. The limit is a hasher's and its clones', so a service
/// makes one and shares it.
///
/// It hashes and checks a password in its Unicode NFKC form, as NIST SP 800-63B
/// asks, so one password typed in different forms, such as full-width
/// `ＡＢＣ１２３` and `ABC123`, or a composed and a decomposed `é`, is one
/// password. A hash made elsewhere from a password as typed stops verifying when
/// NFKC changes the password, while an ASCII password is its own NFKC form, so its
/// hash verifies as before.
#[derive(Clone)]
pub struct PasswordHasher {
    inner: Arc<Inner>,
}

impl PasswordHasher {
    /// A hasher at OWASP's first recommended Argon2id parameters, 19 MiB of memory, 2
    /// passes and 1 lane.
    #[expect(
        clippy::missing_panics_doc,
        reason = "U-DOC-SECTIONS: the parameters are constants Argon2 takes, so only a bug can panic"
    )]
    pub fn new() -> Self {
        let params = Params::new(19 * 1024, 2, 1, None).expect("OWASP's parameters are valid");
        let cpus = std::thread::available_parallelism().map_or(1, NonZero::get);
        Self::with(params, cpus)
    }

    /// The hash of `password`, with a new random salt.
    ///
    /// # Panics
    ///
    /// When the OS can't give a random salt.
    pub async fn hash(&self, password: &Password) -> HashedPassword {
        let password = password.clone();

        self.blocking(move |argon| hash_with(argon, &password.normalized()))
            .await
    }

    /// Whether `password` is the one `hash` was made from, at the algorithm and
    /// parameters `hash` holds, so a hash from earlier parameters still verifies.
    ///
    /// On a match with a hash at other parameters than the hasher's, it also hashes
    /// `password` anew at the hasher's and gives that hash in [`Verified::Rehashed`].
    ///
    /// With no hash, such as for an email no user has, it checks `password` against a
    /// hash of its own and returns [`Verified::Mismatch`], taking as long as a wrong
    /// password against a hash at the hasher's parameters, so the time doesn't tell a
    /// caller whether the user exists.
    ///
    /// # Panics
    ///
    /// When it rehashes `password` and the OS can't give a random salt.
    pub async fn verify(&self, password: &Password, hash: Option<&HashedPassword>) -> Verified {
        let password = password.clone();
        let found = hash.is_some();
        let hash = hash.unwrap_or(&self.inner.missing).clone();

        self.blocking(move |argon| {
            let password = password.normalized();
            let matches = argon
                .verify_password(password.as_bytes(), hash.expose())
                .is_ok();
            if !(found && matches) {
                return Verified::Mismatch;
            }
            if is_at_other_parameters(argon, &hash) {
                Verified::Rehashed(hash_with(argon, &password))
            } else {
                Verified::Match
            }
        })
        .await
    }

    fn with(params: Params, at_once: usize) -> Self {
        // A hash of no password at the hasher's parameters, so checking against it takes as long
        // as checking against a user's.
        let missing = HashedPassword::new(format!(
            "$argon2id$v=19$m={},t={},p={}$c2FsdHNhbHRzYWx0${}",
            params.m_cost(),
            params.t_cost(),
            params.p_cost(),
            "A".repeat(43),
        ))
        .expect("the hasher's parameters make a valid hash");
        Self {
            inner: Arc::new(Inner {
                argon: Argon2::new(ALGORITHM, VERSION, params),
                missing,
                at_once: Arc::new(Semaphore::new(at_once)),
            }),
        }
    }

    /// `f`'s result, run on tokio's blocking threads once a turn is free, with its
    /// panic resumed here.
    async fn blocking<T: Send + 'static>(
        &self,
        f: impl FnOnce(&Argon2<'static>) -> T + Send + 'static,
    ) -> T {
        let inner = Arc::clone(&self.inner);
        let turn = Arc::clone(&self.inner.at_once)
            .acquire_owned()
            .await
            .expect("the hasher never closes its semaphore");

        tokio::task::spawn_blocking(move || {
            let _turn = turn;
            f(&inner.argon)
        })
        .await
        .unwrap_or_else(|error| std::panic::resume_unwind(error.into_panic()))
    }
}

impl Default for PasswordHasher {
    fn default() -> Self {
        Self::new()
    }
}

/// Shows only its Argon2id parameters, as the hashes it makes show them.
impl fmt::Debug for PasswordHasher {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let params = self.inner.argon.params();
        f.debug_struct("PasswordHasher")
            .field("m", &params.m_cost())
            .field("t", &params.t_cost())
            .field("p", &params.p_cost())
            .finish()
    }
}

/// Whether a password is the one a hash was made from.
#[must_use = "a sign-in must check the password matched, and store a rehash over the hash checked"]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verified {
    /// The password is the one the hash was made from, and the hash isn't at other
    /// parameters than the hasher's.
    Match,
    /// The password matched a hash at other parameters than the hasher's, and this is a
    /// new hash of it at the hasher's.
    ///
    /// Store it in the old one's place, only where the user's hash is still the one
    /// checked, so a password changed since isn't undone.
    ///
    /// Dropping it only leaves the user's hash at the old parameters.
    Rehashed(HashedPassword),
    /// The password isn't the one the hash was made from, or there was no hash.
    Mismatch,
}

uima_core::secret!(
    /// A password as the user typed it, 1 to 1024 characters of any kind, whitespace
    /// included.
    ///
    /// How short a new password may be is the service's rule.
    #[derive(serde::Deserialize)]
    #[serde(try_from = "String")]
    pub Password,
    len = 1..=1024,
    chars = |_| true,
    trim = false,
);

impl Password {
    /// The password in the form it is hashed in, Unicode NFKC.
    fn normalized(&self) -> String {
        self.expose().nfkc().collect()
    }
}

uima_core::secret!(
    /// An Argon2 hash of a password, as the PHC string the database keeps, such as
    /// `$argon2id$v=19$m=19456,t=2,p=1$<salt>$<hash>`, kept out of logs, since a leaked
    /// hash can be cracked offline.
    ///
    /// It is one [`PasswordHasher::verify`] can check, of at most 512 visible ASCII
    /// characters, with its version, a salt of at least 8 bytes, no key id, and at most
    /// 64 MiB of memory, 16 passes and 16 lanes.
    pub HashedPassword,
    len = 1..=512,
    chars = |c| c.is_ascii_graphic(),
    trim = false,
    rule: HashedPasswordErrorKind = check_phc,
);

/// What can be wrong with a [`HashedPassword`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HashedPasswordErrorKind {
    /// Not an Argon2 PHC string, such as bcrypt's, or one missing its version, salt or
    /// hash, with a salt or parameters Argon2 doesn't take, or with a key id, which
    /// needs a secret the hasher doesn't have.
    Malformed,
    /// It asks for more memory, passes or lanes than a hash may.
    TooCostly,
}

impl fmt::Display for HashedPasswordErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Malformed => f.write_str("isn't a well-formed Argon2 PHC string"),
            Self::TooCostly => write!(
                f,
                "asks for more than {} MiB of memory, {MAX_T_COST} passes or {MAX_P_COST} lanes",
                MAX_M_COST / 1024,
            ),
        }
    }
}

/// What tests need, behind the `testing` feature.
#[cfg(any(test, feature = "testing"))]
pub mod testing {
    use super::*;

    /// A hasher at Argon2's cheapest parameters, which hashes in a few milliseconds
    /// even in a debug build, with 64 turns, so tests running side by side seldom wait.
    ///
    /// Never use it outside tests.
    ///
    /// ```
    /// use uima_auth::password::{Password, Verified};
    /// use uima_auth::password::testing::fast_hasher;
    ///
    /// # #[tokio::main(flavor = "current_thread")]
    /// # async fn main() -> Result<(), uima_core::Invalid<Password>> {
    /// let hasher = fast_hasher();
    /// let password = Password::new("correct horse")?;
    /// let hash = hasher.hash(&password).await;
    /// assert_eq!(hasher.verify(&password, Some(&hash)).await, Verified::Match);
    /// # Ok(())
    /// # }
    /// ```
    #[expect(
        clippy::missing_panics_doc,
        reason = "U-DOC-SECTIONS: the parameters are constants Argon2 takes, so only a bug can panic"
    )]
    pub fn fast_hasher() -> PasswordHasher {
        let params = Params::new(8, 1, 1, None).expect("Argon2's least parameters");
        PasswordHasher::with(params, 64)
    }
}

struct Inner {
    argon: Argon2<'static>,
    /// A hash at `argon`'s parameters, for `verify` to check against when there is no
    /// hash.
    missing: HashedPassword,
    /// A permit for each hash that may run at once.
    at_once: Arc<Semaphore>,
}

/// The hash of `password` at `argon`'s parameters, with a new random salt.
fn hash_with(argon: &Argon2<'static>, password: &str) -> HashedPassword {
    // NFKC makes a character at most 18 characters, so a password is at most about 74 KB.
    let hash = argon
        .hash_password(password.as_bytes())
        .expect("the OS gives a salt, and Argon2 hashes a password of up to 4 GiB");
    HashedPassword(hash.to_string())
}

/// Whether `hash` is at other parameters than `argon`'s, its algorithm and version
/// included.
fn is_at_other_parameters(argon: &Argon2<'static>, hash: &HashedPassword) -> bool {
    let parsed = phc::PasswordHash::new(hash.expose()).expect("a HashedPassword parses");
    let params = Params::try_from(&parsed).expect("a HashedPassword has valid parameters");
    let own = argon.params();
    let own_len = own.output_len().unwrap_or(Params::DEFAULT_OUTPUT_LEN);

    parsed.algorithm != ALGORITHM.ident()
        || parsed.version != Some(VERSION.into())
        || params.m_cost() != own.m_cost()
        || params.t_cost() != own.t_cost()
        || params.p_cost() != own.p_cost()
        || params.output_len() != Some(own_len)
        || params.data() != own.data()
}

/// Whether `phc` is an Argon2 PHC string `verify` can check, within the most a hash
/// may cost.
fn check_phc(phc: &str) -> Result<(), HashedPasswordErrorKind> {
    use HashedPasswordErrorKind::{Malformed, TooCostly};

    // Parsing also takes only a salt of 8 to 48 bytes, as Argon2 does.
    let parsed = phc::PasswordHash::new(phc).map_err(|_| Malformed)?;
    Algorithm::new(parsed.algorithm).map_err(|_| Malformed)?;
    let version = parsed.version.ok_or(Malformed)?;
    Version::try_from(version).map_err(|_| Malformed)?;
    if parsed.salt.is_none() || parsed.hash.is_none() {
        return Err(Malformed);
    }

    let params = Params::try_from(&parsed).map_err(|_| Malformed)?;
    if !params.keyid().is_empty() {
        return Err(Malformed);
    }
    if params.m_cost() > MAX_M_COST || params.t_cost() > MAX_T_COST || params.p_cost() > MAX_P_COST
    {
        return Err(TooCostly);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use argon2::{AssociatedData, ParamsBuilder};
    use tokio::time::Instant;
    use uima_core::SecretErrorKind;
    use uima_testing::{assert, check};

    use super::testing::fast_hasher;
    use super::*;

    /// "correct horse" at nova-el's parameters, hashed by libargon2's `argon2` command.
    const NOVA_EL: &str = "$argon2id$v=19$m=19456,t=2,p=1$c2FsdHNhbHRzYWx0$\
                           sDq4SJydHwxWnLTlXqq5ZzNDfmXrJUlaeTohxQaFrio";

    fn password(text: &str) -> Password {
        Password::new(text).unwrap()
    }

    fn kind(phc: &str) -> SecretErrorKind<HashedPasswordErrorKind> {
        *HashedPassword::new(phc).unwrap_err().kind()
    }

    #[test]
    fn a_password_is_1_to_1024_characters_kept_as_typed() {
        check!(password(" pass word\t").expose() == " pass word\t");
        check!(password("x").expose() == "x");
        check!(Password::new("é".repeat(1024)).is_ok());
        check!(Password::new("\u{0}\u{7}").is_ok());

        let empty = Password::new("").unwrap_err();
        check!(empty.to_string() == "Password must have at least 1 character");
        let long = Password::new("a".repeat(1025)).unwrap_err();
        check!(long.to_string() == "Password must have at most 1024 characters");
    }

    #[test]
    fn a_password_reads_from_json_through_its_checks() {
        let typed: Password = serde_json::from_str(r#"" pass word ""#).unwrap();
        check!(typed.expose() == " pass word ");

        let empty = serde_json::from_str::<Password>(r#""""#).unwrap_err();
        check!(empty.to_string() == "Password must have at least 1 character");
    }

    #[tokio::test]
    async fn a_hash_verifies_its_own_password_only() {
        let hasher = fast_hasher();
        let hash = hasher.hash(&password("correct horse")).await;

        check!(hasher.verify(&password("correct horse"), Some(&hash)).await == Verified::Match);
        for wrong in [
            "correct hors",
            "Correct horse",
            "correct horse ",
            " correct horse",
            "x",
        ] {
            let verified = hasher.verify(&password(wrong), Some(&hash)).await;
            check!(verified == Verified::Mismatch, "{wrong:?}");
        }
    }

    #[tokio::test]
    async fn each_hash_has_its_own_salt() {
        let hasher = fast_hasher();
        let first = hasher.hash(&password("correct horse")).await;
        let second = hasher.hash(&password("correct horse")).await;

        check!(first.expose() != second.expose());
        let verified = hasher
            .verify(&password("correct horse"), Some(&second))
            .await;
        check!(verified == Verified::Match);
    }

    #[tokio::test]
    async fn new_hashes_with_argon2id_at_owasp_s_parameters() {
        let hasher = PasswordHasher::new();
        let hash = hasher.hash(&password("correct horse")).await;

        let (params, output) = hash.expose().rsplit_once('$').unwrap();
        check!(params.starts_with("$argon2id$v=19$m=19456,t=2,p=1$"));
        // 32 bytes, in unpadded base64.
        check!(output.len() == 43);
        check!(hasher.verify(&password("correct horse"), Some(&hash)).await == Verified::Match);
        check!(format!("{hasher:?}") == "PasswordHasher { m: 19456, t: 2, p: 1 }");
        check!(format!("{:?}", PasswordHasher::default()) == format!("{hasher:?}"));
        let cpus = std::thread::available_parallelism().unwrap().get();
        check!(hasher.inner.at_once.available_permits() == cpus);
    }

    /// A hash checks at its own parameters, so one from an earlier hasher still
    /// verifies, and a match gives the password hashed anew at the hasher's.
    #[tokio::test]
    async fn a_hash_verifies_at_its_own_parameters() {
        // "correct horse" hashed by libargon2's `argon2` command, the reference implementation,
        // as Argon2i and Argon2d at other parameters.
        let argon2i = "$argon2i$v=19$m=64,t=3,p=2$c2FsdHNhbHRzYWx0$\
                       e9JmbwCS+qER3C4GcMyIg3/nbhH8SYEMt8iT59vt0yY";
        let argon2d = "$argon2d$v=19$m=32,t=1,p=1$c2FsdHNhbHRzYWx0$\
                       fnIdWV/iL0F00DdJgnzeaFyaoq85wGozeAdBbB6M2QI";

        let hasher = fast_hasher();
        for phc in [NOVA_EL, argon2i, argon2d] {
            let hash = HashedPassword::new(phc).unwrap();
            let right = hasher.verify(&password("correct horse"), Some(&hash)).await;
            assert!(let Verified::Rehashed(rehashed) = right, "{phc}");
            check!(
                rehashed.expose().starts_with("$argon2id$v=19$m=8,t=1,p=1$"),
                "{phc}"
            );
            let again = hasher
                .verify(&password("correct horse"), Some(&rehashed))
                .await;
            check!(again == Verified::Match, "{phc}");
            let wrong = hasher.verify(&password("wrong horse"), Some(&hash)).await;
            check!(wrong == Verified::Mismatch, "{phc}");
        }
    }

    /// A password is hashed and checked in its NFKC form, so the forms of one password
    /// that keyboards and IMEs type all verify against each other.
    #[tokio::test]
    async fn nfkc_equivalent_forms_verify_against_each_other() {
        let hasher = fast_hasher();
        for (typed, other) in [
            // Full-width, as a Chinese or Japanese IME types it, and half-width.
            ("\u{FF21}\u{FF22}\u{FF23}\u{FF11}\u{FF12}\u{FF13}", "ABC123"),
            // Composed (NFC) and decomposed (NFD).
            ("caf\u{e9} cr\u{e8}me", "cafe\u{301} cre\u{300}me"),
            // A ligature and its letters.
            ("\u{FB01}ne", "fine"),
        ] {
            for (first, second) in [(typed, other), (other, typed)] {
                let hash = hasher.hash(&password(first)).await;
                let verified = hasher.verify(&password(second), Some(&hash)).await;
                check!(verified == Verified::Match, "{first:?} then {second:?}");
            }
            let hash = hasher.hash(&password(typed)).await;
            let wrong = hasher.verify(&password("ABC124"), Some(&hash)).await;
            check!(wrong == Verified::Mismatch, "{typed:?}");
        }
    }

    /// The form hashed is NFKC itself, not just a form `hash` and `verify` agree on, so
    /// a hash of the NFKC bytes of a composed password verifies the decomposed one.
    #[tokio::test]
    async fn a_hash_of_the_nfkc_bytes_verifies() {
        let hasher = fast_hasher();
        let params = Params::new(8, 1, 1, None).unwrap();
        // "café", composed, is its own NFKC form.
        let hash = Argon2::new(ALGORITHM, VERSION, params)
            .hash_password("caf\u{e9}".as_bytes())
            .unwrap()
            .to_string();
        let hash = HashedPassword::new(hash).unwrap();

        let verified = hasher.verify(&password("cafe\u{301}"), Some(&hash)).await;
        check!(verified == Verified::Match);
    }

    /// A rehash hashes the NFKC form too, so after a sign-in typed in full-width moves
    /// a user to the hasher's parameters, the half-width form still verifies.
    #[tokio::test]
    async fn a_rehash_hashes_the_nfkc_form() {
        // Other parameters than `fast_hasher`'s, m=8, so its hashes need a rehash.
        let hasher = PasswordHasher::with(Params::new(16, 1, 1, None).unwrap(), 1);
        let full_width = password("\u{FF21}\u{FF22}\u{FF23}\u{FF11}\u{FF12}\u{FF13}");
        let old = fast_hasher().hash(&full_width).await;

        let verified = hasher.verify(&full_width, Some(&old)).await;
        assert!(let Verified::Rehashed(new) = verified);
        check!(hasher.verify(&password("ABC123"), Some(&new)).await == Verified::Match);
    }

    /// A hash made from a password's bytes as typed, not its NFKC form, doesn't verify
    /// when the two differ, as there is no fallback to the form typed.
    #[tokio::test]
    async fn a_hash_of_the_un_normalized_password_does_not_verify() {
        let hasher = fast_hasher();
        let full_width = "\u{FF21}\u{FF22}\u{FF23}\u{FF11}\u{FF12}\u{FF13}";
        let params = Params::new(8, 1, 1, None).unwrap();
        let raw = Argon2::new(ALGORITHM, VERSION, params)
            .hash_password(full_width.as_bytes())
            .unwrap()
            .to_string();
        let raw = HashedPassword::new(raw).unwrap();

        for typed in [full_width, "ABC123"] {
            let verified = hasher.verify(&password(typed), Some(&raw)).await;
            check!(verified == Verified::Mismatch, "{typed:?}");
        }
    }

    /// A password's 1024 characters are counted as typed, and its NFKC form can be many
    /// times longer, which still hashes.
    #[tokio::test]
    async fn a_password_that_nfkc_lengthens_still_hashes() {
        let hasher = fast_hasher();
        // U+FDFA's NFKC form is 18 characters.
        let longest = password(&"\u{FDFA}".repeat(1024));
        let hash = hasher.hash(&longest).await;

        check!(hasher.verify(&longest, Some(&hash)).await == Verified::Match);
        let shorter = password(&"\u{FDFA}".repeat(1023));
        check!(hasher.verify(&shorter, Some(&hash)).await == Verified::Mismatch);
    }

    /// A match is rehashed when the hash differs from the hasher's own in any of
    /// algorithm, version, memory, passes, lanes, output length or associated data, and
    /// only then.
    #[tokio::test]
    async fn a_match_is_rehashed_when_the_hash_is_not_at_the_hasher_s_parameters() {
        let at = |algorithm, version, params: Params| {
            let argon = Argon2::new(algorithm, version, params);
            let hash = argon.hash_password(b"correct horse").unwrap().to_string();
            HashedPassword::new(hash).unwrap()
        };
        let (id, v13) = (Algorithm::Argon2id, Version::V0x13);
        let params = |m, t, p, len| Params::new(m, t, p, len).unwrap();
        let with_data = {
            let mut builder = ParamsBuilder::new();
            builder.m_cost(16).t_cost(1).p_cost(1);
            builder.data(AssociatedData::new(b"data").unwrap());
            builder.build().unwrap()
        };

        // At 16 KiB, the least memory 2 lanes take, so each case differs in one thing only.
        let hasher = PasswordHasher::with(params(16, 1, 1, None), 64);
        let typed = password("correct horse");
        for (what, hash) in [
            (
                "algorithm",
                at(Algorithm::Argon2i, v13, params(16, 1, 1, None)),
            ),
            ("version", at(id, Version::V0x10, params(16, 1, 1, None))),
            ("memory", at(id, v13, params(24, 1, 1, None))),
            ("passes", at(id, v13, params(16, 2, 1, None))),
            ("lanes", at(id, v13, params(16, 1, 2, None))),
            ("output length", at(id, v13, params(16, 1, 1, Some(64)))),
            ("associated data", at(id, v13, with_data)),
        ] {
            let verified = hasher.verify(&typed, Some(&hash)).await;
            assert!(let Verified::Rehashed(rehashed) = verified, "{what}");
            check!(
                hasher.verify(&typed, Some(&rehashed)).await == Verified::Match,
                "{what}"
            );
            let wrong = hasher.verify(&password("wrong horse"), Some(&hash)).await;
            check!(wrong == Verified::Mismatch, "{what}");
        }

        // The hasher's own, with the output length written out.
        let own = at(id, v13, params(16, 1, 1, Some(32)));
        check!(hasher.verify(&typed, Some(&own)).await == Verified::Match);
    }

    /// `new` takes only a hash `verify` can check, at a cost a hash may have.
    #[test]
    fn a_hashed_password_is_an_argon2_phc_string() {
        check!(HashedPassword::new(NOVA_EL).unwrap().expose() == NOVA_EL);
        check!(HashedPassword::new(NOVA_EL).unwrap().into_string() == NOVA_EL);
        let output = "$sDq4SJydHwxWnLTlXqq5ZzNDfmXrJUlaeTohxQaFrio";
        let at = |params: &str| format!("$argon2id$v=19${params}$c2FsdHNhbHRzYWx0{output}");
        check!(HashedPassword::new(at("m=65536,t=16,p=16")).is_ok());
        // An 8-byte salt, and the longest salt and output, 48 and 64 bytes.
        check!(HashedPassword::new(NOVA_EL.replace("c2FsdHNhbHRzYWx0", "c2FsdHNhbHQ")).is_ok());
        let longest = format!(
            "$argon2id$v=19$m=19456,t=2,p=1${}${}",
            "A".repeat(64),
            "A".repeat(86)
        );
        check!(HashedPassword::new(longest).is_ok());

        for malformed in [
            "x".to_owned(),
            "$".to_owned(),
            "$argon2id$v=19$correct-horse".to_owned(),
            at("m=1=2,t=2,p=1"),
            // A key id, which needs a secret the hasher doesn't have.
            at("m=19456,t=2,p=1,keyid=azE"),
            "$argon2id$v=19$m=19456,t=2,p=1$c2FsdHNhbHRzYWx0".to_owned(),
            "$argon2id$v=19$m=19456,t=2,p=1".to_owned(),
            at("m=1,t=2,p=1"),
            at("m=19456,t=0,p=1"),
            NOVA_EL.replace("v=19", "v=7"),
            // No version, which libargon2 reads as 0x10 and this crate's Argon2 as 0x13.
            NOVA_EL.replace("v=19$", ""),
            // A salt under 8 bytes, or not in base64.
            NOVA_EL.replace("c2FsdHNhbHRzYWx0", "c2FsdHNhbA"),
            NOVA_EL.replace("c2FsdHNhbHRzYWx0", "abc.defghijk"),
            // Another algorithm's, even with Argon2's parameters.
            NOVA_EL.replace("argon2id", "balloon"),
            "$2b$12$R9h/cIPz0gi.URNNX3kh2OPST9/PgBkqquzi.Ss7KIUgO2t0jWMUW".to_owned(),
            "$pbkdf2-sha256$i=600000$c2FsdHNhbHRzYWx0$bDDYxVnvtFFAVqXDgw12f8Rel0ZUPVvJPNFyrKDCzMI"
                .to_owned(),
        ] {
            let kind = kind(&malformed);
            check!(
                kind == SecretErrorKind::Rule(HashedPasswordErrorKind::Malformed),
                "{malformed:?}"
            );
        }
        check!(kind(&format!(" {NOVA_EL}")) == SecretErrorKind::Char);
        let malformed = HashedPassword::new("$").unwrap_err();
        check!(malformed.to_string() == "HashedPassword isn't a well-formed Argon2 PHC string");

        for costly in ["m=65537,t=16,p=1", "m=65536,t=17,p=1", "m=65536,t=1,p=17"] {
            let kind = kind(&at(costly));
            check!(
                kind == SecretErrorKind::Rule(HashedPasswordErrorKind::TooCostly),
                "{costly}"
            );
        }
        let costly = HashedPassword::new(at("m=4294967295,t=1,p=1")).unwrap_err();
        let message = "HashedPassword asks for more than 64 MiB of memory, 16 passes or 16 lanes";
        check!(costly.to_string() == message);
    }

    #[tokio::test]
    async fn no_hash_verifies_nothing() {
        let hasher = PasswordHasher::with(Params::new(16, 2, 2, None).unwrap(), 1);
        let hash = hasher.hash(&password("correct horse")).await;

        for typed in ["correct horse", "x"] {
            check!(hasher.verify(&password(typed), None).await == Verified::Mismatch);
        }
        // The hash it checks against when there is none is at its own parameters.
        let params =
            |hash: &HashedPassword| hash.expose().rsplitn(3, '$').nth(2).unwrap().to_owned();
        check!(params(&hasher.inner.missing) == params(&hash));
    }

    /// With no hash, `verify` runs Argon2 as with a wrong password, so the time doesn't
    /// tell whether the user exists.
    ///
    /// The bound is loose, since parallel tests skew the times.
    #[tokio::test]
    async fn no_hash_takes_as_long_as_a_wrong_password() {
        let hasher = PasswordHasher::new();
        let hash = hasher.hash(&password("correct horse")).await;
        let wrong = password("wrong horse");

        let mut with_hash = Duration::MAX;
        let mut without = Duration::MAX;
        for _ in 0..5 {
            let start = Instant::now();
            check!(hasher.verify(&wrong, Some(&hash)).await == Verified::Mismatch);
            with_hash = with_hash.min(start.elapsed());
            let start = Instant::now();
            check!(hasher.verify(&wrong, None).await == Verified::Mismatch);
            without = without.min(start.elapsed());
        }

        check!(
            without > with_hash / 10,
            "{without:?} with no hash, {with_hash:?} with one"
        );
    }

    /// A hash runs on a blocking thread, so other tasks on the runtime's thread go on
    /// meanwhile.
    #[tokio::test(flavor = "current_thread")]
    async fn hashing_leaves_the_runtime_s_thread_to_other_tasks() {
        let hasher = PasswordHasher::new();
        let done = std::sync::atomic::AtomicBool::new(false);
        let ticks = async {
            let mut ticks = 0_u32;
            while !done.load(std::sync::atomic::Ordering::Relaxed) {
                ticks += 1;
                tokio::task::yield_now().await;
            }
            ticks
        };
        let hash = async {
            hasher.hash(&password("correct horse")).await;
            done.store(true, std::sync::atomic::Ordering::Relaxed);
        };

        let ((), ticks) = tokio::join!(hash, ticks);
        // A hash on the runtime's own thread would leave the other task a tick or two.
        check!(ticks > 100);
    }

    /// Past its limit, a hash waits for one running to finish.
    #[tokio::test]
    async fn hashes_beyond_the_limit_wait_their_turn() {
        let params = Params::new(8, 1, 1, None).unwrap();
        let hasher = PasswordHasher::with(params, 1);
        let only_turn = Arc::clone(&hasher.inner.at_once)
            .acquire_owned()
            .await
            .unwrap();

        let typed = password("correct horse");
        let waiting = tokio::time::timeout(Duration::from_millis(100), hasher.hash(&typed));
        assert!(let Err(_) = waiting.await);
        let waiting = tokio::time::timeout(Duration::from_millis(100), hasher.verify(&typed, None));
        assert!(let Err(_) = waiting.await);

        drop(only_turn);
        let hash = hasher.hash(&typed).await;
        check!(hasher.verify(&typed, Some(&hash)).await == Verified::Match);
    }

    /// A hash keeps its turn until Argon2 finishes, even when its caller gives up on
    /// it, since the CPU is still busy.
    ///
    /// The windows suit a debug build, where the hash takes most of a second.
    #[tokio::test]
    async fn a_running_hash_keeps_its_turn_until_it_finishes() {
        let params = Params::new(19 * 1024, 4, 1, None).unwrap();
        let hasher = PasswordHasher::with(params, 1);
        let typed = password("correct horse");
        let cheap = fast_hasher().hash(&typed).await;

        let given_up = tokio::time::timeout(Duration::from_millis(20), hasher.hash(&typed));
        assert!(let Err(_) = given_up.await);
        let cheap_verify = hasher.verify(&typed, Some(&cheap));
        let waiting = tokio::time::timeout(Duration::from_millis(200), cheap_verify);
        assert!(let Err(_) = waiting.await);

        let verified = hasher.verify(&typed, Some(&cheap)).await;
        assert!(let Verified::Rehashed(_) = verified);
    }

    /// A rehash runs in its verify's turn, so it counts toward the limit.
    #[tokio::test]
    async fn a_rehash_runs_in_its_verify_s_turn() {
        // Other parameters than `fast_hasher`'s, m=8, so its hashes need a rehash.
        let params = Params::new(16, 1, 1, None).unwrap();
        let hasher = PasswordHasher::with(params, 1);
        let typed = password("correct horse");
        let cheap = fast_hasher().hash(&typed).await;
        let at_once = Arc::clone(&hasher.inner.at_once);

        // Hold the only turn until the verify waits for it, then wait for the next turn, which
        // the semaphore, being fair, gives here once the verify's turn is over.
        let held = at_once.acquire().await.unwrap();
        let verify = tokio::spawn({
            let hasher = hasher.clone();
            let typed = typed.clone();
            async move { hasher.verify(&typed, Some(&cheap)).await }
        });
        tokio::task::yield_now().await;
        let next = at_once.acquire();
        tokio::pin!(next);
        tokio::select! {
            biased;
            _ = &mut next => unreachable!("the turn is held"),
            () = std::future::ready(()) => {}
        }
        drop(held);
        let _only_turn = next.await.unwrap();

        // With the turn held here, a rehash that needed a turn of its own would wait for good;
        // the timeout only bounds that failure.
        let verified = tokio::time::timeout(Duration::from_secs(10), verify).await;
        assert!(let Ok(Ok(Verified::Rehashed(_))) = verified);
    }

    #[tokio::test]
    async fn passwords_and_hashes_stay_out_of_debug() {
        let hasher = fast_hasher();
        let hash = hasher.hash(&password("correct horse")).await;

        check!(format!("{:?}", password("correct horse")) == "Password(***)");
        check!(format!("{hash:?}") == "HashedPassword(***)");
        let error = HashedPassword::new("$argon2id$v=19$correct-horse").unwrap_err();
        assert!(!format!("{error:?}").contains("correct-horse"));
        assert!(!error.to_string().contains("correct-horse"));
        check!(format!("{hasher:?}") == "PasswordHasher { m: 8, t: 1, p: 1 }");
    }
}
