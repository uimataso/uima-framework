//! [`PasswordHasher`], which hashes users' passwords with Argon2id and checks a password against
//! its hash.
//!
//! # Examples
//!
//! A service hashes a password when a user sets it, stores the hash, and checks the password the
//! user signs in with against it:
//!
//! ```
//! use uima_auth::password::{Password, PasswordHash, PasswordHasher};
//!
//! # #[tokio::main(flavor = "current_thread")]
//! # async fn main() {
//! let hasher = PasswordHasher::new();
//! let hash = hasher.hash(&Password::new("correct horse").unwrap()).await;
//! let stored = hash.expose().to_owned();
//!
//! // Later, with the hash read back, or `None` when no user has that email.
//! let hash = PasswordHash::new(stored).unwrap();
//! let typed = Password::new("correct horse").unwrap();
//! assert!(hasher.verify(&typed, Some(&hash)).await);
//! assert!(!hasher.verify(&typed, None).await);
//! # }
//! ```

use std::fmt;
use std::num::NonZero;
use std::sync::Arc;

use argon2::password_hash::rand_core::OsRng;
use argon2::password_hash::{self, SaltString};
use argon2::{Algorithm, Argon2, Params, PasswordHasher as _, PasswordVerifier as _, Version};
use tokio::sync::Semaphore;

/// The most memory, in KiB, passes and lanes a [`PasswordHash`] may ask for, so a foreign or
/// tampered one can't make [`PasswordHasher::verify`] take gigabytes or hours.
const MAX_M_COST: u32 = 64 * 1024;
const MAX_T_COST: u32 = 16;
const MAX_P_COST: u32 = 16;

/// Hashes passwords with Argon2id and checks a password against its hash, on tokio's blocking
/// threads, so a hash's tens of milliseconds don't hold up other tasks.
///
/// It hashes as many passwords at once as the machine has CPUs, and the rest wait their turn, so
/// a burst of sign-ins takes neither Argon2's memory beyond that nor every blocking thread. The
/// limit is a hasher's and its clones', so a service makes one and shares it.
#[derive(Clone)]
pub struct PasswordHasher {
    inner: Arc<Inner>,
}

impl PasswordHasher {
    /// A hasher at OWASP's first recommended Argon2id parameters, 19 MiB of memory, 2 passes and
    /// 1 lane.
    pub fn new() -> Self {
        let params = Params::new(19 * 1024, 2, 1, None).expect("OWASP's parameters are valid");
        let cpus = std::thread::available_parallelism().map_or(1, NonZero::get);
        Self::with(params, cpus)
    }

    /// The hash of `password`, with a new random salt.
    pub async fn hash(&self, password: &Password) -> PasswordHash {
        let password = password.clone();

        self.blocking(move |argon| {
            let salt = SaltString::generate(&mut OsRng);
            let hash = argon
                .hash_password(password.expose().as_bytes(), &salt)
                .expect("Argon2 hashes a password of up to 1024 characters");
            PasswordHash(hash.to_string())
        })
        .await
    }

    /// Whether `password` is the one `hash` was made from, at the algorithm and parameters `hash`
    /// holds, so a hash from earlier parameters still verifies.
    ///
    /// With no hash, such as for an email no user has, it checks `password` against a hash of its
    /// own and returns `false`, taking as long as a wrong password against a hash at the hasher's
    /// parameters, so the time doesn't tell a caller whether the user exists.
    pub async fn verify(&self, password: &Password, hash: Option<&PasswordHash>) -> bool {
        let password = password.clone();
        let found = hash.is_some();
        let hash = hash.unwrap_or(&self.inner.missing).clone();

        let matches = self
            .blocking(move |argon| {
                let hash =
                    password_hash::PasswordHash::new(hash.expose()).expect("it parsed in new");
                argon
                    .verify_password(password.expose().as_bytes(), &hash)
                    .is_ok()
            })
            .await;
        found && matches
    }

