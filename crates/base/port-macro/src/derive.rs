use proc_macro2::TokenStream;
use quote::quote;
use syn::punctuated::Punctuated;
use uima_macro_util::Errors;
use uima_macro_util::input::named_fields;

pub fn expand(input: TokenStream) -> syn::Result<TokenStream> {
    let input: syn::DeriveInput = syn::parse2(input)?;
    let fields = named_fields(&input, "HasPort")?;

    let ident = &input.ident;
    let (impl_generics, ty_generics, where_clause) = input.generics.split_for_impl();
    let mut errors = Errors::default();
    let mut seen: Vec<String> = Vec::new();
    let mut impls = Vec::new();

    for field in fields {
        let field_ident = &field.ident;
        let ty = &field.ty;
        for port in errors.ok(ports(&field.attrs)).unwrap_or_default() {
            let key = quote!(#port).to_string();
            if seen.contains(&key) {
                errors.push(syn::Error::new_spanned(
                    &port,
                    format!("another field already serves `{key}`"),
                ));
                continue;
            }
            seen.push(key);

            let last = &port.segments.last().expect("a path has a segment").ident;
            let Some((has_ident, getter)) = errors.ok(crate::has_names(last)) else {
                continue;
            };
            let has = has_path(&port, has_ident);
            let mut where_clause = where_clause.cloned().unwrap_or_else(|| syn::WhereClause {
                where_token: Default::default(),
                predicates: Punctuated::new(),
            });
            // With the bound, a field that doesn't serve the port gets one error, with the
            // port's own message, at the field.
            where_clause.predicates.push(syn::parse_quote!(#ty: #has));

            impls.push(quote! {
                #[automatically_derived]
                impl #impl_generics #has for #ident #ty_generics #where_clause {
                    type Port = <#ty as #has>::Port;

                    fn #getter(&self) -> &Self::Port {
                        <#ty as #has>::#getter(&self.#field_ident)
                    }
                }
            });
        }
    }

    // The ports the derive takes keep their impls beside the errors of the others, so that the
    // uses of them give no errors of their own.
    let error = errors.finish().err().map(syn::Error::into_compile_error);
    Ok(quote!(#error #(#impls)*))
}

/// The ports listed in a field's `#[has_port(...)]` attributes.
fn ports(attrs: &[syn::Attribute]) -> syn::Result<Vec<syn::Path>> {
    let mut ports = Vec::new();
    for attr in attrs.iter().filter(|a| a.path().is_ident("has_port")) {
        let list =
            attr.parse_args_with(Punctuated::<syn::Path, syn::Token![,]>::parse_terminated)?;
        if list.is_empty() {
            return Err(syn::Error::new_spanned(
                &attr.meta,
                "`has_port` needs at least one port",
            ));
        }
        for port in list {
            if let Some(seg) = port.segments.iter().find(|s| !s.arguments.is_none()) {
                return Err(syn::Error::new_spanned(
                    &seg.arguments,
                    "a port takes no generics",
                ));
            }
            ports.push(port);
        }
    }
    Ok(ports)
}

/// `Has<Port>` at the port's path, so `ports::UserRepo` gives `ports::HasUserRepo`.
fn has_path(port: &syn::Path, has: syn::Ident) -> syn::Path {
    let mut path = port.clone();
    path.segments
        .last_mut()
        .expect("a path has a segment")
        .ident = has;
    path
}
