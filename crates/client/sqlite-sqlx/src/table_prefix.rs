//! [`TablePrefix`], what a crate's tables and indexes are named with in a SQLite
//! database.

use std::fmt;

uima_core::text!(
    /// What a crate's tables and indexes are named with, so two stores of one crate in
    /// a database each have tables of their own, as a Postgres schema keeps them.
    ///
    /// It has 1 to 63 lowercase ASCII letters, digits or `_`, as a Postgres `Schema`
    /// does, so an app moving between the two keeps its names. It starts with a letter,
    /// and isn't `sqlite` or starts with `sqlite_`, the names SQLite keeps for itself.
    pub TablePrefix,
    len = 1..=63,
    chars = |c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_',
    rule: TablePrefixErrorKind = |s| {
        if !s.starts_with(|c: char| c.is_ascii_lowercase()) {
            Err(TablePrefixErrorKind::NoLeadingLetter)
        } else if s == "sqlite" || s.starts_with("sqlite_") {
            Err(TablePrefixErrorKind::Reserved)
        } else {
            Ok(())
        }
    },
);

impl TablePrefix {
    /// `{prefix}_{name}`, for a statement to name the table or index `name` by.
    pub fn table(&self, name: &'static str) -> String {
        format!("{self}_{name}")
    }
}

/// The rule a [`TablePrefix`] breaks, besides its length and characters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TablePrefixErrorKind {
    /// Starts with a digit or `_`, where a name SQLite reads unquoted starts with a
    /// letter.
    NoLeadingLetter,
    /// Is `sqlite` or starts with `sqlite_`, which would name tables as SQLite names
    /// its own.
    Reserved,
}

impl fmt::Display for TablePrefixErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoLeadingLetter => f.write_str("must start with a lowercase letter"),
            Self::Reserved => f.write_str(
                "can't be 'sqlite' or start with 'sqlite_', names SQLite keeps for itself",
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use uima_testing::check;

    use super::*;

    #[test]
    fn takes_lowercase_letters_digits_and_underscores_after_a_letter() {
        for name in [
            "auth_users",
            "locks",
            "a1",
            "a_",
            "sqlitex",
            &"a".repeat(63),
        ] {
            check!(TablePrefix::new(name).is_ok(), "{name}");
        }
    }

    #[test]
    fn rejects_a_name_too_long_or_that_would_break_a_statement() {
        for name in [
            "",
            &"a".repeat(64),
            "Auth",
            r#"a"b"#,
            "a b",
            "a;b",
            "a-b",
            "a.b",
            "資料",
            "1a",
            "_a",
        ] {
            check!(TablePrefix::new(name).is_err(), "{name}");
        }
        let error = TablePrefix::new("1a").unwrap_err().to_string();
        check!(error == "TablePrefix must start with a lowercase letter");
    }

    #[test]
    fn rejects_a_name_sqlite_keeps_for_itself() {
        for name in ["sqlite", "sqlite_auth"] {
            let error = TablePrefix::new(name).unwrap_err().to_string();
            check!(
                error
                    == "TablePrefix can't be 'sqlite' or start with 'sqlite_', names SQLite keeps \
                        for itself",
                "{name}"
            );
        }
    }

    #[test]
    fn names_a_table_with_it() {
        let prefix = TablePrefix::new("auth_users").unwrap();
        check!(prefix.table("uima_locks") == "auth_users_uima_locks");
    }
}
