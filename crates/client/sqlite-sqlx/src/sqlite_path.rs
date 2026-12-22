//! [`SqlitePath`], the path of a SQLite database file.

use std::fmt;
use std::path::Path;
use std::str::FromStr;

use uima_config::{Env, EnvError};

uima_core::text!(
    /// The path of a SQLite database file, such as `/data/app.sqlite3`, relative to the
    /// working directory unless it starts with `/`.
    ///
    /// It has 1 to 4096 characters and no control character, and isn't `:memory:` or a
    /// `file:` URI, which SQLite would open as something other than the file.
    pub SqlitePath,
    len = 1..=4096,
    chars = |c| !c.is_control(),
    trim = false,
    rule: SqlitePathErrorKind = |s| {
        if s == ":memory:" {
            Err(SqlitePathErrorKind::InMemory)
        } else if s.get(..5).is_some_and(|start| start.eq_ignore_ascii_case("file:")) {
            Err(SqlitePathErrorKind::FileUri)
        } else {
            Ok(())
        }
    },
);

impl SqlitePath {
    /// Reads `{prefix}_PATH` (required), checked as [`new`](Self::new) checks it.
    ///
    /// # Errors
    ///
    /// Fails with [`EnvError`] when the variable is unset or [`new`](Self::new) fails
    /// on it.
    pub fn from_env(env: &Env, prefix: &str) -> Result<Self, EnvError> {
        env.var(&format!("{prefix}_PATH"))
            .parse(Self::from_str)
            .required()
    }

    /// The path, to open the file by.
    pub fn as_path(&self) -> &Path {
        Path::new(self.as_str())
    }

    /// The directory the file is in, `.` for a bare file name such as `app.sqlite3`.
    pub fn dir(&self) -> &Path {
        match self.as_path().parent() {
            Some(dir) if !dir.as_os_str().is_empty() => dir,
            _ => Path::new("."),
        }
    }
}

/// The rule a [`SqlitePath`] breaks, besides its length and characters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SqlitePathErrorKind {
    /// Is `:memory:`, which SQLite opens as a database in memory.
    InMemory,
    /// Starts with `file:`, which SQLite opens as a URI whose query can change how it
    /// opens.
    FileUri,
}

impl fmt::Display for SqlitePathErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InMemory => f.write_str("can't be ':memory:', a database in memory"),
            Self::FileUri => f.write_str("can't start with 'file:', which SQLite reads as a URI"),
        }
    }
}

#[cfg(test)]
mod tests {
    use uima_testing::check;

    use super::*;

    #[test]
    fn takes_a_file_s_path() {
        for path in [
            "app.sqlite3",
            "/data/app.sqlite3",
            "./a b/app.db",
            "資料.db",
        ] {
            check!(SqlitePath::new(path).map(|p| p.into_string()) == Ok(path.to_owned()));
        }
    }

    #[test]
    fn rejects_what_sqlite_wouldnt_open_as_the_file() {
        for (path, message) in [
            (
                ":memory:",
                "SqlitePath can't be ':memory:', a database in memory",
            ),
            (
                "file:app.db",
                "SqlitePath can't start with 'file:', which SQLite reads as a URI",
            ),
            (
                "FILE:app.db?mode=ro",
                "SqlitePath can't start with 'file:', which SQLite reads as a URI",
            ),
        ] {
            let error = SqlitePath::new(path).unwrap_err().to_string();
            check!(error == message, "{path:?}");
        }
        // The text type's own errors, whose messages uima-core's `text!` tests check.
        for (path, start) in [
            ("", "SqlitePath"),
            ("a\0b", "SqlitePath can't contain"),
            ("a\nb", "SqlitePath can't contain"),
        ] {
            let error = SqlitePath::new(path).unwrap_err().to_string();
            check!(error.starts_with(start), "{path:?}: {error}");
        }
        check!(SqlitePath::new("a".repeat(4097)).is_err());
        check!(SqlitePath::new("./file:app.db").is_ok());
    }

    #[test]
    fn its_directory_is_the_working_one_for_a_bare_file_name() {
        for (path, dir) in [
            ("app.sqlite3", "."),
            ("/data/app.sqlite3", "/data"),
            ("./a b/app.db", "./a b"),
        ] {
            check!(
                SqlitePath::new(path).unwrap().dir() == Path::new(dir),
                "{path}"
            );
        }
    }

    #[test]
    fn reads_the_path_from_the_environment() {
        let env = Env::from_pairs([("DB_PATH", "/data/app.sqlite3")]);
        check!(SqlitePath::from_env(&env, "DB").unwrap().as_str() == "/data/app.sqlite3");

        let error = SqlitePath::from_env(&Env::from_pairs([("DB_PATH", ":memory:")]), "DB");
        check!(error.unwrap_err().name() == "DB_PATH");
        let missing = SqlitePath::from_env(&Env::new(|_| None), "DB");
        check!(missing.unwrap_err().name() == "DB_PATH");
    }
}
