use heck::ToSnakeCase as _;
use proc_macro2::TokenStream;
use quote::quote;
use syn::ext::IdentExt as _;
use syn::spanned::Spanned as _;

#[cfg(test)]
mod tests;

pub fn expand(input: TokenStream) -> syn::Result<TokenStream> {
    let input: syn::DeriveInput = syn::parse2(input)?;
    let syn::Data::Enum(data) = &input.data else {
        return Err(syn::Error::new(
            input.ident.span(),
            "`LabelValue` only supports enums",
        ));
    };
    if !input.generics.params.is_empty() {
        return Err(syn::Error::new(
            input.generics.span(),
            "`LabelValue` doesn't support generics",
        ));
    }

    let mut krate = None;
    for attr in input.attrs.iter().filter(|a| a.path().is_ident("label")) {
        attr.parse_nested_meta(|meta| {
            if !meta.path.is_ident("crate") {
                return Err(meta.error("expected `crate` on the enum"));
            }
            let path = meta.value()?.parse()?;
            crate::once(&mut krate, path, &meta)
        })?;
    }
    let krate = crate::crate_path(krate);

    let mut values: Vec<(String, &syn::Ident)> = Vec::new();
    let mut arms = Vec::new();
    for variant in &data.variants {
        if !matches!(variant.fields, syn::Fields::Unit) {
            return Err(syn::Error::new(
                variant.span(),
                "`LabelValue` only supports unit variants",
            ));
        }
        let mut rename = None;
        for attr in variant.attrs.iter().filter(|a| a.path().is_ident("label")) {
            attr.parse_nested_meta(|meta| {
                if !meta.path.is_ident("rename") {
                    return Err(meta.error("expected `rename` on a variant"));
                }
                let value = meta.value()?.parse::<syn::LitStr>()?.value();
                crate::once(&mut rename, value, &meta)
            })?;
        }
        let value = rename.unwrap_or_else(|| variant.ident.unraw().to_string().to_snake_case());
        if let Some((_, other)) = values.iter().find(|(seen, _)| *seen == value) {
            return Err(syn::Error::new(
                variant.ident.span(),
                format!("`{other}` already has the value `{value}`"),
            ));
        }
        let ident = &variant.ident;
        arms.push(quote! {
            Self::#ident => #krate::SharedString::const_str(#value),
        });
        values.push((value, ident));
    }

    let ident = &input.ident;
    Ok(quote! {
        impl #krate::LabelValue for #ident {
            fn label_value(&self) -> #krate::SharedString {
                match *self { #(#arms)* }
            }
        }
    })
}
