//! [`Schema`], a Postgres schema's name.

use std::fmt;

uima_core::text!(
    /// A Postgres schema's name.
    ///
    /// It has 1 to 63 lowercase ASCII letters, digits or `_`, isn't `public` or
    /// `information_schema`, and doesn't start with `pg_`.
    pub Schema,
    len = 1..=63,
    chars = |c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_',
    rule: SchemaErrorKind = |s| match s {
        // `public` is where the app's own tables go, which a `Schema` keeps the crate's apart from.
        "public" | "information_schema" => Err(SchemaErrorKind::Reserved),
        _ if s.starts_with("pg_") => Err(SchemaErrorKind::Reserved),
        _ => Ok(()),
    },
);

impl Schema {
    /// `"schema".table`, for a statement to name `table` by.
    pub fn table(&self, table: &'static str) -> String {
        format!(r#""{self}".{table}"#)
    }
}

/// The rule a [`Schema`] breaks, besides its length and characters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SchemaErrorKind {
    /// Is `public` or `information_schema`, or starts with `pg_`.
    Reserved,
}

impl fmt::Display for SchemaErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Reserved => f.write_str(
                "can't be 'public' or 'information_schema' or start with 'pg_', schemas Postgres \
                 makes for itself",
            ),
        }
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
            "é",
            "a²",
            "a$",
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
    fn rejects_a_name_postgres_keeps_for_itself_or_gives_every_role() {
        for name in ["pg_auth", "pg_", "public", "information_schema"] {
            let error = Schema::new(name).unwrap_err().to_string();
            check!(
                error
                    == "Schema can't be 'public' or 'information_schema' or start with 'pg_', \
                        schemas Postgres makes for itself",
                "{name}: {error}"
            );
        }
        for name in ["pga", "a_pg_b", "publics", "information"] {
            check!(Schema::new(name).is_ok(), "{name}");
        }
    }

    #[test]
    fn names_a_table_in_it_quoted() {
        let schema = Schema::new("auth_users").unwrap();
        check!(schema.table("uima_locks") == r#""auth_users".uima_locks"#);
    }
}
