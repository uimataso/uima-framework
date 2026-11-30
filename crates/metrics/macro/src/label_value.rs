use heck::ToSnakeCase as _;
use proc_macro2::TokenStream;
use quote::quote;
use syn::ext::IdentExt as _;
use uima_macro_util::Errors;
use uima_macro_util::attr::{crate_path, nested_meta, once};
use uima_macro_util::input::{data_enum, no_generics};

#[cfg(test)]
mod tests;

pub fn expand(input: TokenStream) -> syn::Result<TokenStream> {
    let input: syn::DeriveInput = syn::parse2(input)?;
    let krate = crate_path(&input, "label", "::uima_metrics")?;

    // An input the derive refuses still gets an impl, so that the uses of it give no errors of
    // their own.
    let (error, value) = match values(&input) {
        Ok(values) => {
            let arms = values.iter().map(
                |(value, ident)| quote!(Self::#ident => #krate::SharedString::const_str(#value),),
            );
            (None, quote!(match *self { #(#arms)* }))
        }
        Err(error) => (
            Some(error.into_compile_error()),
            quote!(::core::unreachable!()),
        ),
    };

    let ident = &input.ident;
    let (impl_generics, ty_generics, where_clause) = input.generics.split_for_impl();
    Ok(quote! {
        #error

        #[automatically_derived]
        impl #impl_generics #krate::LabelValue for #ident #ty_generics #where_clause {
            fn label_value(&self) -> #krate::SharedString {
                #value
            }
        }
    })
}

/// Each variant's value, with the variant.
fn values(input: &syn::DeriveInput) -> syn::Result<Vec<(String, &syn::Ident)>> {
    let data = data_enum(input, "LabelValue")?;
    no_generics(&input.generics, "LabelValue")?;

    let mut errors = Errors::default();
    let mut values: Vec<(String, &syn::Ident)> = Vec::new();
    for variant in &data.variants {
        let Some(value) = errors.ok(value(variant)) else {
            continue;
        };
        if let Some((_, other)) = values.iter().find(|(seen, _)| *seen == value) {
            errors.push(syn::Error::new(
                variant.ident.span(),
                format!("`{other}` already has the value `{value}`"),
            ));
            continue;
        }
        values.push((value, &variant.ident));
    }
    errors.finish()?;
    Ok(values)
}

/// The variant's value, from `rename` or its name.
fn value(variant: &syn::Variant) -> syn::Result<String> {
    if !matches!(variant.fields, syn::Fields::Unit) {
        return Err(syn::Error::new_spanned(
            &variant.fields,
            "`LabelValue` only supports unit variants",
        ));
    }
    let mut rename = None;
    nested_meta(&variant.attrs, "label", |meta| {
        if !meta.path.is_ident("rename") {
            return Err(meta.error("expected `rename` on a variant"));
        }
        let value = meta.value()?.parse::<syn::LitStr>()?.value();
        once(&mut rename, value, &meta)
    })?;
    Ok(rename.unwrap_or_else(|| variant.ident.unraw().to_string().to_snake_case()))
}
