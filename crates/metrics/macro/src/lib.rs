//! The macros of `uima-metrics`, which re-exports them.

mod label_value;
mod metrics;

use proc_macro::TokenStream;

/// Turns a struct listing metrics into a function for each, and `ALL`, their descriptions.
///
/// Each field is a metric, of type `Counter`, `Gauge` or `Histogram`, with the first paragraph of
/// its doc comment as the help. `#[metric(..)]` takes:
///
/// - `name = ".."`, its whole name, in snake case, ending in `_total` on a counter only, and in a
///   base unit, `_seconds`, `_bytes` or `_ratio`, when it has one. A name in a common other unit,
///   such as `_milliseconds`, is an error;
/// - `labels(name: Type, ..)`, the labels it takes on each call, each a `LabelValue` of few values;
/// - `buckets = ..`, a histogram's buckets, as an array or a `&[f64]` constant, checked when
///   compiled to be some, finite and each above the one before.
///
/// `#[metrics(labels(..))]` on the struct gives labels every metric of it has. The struct then
/// holds their values, taken once by `with`, and each function is a method on it; without them
/// it is a unit struct, and each function an associated one. A function is as visible as its
/// field, `with` and `ALL` as the struct. `crate = path` names `uima_metrics`, for an app that
/// renames it.
///
/// Each function gives the metric's handle from the recorder in place when it is called, so a
/// handle kept stays with that recorder.
#[proc_macro_attribute]
pub fn metrics(args: TokenStream, item: TokenStream) -> TokenStream {
    metrics::expand(args.into(), item.into())
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}

/// Implements `LabelValue` for an enum of unit variants, each as its name in snake case, or as
/// `#[label(rename = "..")]` gives.
///
/// `#[label(crate = path)]` on the enum names `uima_metrics`, for an app that renames it.
#[proc_macro_derive(LabelValue, attributes(label))]
pub fn derive_label_value(input: TokenStream) -> TokenStream {
    label_value::expand(input.into())
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}

/// Sets `slot` to `value`, unless the key in `meta` was given before.
pub(crate) fn once<T>(
    slot: &mut Option<T>,
    value: T,
    meta: &syn::meta::ParseNestedMeta<'_>,
) -> syn::Result<()> {
    if slot.is_some() {
        let key = meta
            .path
            .get_ident()
            .map(ToString::to_string)
            .unwrap_or_default();
        return Err(meta.error(format!("`{key}` is given twice")));
    }
    *slot = Some(value);
    Ok(())
}

/// The path to `uima-metrics` from `crate = path`, or `::uima_metrics`.
fn crate_path(krate: Option<syn::Path>) -> syn::Path {
    krate.unwrap_or_else(|| syn::parse_quote!(::uima_metrics))
}