    fn with(params: Params, at_once: usize) -> Self {
        // A hash of no password at the hasher's parameters, so checking against it takes as long
        // as checking against a user's.
        let missing = PasswordHash::new(format!(
            "$argon2id$v=19$m={},t={},p={}$c2FsdHNhbHRzYWx0${}",
            params.m_cost(),
            params.t_cost(),
            params.p_cost(),
            "A".repeat(43),
        ))
        .expect("the hasher's parameters make a valid hash");
        Self {
            inner: Arc::new(Inner {
                argon: Argon2::new(Algorithm::Argon2id, Version::V0x13, params),
                missing,
                at_once: Arc::new(Semaphore::new(at_once)),
            }),
        }
    }

    /// `f`'s result, run on tokio's blocking threads once a turn is free, with its panic resumed
    /// here.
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

/// Only its Argon2id parameters, as the hashes it makes show them.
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

uima_core::secret!(
    /// A password as the user typed it, 1 to 1024 characters of any kind, whitespace included.
    ///
    /// How short a new password may be is the service's rule.
    pub Password,
    len = 1..=1024,
    chars = |_| true,
    trim = false,
);

uima_core::secret!(
    /// An Argon2 hash of a password, as the PHC string the database keeps, such as
    /// `$argon2id$v=19$m=19456,t=2,p=1$<salt>$<hash>`, kept out of logs, since a leaked hash can be
    /// cracked offline.
    ///
    /// It is one [`PasswordHasher::verify`] can check: at most 512 visible ASCII characters, with
    /// its version, a salt of at least 8 bytes, no key id, and at most 64 MiB of memory, 16 passes
    /// and 16 lanes.
    pub PasswordHash,
    len = 1..=512,
    chars = |c| c.is_ascii_graphic(),
    trim = false,
    rule: PasswordHashErrorKind = check_phc,
);

/// What can be wrong with a [`PasswordHash`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasswordHashErrorKind {
    /// Not a PHC string, or one missing its version, salt or hash, with a salt or parameters
    /// Argon2 doesn't take, or with a key id, which needs a secret the hasher doesn't have.
    Malformed,
    /// A PHC string of another algorithm, such as bcrypt.
    NotArgon2,
    /// It asks for more memory, passes or lanes than a hash may.
    TooCostly,
}

impl fmt::Display for PasswordHashErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Malformed => f.write_str("isn't a well-formed Argon2 PHC string"),
            Self::NotArgon2 => f.write_str("is a hash of another algorithm than Argon2"),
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

    /// A hasher at Argon2's cheapest parameters, which hashes in a few milliseconds even in a
    /// debug build, with 64 turns, so tests running side by side seldom wait. Never use it
    /// outside tests.
    ///
    /// ```
    /// use uima_auth::password::Password;
    /// use uima_auth::password::testing::fast_hasher;
    ///
    /// # #[tokio::main(flavor = "current_thread")]
    /// # async fn main() {
    /// let hasher = fast_hasher();
    /// let password = Password::new("correct horse").unwrap();
    /// let hash = hasher.hash(&password).await;
    /// assert!(hasher.verify(&password, Some(&hash)).await);
    /// # }
    /// ```
    pub fn fast_hasher() -> PasswordHasher {
        let params = Params::new(8, 1, 1, None).expect("Argon2's least parameters");
        PasswordHasher::with(params, 64)
    }
}

struct Inner {
    argon: Argon2<'static>,
    /// A hash at `argon`'s parameters, for `verify` to check against when there is no hash.
    missing: PasswordHash,
    /// A permit for each hash that may run at once.
    at_once: Arc<Semaphore>,
}

