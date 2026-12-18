//! Checks on the shape of the item a derive takes, such as an enum or a struct with
//! named fields.

use syn::punctuated::Punctuated;

/// Refuses an item with generics.
///
/// `what` is the macro's name, for the message.
///
/// # Errors
///
/// Fails with a [`syn::Error`] at the generics when there are any.
pub fn no_generics(generics: &syn::Generics, what: &str) -> syn::Result<()> {
    if generics.params.is_empty() {
        return Ok(());
    }
    Err(syn::Error::new_spanned(
        generics,
        format!("`{what}` doesn't support generics"),
    ))
}

/// The enum `input` is.
///
/// # Errors
///
/// Fails with a [`syn::Error`] at the type's name when `input` isn't an enum.
pub fn data_enum<'a>(input: &'a syn::DeriveInput, what: &str) -> syn::Result<&'a syn::DataEnum> {
    match &input.data {
        syn::Data::Enum(data) => Ok(data),
        syn::Data::Struct(_) | syn::Data::Union(_) => Err(syn::Error::new(
            input.ident.span(),
            format!("`{what}` only supports enums"),
        )),
    }
}

/// The named fields of the struct `input` is.
///
/// # Errors
///
/// Fails with a [`syn::Error`] at the type's name when `input` isn't a struct or is
/// a unit struct, and at its fields when they aren't named.
pub fn named_fields<'a>(
    input: &'a syn::DeriveInput,
    what: &str,
) -> syn::Result<&'a Punctuated<syn::Field, syn::Token![,]>> {
    let syn::Data::Struct(data) = &input.data else {
        return Err(syn::Error::new(
            input.ident.span(),
            format!("`{what}` only supports structs"),
        ));
    };
    let message = format!("`{what}` needs named fields");
    match &data.fields {
        syn::Fields::Named(fields) => Ok(&fields.named),
        syn::Fields::Unnamed(fields) => Err(syn::Error::new_spanned(fields, message)),
        syn::Fields::Unit => Err(syn::Error::new(input.ident.span(), message)),
    }
}

#[cfg(test)]
mod tests {
    use uima_testing::{assert, check};

    use super::*;

    fn input(text: &str) -> syn::DeriveInput {
        syn::parse_str(text).unwrap()
    }

    #[test]
    fn no_generics_refuses_any_parameter() {
        check!(no_generics(&input("struct A;").generics, "metrics").is_ok());
        for text in [
            "struct A<T>(T);",
            "struct A<'a>(&'a u8);",
            "struct A<const N: usize>;",
        ] {
            assert!(let Err(error) = no_generics(&input(text).generics, "metrics"), "{text}");
            check!(error.to_string() == "`metrics` doesn't support generics");
        }
    }

    #[test]
    fn data_enum_gives_only_an_enum() {
        let an_enum = input("enum A { B, C }");
        assert!(let Ok(data) = data_enum(&an_enum, "ApiError"));
        check!(data.variants.len() == 2);
        for text in ["struct A;", "union A { b: u8 }"] {
            let other = input(text);
            assert!(let Err(error) = data_enum(&other, "ApiError"), "{text}");
            check!(error.to_string() == "`ApiError` only supports enums");
        }
    }

    #[test]
    fn named_fields_gives_only_a_structs_named_fields() {
        let named = input("struct A { b: u8, c: u8 }");
        assert!(let Ok(fields) = named_fields(&named, "HasPort"));
        check!(fields.len() == 2);
        let empty = input("struct A {}");
        assert!(let Ok(fields) = named_fields(&empty, "HasPort"));
        check!(fields.is_empty());

        for (text, message) in [
            ("enum A { B }", "`HasPort` only supports structs"),
            ("union A { b: u8 }", "`HasPort` only supports structs"),
            ("struct A(u8);", "`HasPort` needs named fields"),
            ("struct A;", "`HasPort` needs named fields"),
        ] {
            let other = input(text);
            assert!(let Err(error) = named_fields(&other, "HasPort"), "{text}");
            check!(error.to_string() == message, "{text}");
        }
    }
}
