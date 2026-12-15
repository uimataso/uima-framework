//! [`PostgresUrl`], the URL of a database on a Postgres server.

use std::ffi::OsString;
use std::fmt;
use std::str::FromStr;

use sqlx::ConnectOptions as _;
use sqlx::postgres::PgConnectOptions;

use uima_config::{Env, EnvError};
use uima_core::{Invalid, Newtype};

use crate::DatabaseName;

/// The URL of a database on a Postgres server, `postgres://user:password@host:port/database`.
///
/// `Debug` and `Display` show it with the password masked, so it can be logged.
///
/// A server across a network takes `?sslmode=verify-full`, since the default, `prefer`, doesn't
/// check the server's certificate and falls back to no TLS.
///
/// sqlx fills what the URL leaves out from the `PG*` variables, such as `PGSSLMODE`, `PGPASSWORD`
/// or `PGOPTIONS`, and from `~/.pgpass`, so set them only when the URL should take them.
#[derive(Clone, PartialEq, Eq)]
pub struct PostgresUrl {
    /// The URL, its path the database's name as [`DatabaseName`] has it.
    url: url::Url,
    database: DatabaseName,
}

impl PostgresUrl {
    /// The query keys a URL can have, which set up TLS or name the client.
    pub const QUERY_KEYS: [&str; 5] = [
        "sslmode",
        "sslrootcert",
        "sslcert",
        "sslkey",
        "application_name",
    ];

    /// Parses a database's URL, which has the `postgres` or `postgresql` scheme, a host, a
    /// database as its path and only [`QUERY_KEYS`](Self::QUERY_KEYS) in its query.
    ///
    /// The database, once percent-decoded, is a valid [`DatabaseName`].
    pub fn new(url: &str) -> Result<Self, Invalid<Self>> {
        let mut url = url::Url::parse(url)
            .map_err(|error| Invalid::new(PostgresUrlErrorKind::Malformed(error.to_string())))?;

        if !matches!(url.scheme(), "postgres" | "postgresql") {
            return Err(Invalid::new(PostgresUrlErrorKind::Scheme(
                url.scheme().to_owned(),
            )));
        }

        if url.host_str().is_none() {
            return Err(Invalid::new(PostgresUrlErrorKind::NoHost));
        }

        // sqlx would take `PGDATABASE` for a URL without one.
        if url.path().trim_start_matches('/').is_empty() {
            return Err(Invalid::new(PostgresUrlErrorKind::NoDatabase));
        }

        if url.fragment().is_some() {
            return Err(Invalid::new(PostgresUrlErrorKind::Fragment));
        }

        let mut seen = Vec::new();
        for (key, _) in url.query_pairs() {
            if !Self::QUERY_KEYS.contains(&key.as_ref()) {
                return Err(Invalid::new(PostgresUrlErrorKind::QueryKey));
            }
            if seen.contains(&key) {
                return Err(Invalid::new(PostgresUrlErrorKind::RepeatedQueryKey));
            }
            seen.push(key);
        }

        // sqlx's error could quote the URL, so it isn't kept.
        let Ok(options) = PgConnectOptions::from_url(&url) else {
            return Err(Invalid::new(PostgresUrlErrorKind::Unreadable));
        };

        // The name sqlx connects to, percent-decoded; its error isn't kept, as it could quote a
        // password with an unencoded `/`.
        let database = options
            .get_database()
            .and_then(|database| DatabaseName::new(database).ok())
            .ok_or_else(|| Invalid::new(PostgresUrlErrorKind::Database))?;
        url.set_path(database.as_str());

        Ok(Self { url, database })
    }

    /// Reads `{prefix}_URL` (required), checked as [`new`](Self::new) checks it.
    pub fn from_env(env: &Env, prefix: &str) -> Result<Self, EnvError> {
        env.var(&format!("{prefix}_URL"))
            .parse(Self::from_str)
            .required()
    }

