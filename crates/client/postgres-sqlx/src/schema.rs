//! [`Schema`], a Postgres schema's name.

use std::fmt;

uima_core::text!(
    /// A Postgres schema's name, of 1 to 63 lowercase ASCII letters, digits or `_`, not `public`
    /// or `information_schema` and not starting with `pg_`. It fits Postgres' identifier limit,
    /// can be quoted into SQL, and has no uppercase that unquoted SQL would fold. `public` holds
    /// the app's own unqualified tables, so tables there aren't kept apart from them.
    pub Schema,
    len = 1..=63,
    chars = |c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_',
    rule: SchemaErrorKind = |s| match s {
        "public" | "information_schema" => Err(SchemaErrorKind::Reserved),
        _ if s.starts_with("pg_") => Err(SchemaErrorKind::Reserved),
        _ => Ok(()),
    },
);

impl Schema {
    /// `table` in this schema, for a statement to name it by. The schema is quoted and `table`
    /// isn't, so `table` is a name the crate writes, such as `uima_locks`.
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
                error.contains("can't be 'public' or 'information_schema' or start with 'pg_'"),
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
