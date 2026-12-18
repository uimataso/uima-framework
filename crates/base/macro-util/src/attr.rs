//! Reading a derive's attributes, one key at a time.

use syn::meta::ParseNestedMeta;

/// Reads every `#[<name>(..)]` among `attrs`, one key at a time.
///
/// # Errors
///
/// Fails with the first [`syn::Error`] an attribute doesn't parse with, or `logic`
/// returns.
pub fn nested_meta(
    attrs: &[syn::Attribute],
    name: &str,
    mut logic: impl FnMut(ParseNestedMeta<'_>) -> syn::Result<()>,
) -> syn::Result<()> {
    for attr in attrs.iter().filter(|a| a.path().is_ident(name)) {
        attr.parse_nested_meta(&mut logic)?;
    }
    Ok(())
}

/// Sets `slot` to `value`, unless the key in `meta` was given before.
///
/// # Errors
///
/// Fails with a [`syn::Error`] at the key when `slot` is already set.
pub fn once<T>(slot: &mut Option<T>, value: T, meta: &ParseNestedMeta<'_>) -> syn::Result<()> {
    if slot.is_some() {
        return Err(twice(meta));
    }
    *slot = Some(value);
    Ok(())
}

/// Sets `slot`, for a key without a value, unless the key in `meta` was given
/// before.
///
/// # Errors
///
/// Fails with a [`syn::Error`] at the key when `slot` is already set.
pub fn flag(slot: &mut bool, meta: &ParseNestedMeta<'_>) -> syn::Result<()> {
    if *slot {
        return Err(twice(meta));
    }
    *slot = true;
    Ok(())
}

fn twice(meta: &ParseNestedMeta<'_>) -> syn::Error {
    let key = meta
        .path
        .get_ident()
        .map(ToString::to_string)
        .unwrap_or_default();
    meta.error(format!("`{key}` is given twice"))
}

/// The error for the key in `meta`, which is none of `keys`.
pub fn unknown_key(meta: &ParseNestedMeta<'_>, keys: &[&str]) -> syn::Error {
    meta.error(expected(keys))
}

/// The error message that lists `keys`, such as "expected `a`, `b` or `c`".
fn expected(keys: &[&str]) -> String {
    let keys: Vec<String> = keys.iter().map(|key| format!("`{key}`")).collect();
    match keys.as_slice() {
        [rest @ .., last] if !rest.is_empty() => {
            format!("expected {} or {last}", rest.join(", "))
        }
        _ => format!("expected {}", keys.concat()),
    }
}

/// The path to the crate a derive's code goes through, which is what
/// `#[<attr>(crate = path)]` on `input` gives, or else `default`, such as
/// `::uima_metrics`.
///
/// `crate` is the only key `attr` takes on the type itself.
///
/// # Errors
///
/// Fails with a [`syn::Error`] when `#[<attr>(..)]` has a key other than `crate`,
/// gives `crate` twice, or gives it a value that isn't a path.
///
/// # Panics
///
/// When `default` isn't a path.
pub fn crate_path(input: &syn::DeriveInput, attr: &str, default: &str) -> syn::Result<syn::Path> {
    let on = match input.data {
        syn::Data::Struct(_) => "struct",
        syn::Data::Enum(_) => "enum",
        syn::Data::Union(_) => "union",
    };
    let mut krate = None;
    nested_meta(&input.attrs, attr, |meta| {
        if !meta.path.is_ident("crate") {
            return Err(meta.error(format!("expected `crate` on the {on}")));
        }
        let path = meta.value()?.parse()?;
        once(&mut krate, path, &meta)
    })?;
    Ok(krate.unwrap_or_else(|| syn::parse_str(default).expect("the default is a path")))
}

#[cfg(test)]
mod tests {
    use uima_testing::{assert, check};

    use super::*;

    fn messages(error: syn::Error) -> Vec<String> {
        error.into_iter().map(|e| e.to_string()).collect()
    }

    fn path(input: &str) -> syn::Result<String> {
        let input: syn::DeriveInput = syn::parse_str(input).unwrap();
        let path = crate_path(&input, "label", "::uima_metrics")?;
        Ok(path
            .segments
            .iter()
            .map(|s| s.ident.to_string())
            .collect::<Vec<_>>()
            .join("::"))
    }

    /// What `#[api(..)]` on `input` gives, which is `code`, once, and the flag
    /// `no_data`.
    fn keys(input: &str) -> syn::Result<(Option<String>, bool)> {
        let input: syn::DeriveInput = syn::parse_str(input).unwrap();
        let (mut code, mut no_data) = (None, false);
        nested_meta(&input.attrs, "api", |meta| {
            if meta.path.is_ident("code") {
                let value = meta.value()?.parse::<syn::LitStr>()?.value();
                once(&mut code, value, &meta)
            } else if meta.path.is_ident("no_data") {
                flag(&mut no_data, &meta)
            } else {
                Err(unknown_key(&meta, &["code", "no_data"]))
            }
        })?;
        Ok((code, no_data))
    }

    #[test]
    fn nested_meta_reads_each_attribute_of_the_name() {
        assert!(let Ok((code, no_data)) = keys("#[api(code = \"a\")] #[doc = \"A.\"] #[api(no_data)] enum A {}"));
        check!(code.as_deref() == Some("a"));
        check!(no_data);

        assert!(let Ok((code, no_data)) = keys("#[other(name = 1)] enum A {}"));
        check!(code == None);
        check!(!no_data);
    }

    #[test]
    fn a_key_is_given_once_and_is_one_of_those_known() {
        for (input, message) in [
            (
                "#[api(code = \"a\", code = \"b\")] enum A {}",
                "`code` is given twice",
            ),
            (
                "#[api(no_data)] #[api(no_data)] enum A {}",
                "`no_data` is given twice",
            ),
            (
                "#[api(status = 404)] enum A {}",
                "expected `code` or `no_data`",
            ),
        ] {
            assert!(let Err(error) = keys(input), "{input}");
            check!(messages(error) == [message], "{input}");
        }
    }

    #[test]
    fn expected_lists_the_keys() {
        check!(expected(&["a"]) == "expected `a`");
        check!(expected(&["a", "b"]) == "expected `a` or `b`");
        check!(expected(&["a", "b", "c"]) == "expected `a`, `b` or `c`");
    }

    #[test]
    fn crate_path_is_the_one_given_or_the_default() {
        check!(path("enum A {}").unwrap() == "uima_metrics");
        check!(path("#[label(crate = renamed::metrics)] enum A {}").unwrap() == "renamed::metrics");
        check!(
            path("#[other(crate = renamed)] struct A;").unwrap() == "uima_metrics",
            "another attribute's"
        );
    }

    #[test]
    fn crate_path_takes_crate_once_and_nothing_else() {
        for (input, message) in [
            (
                "#[label(crate = a)] #[label(crate = b)] enum A {}",
                "`crate` is given twice",
            ),
            (
                "#[label(rename = \"a\")] enum A {}",
                "expected `crate` on the enum",
            ),
            (
                "#[label(rename = \"a\")] struct A;",
                "expected `crate` on the struct",
            ),
        ] {
            assert!(let Err(error) = path(input), "{input}");
            check!(messages(error) == [message], "{input}");
        }
    }
}