    /// The database the URL names.
    pub fn database(&self) -> &DatabaseName {
        &self.database
    }

    /// The options to connect to the database, with the password.
    pub(crate) fn connect_options(&self) -> anyhow::Result<PgConnectOptions> {
        refuse_hostaddr(std::env::var_os("PGHOSTADDR"))?;
        let options = PgConnectOptions::from_url(&self.url)?;
        // sqlx keeps an IPv6 host's brackets, which no resolver takes.
        Ok(match self.url.host() {
            Some(url::Host::Ipv6(address)) => options.host(&address.to_string()),
            _ => options,
        })
    }

    /// The URL of `database` on the same server, as the same user.
    #[cfg(feature = "testing")]
    pub(crate) fn with_database(&self, database: DatabaseName) -> Self {
        let mut url = self.url.clone();
        url.set_path(database.as_str());
        Self { url, database }
    }

    /// The URL, with the password, for a test that changes it.
    #[cfg(all(test, feature = "testing"))]
    pub(crate) fn exposed(&self) -> url::Url {
        self.url.clone()
    }

    /// The URL with the password masked.
    fn masked(&self) -> String {
        let mut url = self.url.clone();
        if url.password().is_some() {
            // A URL with a password has a host, so setting one can't fail.
            let _ = url.set_password(Some("xxxxx"));
        }
        url.into()
    }
}

/// Fails unless `value`, `PGHOSTADDR`'s, is unset or empty.
fn refuse_hostaddr(value: Option<OsString>) -> anyhow::Result<()> {
    anyhow::ensure!(
        value.is_none_or(|value| value.is_empty()),
        "PGHOSTADDR is set, which sqlx would connect to instead of the URL's host"
    );
    Ok(())
}

impl FromStr for PostgresUrl {
    type Err = Invalid<PostgresUrl>;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::new(s)
    }
}

impl fmt::Debug for PostgresUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("PostgresUrl").field(&self.masked()).finish()
    }
}

impl fmt::Display for PostgresUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.masked())
    }
}

impl Newtype for PostgresUrl {
    const NAME: &'static str = "PostgresUrl";
    type Kind = PostgresUrlErrorKind;
}

/// What is wrong with a database's URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PostgresUrlErrorKind {
    /// Not a URL at all, with the parser's reason.
    Malformed(String),
    /// A scheme other than `postgres` or `postgresql`.
    Scheme(String),
    /// No host to connect to.
    NoHost,
    /// No database as its path, as in `postgres://host` or `postgres://host/`.
    NoDatabase,
    /// A database that isn't a valid [`DatabaseName`] once percent-decoded, such as one with
    /// uppercase or a `/`. It leaves the name out, since a password with an unencoded `/` reads as
    /// a path.
    Database,
    /// A query key other than [`QUERY_KEYS`](PostgresUrl::QUERY_KEYS), such as `password` or
    /// `dbname`, which would override the URL or hide a password from the mask. It leaves the key
    /// out, since a password with an unencoded `?` reads as a query.
    QueryKey,
    /// A fragment, which a password with an unencoded `#` turns into, where the mask doesn't
    /// reach it.
    Fragment,
    /// A query key set twice, where sqlx would take the last value, though a reader of the URL
    /// may take the first.
    RepeatedQueryKey,
    /// A URL sqlx can't read, such as one with an `sslmode` it doesn't know, or a user, password
    /// or database that isn't UTF-8 once decoded.
    Unreadable,
}

impl fmt::Display for PostgresUrlErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Malformed(reason) => write!(f, "isn't a URL: {reason}"),
            Self::Scheme(scheme) => write!(
                f,
                "can't have the scheme '{scheme}', only postgres or postgresql"
            ),
            Self::NoHost => write!(f, "needs a host"),
            Self::NoDatabase => write!(
                f,
                "needs a database as its path, such as postgres://host/app"
            ),
            Self::Database => write!(
                f,
                "needs a database of 1 to 63 lowercase ASCII letters, digits, _ or -"
            ),
            Self::QueryKey => write!(
                f,
                "can't have a query key other than {}",
                PostgresUrl::QUERY_KEYS.join(", "),
            ),
            Self::Fragment => write!(f, "can't have a fragment"),
            Self::RepeatedQueryKey => write!(f, "can't set a query key twice"),
            Self::Unreadable => write!(f, "isn't one sqlx can read"),
        }
    }
}