/// Whether `phc` is an Argon2 PHC string `verify` can check, within the most a hash may cost.
fn check_phc(phc: &str) -> Result<(), PasswordHashErrorKind> {
    use PasswordHashErrorKind::{Malformed, NotArgon2, TooCostly};

    match phc
        .strip_prefix('$')
        .and_then(|rest| rest.split('$').next())
    {
        None | Some("") => return Err(Malformed),
        Some(algorithm) if Algorithm::new(algorithm).is_err() => return Err(NotArgon2),
        Some(_) => {}
    }

    let parsed = password_hash::PasswordHash::new(phc).map_err(|_| Malformed)?;
    let version = parsed.version.ok_or(Malformed)?;
    Version::try_from(version).map_err(|_| Malformed)?;
    let (Some(salt), Some(_)) = (parsed.salt, parsed.hash) else {
        return Err(Malformed);
    };
    // A PHC salt is at most 64 base64 characters, 48 bytes.
    let mut salt_bytes = [0; 64];
    let salt = salt.decode_b64(&mut salt_bytes).map_err(|_| Malformed)?;
    if salt.len() < argon2::MIN_SALT_LEN {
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

    fn kind(phc: &str) -> SecretErrorKind<PasswordHashErrorKind> {
        *PasswordHash::new(phc).unwrap_err().kind()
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

    #[tokio::test]
    async fn a_hash_verifies_its_own_password_only() {
        let hasher = fast_hasher();
        let hash = hasher.hash(&password("correct horse")).await;

        check!(hasher.verify(&password("correct horse"), Some(&hash)).await);
        for wrong in [
            "correct hors",
            "Correct horse",
            "correct horse ",
            " correct horse",
            "x",
        ] {
            check!(
                !hasher.verify(&password(wrong), Some(&hash)).await,
                "{wrong:?}"
            );
        }
    }

    #[tokio::test]
    async fn each_hash_has_its_own_salt() {
        let hasher = fast_hasher();
        let first = hasher.hash(&password("correct horse")).await;
        let second = hasher.hash(&password("correct horse")).await;

        check!(first.expose() != second.expose());
        check!(
            hasher
                .verify(&password("correct horse"), Some(&second))
                .await
        );
    }

    #[tokio::test]
    async fn new_hashes_with_argon2id_at_owasp_s_parameters() {
        let hasher = PasswordHasher::new();
        let hash = hasher.hash(&password("correct horse")).await;

        let (params, output) = hash.expose().rsplit_once('$').unwrap();
        check!(params.starts_with("$argon2id$v=19$m=19456,t=2,p=1$"));
        // 32 bytes, in unpadded base64.
        check!(output.len() == 43);
        check!(hasher.verify(&password("correct horse"), Some(&hash)).await);
        check!(format!("{hasher:?}") == "PasswordHasher { m: 19456, t: 2, p: 1 }");
        check!(format!("{:?}", PasswordHasher::default()) == format!("{hasher:?}"));
        let cpus = std::thread::available_parallelism().unwrap().get();
        check!(hasher.inner.at_once.available_permits() == cpus);
    }

    /// A hash checks at its own parameters, so one from an earlier hasher still verifies.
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
            let hash = PasswordHash::new(phc).unwrap();
            check!(
                hasher.verify(&password("correct horse"), Some(&hash)).await,
                "{phc}"
            );
            check!(
                !hasher.verify(&password("wrong horse"), Some(&hash)).await,
                "{phc}"
            );
        }
    }

    /// `new` takes only a hash `verify` can check, at a cost a hash may have.
    #[test]
    fn a_password_hash_is_an_argon2_phc_string() {
        check!(PasswordHash::new(NOVA_EL).unwrap().expose() == NOVA_EL);
        check!(PasswordHash::new(NOVA_EL).unwrap().into_string() == NOVA_EL);
        let output = "$sDq4SJydHwxWnLTlXqq5ZzNDfmXrJUlaeTohxQaFrio";
        let at = |params: &str| format!("$argon2id$v=19${params}$c2FsdHNhbHRzYWx0{output}");
        check!(PasswordHash::new(at("m=65536,t=16,p=16")).is_ok());
        // An 8-byte salt, and the longest salt and output, 48 and 64 bytes.
        check!(PasswordHash::new(NOVA_EL.replace("c2FsdHNhbHRzYWx0", "c2FsdHNhbHQ")).is_ok());
        let longest = format!(
            "$argon2id$v=19$m=19456,t=2,p=1${}${}",
            "A".repeat(64),
            "A".repeat(86)
        );
        check!(PasswordHash::new(longest).is_ok());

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
        ] {
            let kind = kind(&malformed);
            check!(
                kind == SecretErrorKind::Rule(PasswordHashErrorKind::Malformed),
                "{malformed:?}"
            );
        }
        let other = PasswordHash::new("$x").unwrap_err();
        check!(other.to_string() == "PasswordHash is a hash of another algorithm than Argon2");
        check!(kind(&format!(" {NOVA_EL}")) == SecretErrorKind::Char);
        let malformed = PasswordHash::new("$").unwrap_err();
        check!(malformed.to_string() == "PasswordHash isn't a well-formed Argon2 PHC string");

        for other in [
            "$2b$12$R9h/cIPz0gi.URNNX3kh2OPST9/PgBkqquzi.Ss7KIUgO2t0jWMUW",
            "$pbkdf2-sha256$i=600000$c2FsdHNhbHRzYWx0$bDDYxVnvtFFAVqXDgw12f8Rel0ZUPVvJPNFyrKDCzMI",
        ] {
            let kind = kind(other);
            check!(
                kind == SecretErrorKind::Rule(PasswordHashErrorKind::NotArgon2),
                "{other:?}"
            );
        }

        for costly in ["m=65537,t=16,p=1", "m=65536,t=17,p=1", "m=65536,t=1,p=17"] {
            let kind = kind(&at(costly));
            check!(
                kind == SecretErrorKind::Rule(PasswordHashErrorKind::TooCostly),
                "{costly}"
            );
        }
        let costly = PasswordHash::new(at("m=4294967295,t=1,p=1")).unwrap_err();
        let message = "PasswordHash asks for more than 64 MiB of memory, 16 passes or 16 lanes";
        check!(costly.to_string() == message);
    }

    #[tokio::test]
    async fn no_hash_verifies_nothing() {
        let hasher = PasswordHasher::with(Params::new(16, 2, 2, None).unwrap(), 1);
        let hash = hasher.hash(&password("correct horse")).await;

        for typed in ["correct horse", "x"] {
            check!(!hasher.verify(&password(typed), None).await);
        }
        // The hash it checks against when there is none is at its own parameters.
        let params = |hash: &PasswordHash| hash.expose().rsplitn(3, '$').nth(2).unwrap().to_owned();
        check!(params(&hasher.inner.missing) == params(&hash));
    }

    /// With no hash, `verify` runs Argon2 as with a wrong password, so the time doesn't tell
    /// whether the user exists. The bound is loose, since parallel tests skew the times.
    #[tokio::test]
    async fn no_hash_takes_as_long_as_a_wrong_password() {
        let hasher = PasswordHasher::new();
        let hash = hasher.hash(&password("correct horse")).await;
        let wrong = password("wrong horse");

        let mut with_hash = Duration::MAX;
        let mut without = Duration::MAX;
        for _ in 0..5 {
            let start = Instant::now();
            check!(!hasher.verify(&wrong, Some(&hash)).await);
            with_hash = with_hash.min(start.elapsed());
            let start = Instant::now();
            check!(!hasher.verify(&wrong, None).await);
            without = without.min(start.elapsed());
        }

        check!(
            without > with_hash / 10,
            "{without:?} with no hash, {with_hash:?} with one"
        );
    }

    /// A hash runs on a blocking thread, so other tasks on the runtime's thread go on meanwhile.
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
        check!(hasher.verify(&typed, Some(&hash)).await);
    }

    /// A hash keeps its turn until Argon2 finishes, even when its caller gives up on it, since the
    /// CPU is still busy. The windows suit a debug build, where the hash takes most of a second.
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

        check!(hasher.verify(&typed, Some(&cheap)).await);
    }

    #[tokio::test]
    async fn passwords_and_hashes_stay_out_of_debug() {
        let hasher = fast_hasher();
        let hash = hasher.hash(&password("correct horse")).await;

        check!(format!("{:?}", password("correct horse")) == "Password(***)");
        check!(format!("{hash:?}") == "PasswordHash(***)");
        let error = PasswordHash::new("$argon2id$v=19$correct-horse").unwrap_err();
        assert!(!format!("{error:?}").contains("correct-horse"));
        assert!(!error.to_string().contains("correct-horse"));
        check!(format!("{hasher:?}") == "PasswordHasher { m: 8, t: 1, p: 1 }");
    }
}
