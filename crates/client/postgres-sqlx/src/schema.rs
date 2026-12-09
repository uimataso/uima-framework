//! [`Schema`], a Postgres schema's name.

use std::fmt;

/// The rule a [`Schema`] breaks when it starts with `pg_`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reserved;

impl fmt::Display for Reserved {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("can't start with 'pg_', which Postgres keeps for its own schemas")
    }
}

uima_core::text!(
    /// A Postgres schema's name, of 1 to 63 lowercase ASCII letters, digits or `_`, not starting
    /// with `pg_`. It fits Postgres' identifier limit, can be quoted into SQL, and has no uppercase
    /// that unquoted SQL would fold.
    pub Schema,
    len = 1..=63,
    chars = |c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_',
    rule: Reserved = |s| if s.starts_with("pg_") { Err(Reserved) } else { Ok(()) },
);

impl Schema {
    /// `table` in this schema, quoted, for a statement to name it by.
    pub fn table(&self, table: &str) -> String {
        format!(r#""{self}".{table}"#)
    }
}

#[cfg(test)]
mod tests {
    use uima_testing::check;

    use super::*;

    #[test]
    fn takes_lowercase_letters_digits_and_underscores() {
        for name in ["auth_users", "locks", "a1", "_", &"a".repeat(63)] {
            check!(Schema::new(name).is_ok(), "{name}");
        }
    }

    #[test]
    fn rejects_what_could_break_out_of_quotes_or_get_cut() {
        for name in [
            "",
            &"a".repeat(64),
            r#"a"b"#,
            "a b",
            "a;b",
            "a-b",
            "a.b",
            "資料",
        ] {
            check!(Schema::new(name).is_err(), "{name}");
        }
    }

    #[test]
    fn rejects_uppercase_which_unquoted_sql_would_fold() {
        for name in ["Auth", "A"] {
            check!(Schema::new(name).is_err(), "{name}");
        }
    }

    #[test]
    fn rejects_a_name_postgres_keeps_for_itself() {
        for name in ["pg_auth", "pg_"] {
            check!(Schema::new(name).is_err(), "{name}");
        }
        check!(Schema::new("pga").is_ok());
    }

    #[test]
    fn names_a_table_in_it_quoted() {
        let schema = Schema::new("auth_users").unwrap();
        check!(schema.table("uima_locks") == r#""auth_users".uima_locks"#);
    }
}