#[cfg(test)]
mod tests {
    use uima_testing::{assert, check};

    use super::*;

    fn kind(s: &str) -> PostgresUrlErrorKind {
        s.parse::<PostgresUrl>().unwrap_err().kind().clone()
    }

    #[test]
    fn parses_a_database_s_url_with_either_scheme() {
        for url in [
            "postgres://app:s3cr3t@db:5432/sowah",
            "postgresql://app:s3cr3t@db:5432/sowah",
            "postgres://db/sowah",
            "postgres://app:s3cr3t@db:5432/sowah?sslmode=require",
        ] {
            let url: PostgresUrl = url.parse().unwrap();
            check!(url.database().as_str() == "sowah");
        }
    }

    #[test]
    fn rejects_a_url_without_a_database() {
        for url in [
            "postgres://app:s3cr3t@db:5432",
            "postgres://db:5432/",
            "postgres://db//",
            "postgres://db?sslmode=require",
            "postgres://db/?sslmode=require",
        ] {
            check!(kind(url) == PostgresUrlErrorKind::NoDatabase, "{url}");
        }
        check!(
            "postgres://db"
                .parse::<PostgresUrl>()
                .unwrap_err()
                .to_string()
                == "PostgresUrl needs a database as its path, such as postgres://host/app"
        );
    }

    #[test]
    fn rejects_a_database_that_could_break_out_of_quotes_or_get_cut() {
        for url in [
            "postgres://db/a%22b",
            "postgres://db/a%20b",
            "postgres://db/a;b",
            "postgres://db/a/b",
            "postgres://db/a%2Fb",
            "postgres://db/App",
            "postgres://db/%E8%B3%87%E6%96%99",
            &format!("postgres://db/{}", "a".repeat(64)),
        ] {
            check!(kind(url) == PostgresUrlErrorKind::Database, "{url}");
        }
        check!(
            "postgres://db/App"
                .parse::<PostgresUrl>()
                .unwrap_err()
                .to_string()
                == "PostgresUrl needs a database of 1 to 63 lowercase ASCII letters, digits, _ or -"
        );
    }

    #[test]
    fn takes_a_percent_encoded_database_decoded() {
        let url: PostgresUrl = "postgres://db/sow%61h-1".parse().unwrap();

        check!(url.database().as_str() == "sowah-1");
        check!(url.to_string() == "postgres://db/sowah-1");
        check!(url.connect_options().unwrap().get_database() == Some("sowah-1"));
    }

    #[test]
    fn shows_the_url_with_the_password_masked() {
        let url: PostgresUrl = "postgres://app:s3cr3t@db:5432/sowah?sslmode=require"
            .parse()
            .unwrap();

        check!(url.to_string() == "postgres://app:xxxxx@db:5432/sowah?sslmode=require");
        check!(
            format!("{url:?}")
                == r#"PostgresUrl("postgres://app:xxxxx@db:5432/sowah?sslmode=require")"#
        );
    }

    #[test]
    fn shows_a_url_without_a_password_as_it_is() {
        let url: PostgresUrl = "postgres://app@db:5432/sowah".parse().unwrap();

        check!(url.to_string() == "postgres://app@db:5432/sowah");
    }

    #[test]
    fn masks_an_encoded_password() {
        let url: PostgresUrl = "postgres://app:p%40ss%2Fw0rd@db/sowah".parse().unwrap();

        check!(!url.to_string().contains("p%40ss"));
        check!(!format!("{url:?}").contains("p%40ss"));
    }

