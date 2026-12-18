//! The derive macro of `uima-http-axum-api`, to use from there.

use proc_macro::TokenStream;
use proc_macro2::TokenStream as TokenStream2;
use quote::quote;
use uima_macro_util::attr::crate_path;

/// Implements axum's `IntoResponse` for a type that implements `ApiError` and
/// `Debug`, through `uima_http_axum_api::error_response`.
///
/// `#[into_response(crate = path)]` on the type names `uima_http_axum_api`, for an
/// app that renames it.
///
/// # Panics
///
/// Its `into_response` panics as `uima_http_axum_api::error_response` does, when
/// the error's `data` panics, as the derived one does in a build with
/// `debug_assertions` for a field that fails to serialize.
#[proc_macro_derive(IntoResponse, attributes(into_response))]
pub fn derive_into_response(input: TokenStream) -> TokenStream {
    expand(input.into())
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}

fn expand(input: TokenStream2) -> syn::Result<TokenStream2> {
    let input: syn::DeriveInput = syn::parse2(input)?;
    let krate = crate_path(&input, "into_response", "::uima_http_axum_api")?;
    let ident = &input.ident;
    let mut generics = input.generics.clone();
    // So a generic type's impl holds where the type is an `ApiError` and `Debug`.
    generics
        .make_where_clause()
        .predicates
        .push(syn::parse_quote!(Self: #krate::__private::ApiError + ::core::fmt::Debug));
    let (impl_generics, ty_generics, where_clause) = generics.split_for_impl();
    let response = quote!(#krate::__private::axum::response);
    Ok(quote! {
        #[automatically_derived]
        impl #impl_generics #response::IntoResponse for #ident #ty_generics #where_clause {
            fn into_response(self) -> #response::Response {
                #krate::error_response(&self)
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use uima_testing::check;

    use super::*;

    #[test]
    fn crate_names_the_path_the_code_goes_through() {
        let input = quote!(
            #[into_response(crate = renamed)]
            struct A<T>(T);
        );

        let output = expand(input).unwrap().to_string();

        check!(output.contains("renamed :: error_response"), "{output}");
        check!(
            output.contains("renamed :: __private :: ApiError"),
            "{output}"
        );
        check!(
            output.contains("renamed :: __private :: axum :: response"),
            "{output}"
        );
        check!(!output.contains("uima_http_axum_api"), "{output}");
    }
}