    #[test]
    fn connects_to_the_database_on_an_ipv6_host_without_its_brackets() {
        let url: PostgresUrl = "postgres://app@[::1]:5432/sowah".parse().unwrap();

        let options = url.connect_options().unwrap();
        check!(options.get_host() == "::1");
        check!(options.get_port() == 5432);
        check!(options.get_database() == Some("sowah"));
    }

    #[test]
    fn refuses_a_hostaddr_that_overrides_the_url() {
        check!(
            refuse_hostaddr(Some("192.0.2.1".into()))
                .unwrap_err()
                .to_string()
                == "PGHOSTADDR is set, which sqlx would connect to instead of the URL's host"
        );
        assert!(let Ok(()) = refuse_hostaddr(Some("".into())), "sqlx ignores an empty one");
        assert!(let Ok(()) = refuse_hostaddr(None));
    }

    #[test]
    fn rejects_what_isnt_a_url() {
        assert!(let PostgresUrlErrorKind::Malformed(_) = kind("not a url"));
        assert!(let PostgresUrlErrorKind::Malformed(_) = kind(""));
        assert!(let PostgresUrlErrorKind::Malformed(_) = kind("postgres://db:notaport/app"));
        check!(
            "postgres://db:notaport/app"
                .parse::<PostgresUrl>()
                .unwrap_err()
                .to_string()
                == "PostgresUrl isn't a URL: invalid port number"
        );
    }

    #[test]
    fn rejects_a_query_key_set_twice() {
        check!(
            kind("postgres://db/app?sslmode=verify-full&sslmode=disable")
                == PostgresUrlErrorKind::RepeatedQueryKey
        );
        check!(
            "postgres://db/app?sslmode=verify-full&sslmode=disable"
                .parse::<PostgresUrl>()
                .unwrap_err()
                .to_string()
                == "PostgresUrl can't set a query key twice"
        );
    }

    #[test]
    fn rejects_a_url_sqlx_cant_read() {
        for url in [
            "postgres://app:%FF@db/app",
            "postgres://%FF@db/app",
            "postgres://db/%FF",
        ] {
            check!(kind(url) == PostgresUrlErrorKind::Unreadable, "{url}");
        }
    }

    #[test]
    fn rejects_another_scheme() {
        check!(kind("mysql://app@db/app") == PostgresUrlErrorKind::Scheme("mysql".to_owned()));
        check!(
            "http://db/app"
                .parse::<PostgresUrl>()
                .unwrap_err()
                .to_string()
                == "PostgresUrl can't have the scheme 'http', only postgres or postgresql"
        );
    }

    #[test]
    fn takes_the_query_keys_for_tls_and_the_client_name() {
        let url = "postgres://db/app?sslmode=verify-full&sslrootcert=/ca.pem&sslcert=/c.pem\
                   &sslkey=/c.key&application_name=api";

        assert!(let Ok(_) = url.parse::<PostgresUrl>());
    }

    #[test]
    fn rejects_a_query_key_that_overrides_the_url() {
        for key in [
            "password", "dbname", "user", "host", "hostaddr", "port", "passwd",
        ] {
            check!(
                kind(&format!("postgres://app@db/app?{key}=s3cr3t"))
                    == PostgresUrlErrorKind::QueryKey,
                "{key}"
            );
        }
        check!(
            "postgres://db/app?sslmode=require&dbname=other"
                .parse::<PostgresUrl>()
                .unwrap_err()
                .to_string()
                == "PostgresUrl can't have a query key other than sslmode, sslrootcert, sslcert, \
                    sslkey, application_name"
        );
    }

    #[test]
    fn rejects_an_sslmode_sqlx_doesnt_know() {
        check!(kind("postgres://db/app?sslmode=bogus") == PostgresUrlErrorKind::Unreadable);
    }

    #[test]
    fn rejects_a_fragment() {
        check!(kind("postgres://db/app#frag") == PostgresUrlErrorKind::Fragment);
    }

    #[test]
    fn rejects_a_url_without_a_host() {
        for url in [
            "postgres://",
            "postgres:///",
            "postgres:///app",
            "postgres:",
        ] {
            check!(kind(url) == PostgresUrlErrorKind::NoHost, "{url}");
        }
        check!(
            "postgres:///app"
                .parse::<PostgresUrl>()
                .unwrap_err()
                .to_string()
                == "PostgresUrl needs a host"
        );
    }

    #[test]
    fn errors_never_show_the_password() {
        for url in [
            "postgres://app:s3cr3t@db",
            "postgres://app:s3cr3t@db/a%22s3cr3t",
            "mysql://app:s3cr3t@db/app",
            "postgres://app:s3cr3t@db:notaport/app",
            "postgres://app@db/app?password=s3cr3t",
            "postgres://app:?s3cr3t@db/app",
            "postgres://app:s3cr3t@db/app#s3cr3t",
        ] {
            let error = url.parse::<PostgresUrl>().unwrap_err();
            check!(!error.to_string().contains("s3cr3t"), "{url}");
            check!(!format!("{error:?}").contains("s3cr3t"), "{url}");
        }
    }

    #[test]
    fn from_env_reads_the_url() {
        let env = Env::from_pairs([("DB_URL", "postgres://app:s3cr3t@db:5432/nova-el")]);

        let url = PostgresUrl::from_env(&env, "DB").unwrap();
        check!(url == "postgres://app:s3cr3t@db:5432/nova-el".parse().unwrap());
        check!(url.database().as_str() == "nova-el");
    }

    #[test]
    fn from_env_needs_a_valid_url_naming_a_database() {
        let unset = PostgresUrl::from_env(&Env::new(|_| None), "DB").unwrap_err();
        check!(unset.name() == "DB_URL");
        check!(unset.is_unset());

        for value in ["http://db/app", "postgres://db"] {
            let invalid =
                PostgresUrl::from_env(&Env::from_pairs([("DB_URL", value)]), "DB").unwrap_err();
            check!(invalid.name() == "DB_URL", "{value}");
            check!(!invalid.is_unset(), "{value}");
        }
    }

    #[test]
    fn from_env_ignores_a_database_variable() {
        let env = Env::from_pairs([("DB_URL", "postgres://db/sowah"), ("DB_DB", "other")]);

        let url = PostgresUrl::from_env(&env, "DB").unwrap();
        check!(url.database().as_str() == "sowah");
    }
}

#[cfg(test)]
mod props {
    use proptest::prelude::*;
    use proptest::property_test;

    use super::*;

    /// Up to 3 characters, often ones a URL reads as a delimiter, as an unencoded password has.
    fn delimiters() -> impl Strategy<Value = String> {
        prop::collection::vec(
            prop_oneof![
                Just('?'),
                Just('#'),
                Just('@'),
                Just('/'),
                Just(':'),
                Just('%'),
                Just('&'),
                Just('='),
                Just(' '),
                Just('['),
                any::<char>()
            ],
            0..4,
        )
        .prop_map(|chars| chars.into_iter().collect())
    }

    #[property_test]
    fn never_shows_the_password(
        #[strategy = delimiters()] before: String,
        #[strategy = delimiters()] after: String,
        #[strategy = prop_oneof![
            Just(""),
            Just("/"),
            Just("?sslmode=require"),
            Just("/app"),
            Just("/app?sslmode=require"),
        ]]
        rest: &'static str,
    ) {
        // Lowercase, so it reads the same if the URL takes it for the host.
        let url = format!("postgres://app:{before}s3cr3t{after}@db:5432{rest}");

        let shown = match url.parse::<PostgresUrl>() {
            Ok(url) => format!("{url} {url:?}"),
            Err(error) => format!("{error} {error:?}"),
        };
        prop_assert!(!shown.contains("s3cr3t"), "{}", shown);
    }
}
