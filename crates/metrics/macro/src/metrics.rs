use proc_macro2::{Span, TokenStream};
use quote::{format_ident, quote, quote_spanned};
use syn::ext::IdentExt as _;
use syn::parse::{Parse, ParseStream};
use syn::punctuated::Punctuated;
use syn::spanned::Spanned;
use uima_macro_util::Errors;
use uima_macro_util::attr::{once, unknown_key};
use uima_macro_util::input::{named_fields, no_generics};

#[cfg(test)]
mod tests;

pub fn expand(args: TokenStream, item: TokenStream) -> syn::Result<TokenStream> {
    let mut shared = None;
    let mut krate = None;
    let parser = syn::meta::parser(|meta| {
        if meta.path.is_ident("labels") {
            let labels = labels(&meta)?;
            once(&mut shared, labels, &meta)
        } else if meta.path.is_ident("crate") {
            let path = meta.value()?.parse()?;
            once(&mut krate, path, &meta)
        } else {
            Err(unknown_key(&meta, &["labels", "crate"]))
        }
    });
    syn::parse::Parser::parse2(parser, args)?;
    let shared = shared.unwrap_or_default();
    let krate: syn::Path = krate.unwrap_or_else(|| syn::parse_quote!(::uima_metrics));

    let input: syn::DeriveInput = syn::parse2(item)?;
    no_generics(&input.generics, "metrics")?;
    let fields = named_fields(&input, "metrics")?;
    let mut errors = Errors::default();
    errors.ok(check_labels(&[], &shared));
    let metrics: Vec<Metric> = fields
        .iter()
        .filter_map(|field| errors.ok(Metric::parse(field, &shared)))
        .collect();
    errors.finish()?;
    let mut errors = Errors::default();
    for at in 0..metrics.len() {
        errors.ok(check_among(&metrics, at, &shared));
    }
    errors.finish()?;

    let m = quote!(#krate::__private::metrics);
    let labels = format_ident!("__uima_labels");
    let attrs = &input.attrs;
    let table = table(&metrics, &shared);
    let vis = &input.vis;
    let ident = &input.ident;
    let functions = metrics
        .iter()
        .map(|metric| metric.function(&m, &krate, &labels, &shared));
    let descriptions = metrics
        .iter()
        .map(|metric| metric.description(&m, &krate, &shared));
    let bucket_checks = metrics
        .iter()
        .filter_map(|metric| metric.bucket_check(&krate));

    let (definition, with) = if shared.is_empty() {
        (quote!(#vis struct #ident;), quote!())
    } else {
        let params = shared.iter().map(Label::param);
        let values = shared.iter().map(|label| label.value(&m, &krate));
        let names = shared.iter().map(|label| format!("`{}`", label.name));
        let doc = format!(
            "The metrics with {}, for each of them to have.",
            names.collect::<Vec<_>>().join(", ")
        );
        (
            quote! {
                #vis struct #ident {
                    #labels: ::std::vec::Vec<#m::Label>,
                }
            },
            quote! {
                #[doc = #doc]
                #vis fn with(#(#params),*) -> Self {
                    Self { #labels: ::std::vec![#(#values),*] }
                }
            },
        )
    };

    Ok(quote! {
        #(#attrs)*
        #(#[doc = #table])*
        #definition

        impl #ident {
            #with

            #(#functions)*

            /// Every metric here, for the exporter to describe and give buckets.
            #vis const ALL: &'static [#krate::Description] = &[#(#descriptions),*];
        }

        #(#bucket_checks)*
    })
}

/// Checks the metric at `at` against those before it, and its name against what
/// `metrics` generates.
fn check_among(metrics: &[Metric], at: usize, shared: &[Label]) -> syn::Result<()> {
    let metric = &metrics[at];
    if let Some(other) = metrics[..at].iter().find(|other| other.name == metric.name) {
        return Err(syn::Error::new(
            metric.name_span,
            format!("`{}` already has the name `{}`", other.ident, metric.name),
        ));
    }
    let clash = metrics[..at].iter().find_map(|other| {
        let series = metric
            .series()
            .into_iter()
            .find(|s| other.series().contains(s))?;
        Some((other, series))
    });
    if let Some((other, series)) = clash {
        return Err(syn::Error::new(
            metric.name_span,
            format!("`{}` already gives the series `{series}`", other.ident),
        ));
    }
    let taken = match shared.is_empty() {
        true => &["ALL"][..],
        false => &["ALL", "with"],
    };
    if let Some(taken) = taken.iter().find(|&&taken| metric.ident.unraw() == taken) {
        return Err(syn::Error::new(
            metric.ident.span(),
            format!("a metric can't be named `{taken}`, which `metrics` generates"),
        ));
    }
    Ok(())
}

/// The lines of the `# Metrics` section the struct's doc ends with, a table of its
/// metrics.
fn table(metrics: &[Metric], shared: &[Label]) -> Vec<String> {
    let mut lines: Vec<String> = [
        "",
        "# Metrics",
        "",
        "| Name | Kind | Labels | Help |",
        "| ---- | ---- | ------ | ---- |",
    ]
    .map(str::to_owned)
    .into();
    for metric in metrics {
        let labels = shared
            .iter()
            .chain(&metric.labels)
            .map(|label| format!("`{}`", label.name))
            .collect::<Vec<_>>()
            .join(", ");
        lines.push(format!(
            "| `{}` | {} | {labels} | {} |",
            metric.name,
            metric.kind.name(),
            metric.help.replace('|', "\\|"),
        ));
    }
    lines
}

/// A label, `name: Type`.
struct Label {
    ident: syn::Ident,
    /// The label's name, the ident without `r#`.
    name: String,
    ty: syn::Type,
}

impl Parse for Label {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        let ident: syn::Ident = input.parse()?;
        input.parse::<syn::Token![:]>()?;
        let ty = input.parse()?;
        let name = ident.unraw().to_string();
        Ok(Self { ident, name, ty })
    }
}

impl Label {
    fn param(&self) -> TokenStream {
        let Self { ident, ty, .. } = self;
        quote!(#ident: #ty)
    }

    /// The label, from the parameter of its name.
    ///
    /// A type that isn't a `LabelValue` is an error at that type.
    fn value(&self, m: &TokenStream, krate: &syn::Path) -> TokenStream {
        let Self { ident, name, .. } = self;
        let value = quote_spanned!(self.ty.span()=> #krate::LabelValue::label_value(&#ident));
        quote!(#m::Label::new(#name, #value))
    }
}

/// The labels in `labels(..)`.
fn labels(meta: &syn::meta::ParseNestedMeta<'_>) -> syn::Result<Vec<Label>> {
    let content;
    syn::parenthesized!(content in meta.input);
    let labels = Punctuated::<Label, syn::Token![,]>::parse_terminated(&content)?;
    Ok(labels.into_iter().collect())
}

/// Checks the names of `labels`, and that none is given twice, also among `taken`.
fn check_labels(taken: &[Label], labels: &[Label]) -> syn::Result<()> {
    for (at, label) in labels.iter().enumerate() {
        let name = &label.name;
        if !is_snake_case(name) {
            return Err(syn::Error::new(
                label.ident.span(),
                "a label's name is snake case, of a-z, 0-9 and single `_`, starting with a letter",
            ));
        }
        // Prometheus labels each scraped series with `job` and `instance`, and the exporter labels
        // a histogram's buckets with `le` and a summary's quantiles with `quantile`.
        if ["job", "instance", "le", "quantile"].contains(&name.as_str()) {
            return Err(syn::Error::new(
                label.ident.span(),
                format!("`{name}` is a label Prometheus or the exporter sets"),
            ));
        }
        if taken
            .iter()
            .chain(&labels[..at])
            .any(|other| other.name == *name)
        {
            return Err(syn::Error::new(
                label.ident.span(),
                format!("the label `{name}` is given twice"),
            ));
        }
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Counter,
    Gauge,
    Histogram,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Kind::Counter => "counter",
            Kind::Gauge => "gauge",
            Kind::Histogram => "histogram",
        }
    }
}

/// A field, one metric.
struct Metric {
    ident: syn::Ident,
    vis: syn::Visibility,
    /// The type as written, which the function gives.
    ty: syn::Type,
    docs: Vec<syn::Attribute>,
    help: String,
    kind: Kind,
    name: String,
    name_span: Span,
    labels: Vec<Label>,
    buckets: Option<syn::Expr>,
}

impl Metric {
    fn parse(field: &syn::Field, shared: &[Label]) -> syn::Result<Self> {
        let ident = field.ident.clone().expect("the fields are named");
        let kind = kind(&field.ty)?;
        let docs: Vec<syn::Attribute> = field
            .attrs
            .iter()
            .filter(|a| a.path().is_ident("doc"))
            .cloned()
            .collect();
        let help = help(&docs).ok_or_else(|| {
            syn::Error::new(ident.span(), "a metric needs a doc comment, its help")
        })?;

        let mut name = None;
        let mut labels = None;
        let mut buckets = None;
        let mut given = None;
        for attr in &field.attrs {
            if attr.path().is_ident("doc") {
                continue;
            }
            if !attr.path().is_ident("metric") {
                return Err(syn::Error::new_spanned(
                    attr,
                    "a metric takes only doc comments and `#[metric(..)]`",
                ));
            }
            given.get_or_insert(attr);
            attr.parse_nested_meta(|meta| {
                if meta.path.is_ident("name") {
                    let value = meta.value()?.parse::<syn::LitStr>()?;
                    once(&mut name, value, &meta)
                } else if meta.path.is_ident("labels") {
                    let value = self::labels(&meta)?;
                    once(&mut labels, value, &meta)
                } else if meta.path.is_ident("buckets") {
                    let value = meta.value()?.parse::<syn::Expr>()?;
                    once(&mut buckets, value, &meta)
                } else {
                    Err(unknown_key(&meta, &["name", "labels", "buckets"]))
                }
            })?;
        }
        let Some(name) = name else {
            let message = "a metric needs `#[metric(name = \"..\")]`";
            return Err(match given {
                Some(attr) => syn::Error::new_spanned(attr, message),
                None => syn::Error::new(ident.span(), message),
            });
        };
        let labels = labels.unwrap_or_default();
        check_name(&name, kind)?;
        check_labels(shared, &labels)?;
        match (kind, &buckets) {
            (Kind::Histogram, None) => {
                return Err(syn::Error::new(
                    ident.span(),
                    "a histogram needs `buckets`, or the exporter makes it a summary",
                ));
            }
            (Kind::Counter | Kind::Gauge, Some(buckets)) => {
                return Err(syn::Error::new_spanned(
                    buckets,
                    "only a histogram takes `buckets`",
                ));
            }
            (Kind::Histogram, Some(_)) | (Kind::Counter | Kind::Gauge, None) => {}
        }

        Ok(Self {
            ident,
            vis: field.vis.clone(),
            ty: field.ty.clone(),
            docs,
            help,
            kind,
            name: name.value(),
            name_span: name.span(),
            labels,
            buckets,
        })
    }

    fn function(
        &self,
        m: &TokenStream,
        krate: &syn::Path,
        labels: &syn::Ident,
        shared: &[Label],
    ) -> TokenStream {
        let Self {
            ident,
            vis,
            ty,
            docs,
            name,
            ..
        } = self;
        let params = self.labels.iter().map(Label::param);
        let values = self.labels.iter().map(|label| label.value(m, krate));
        let register = match self.kind {
            Kind::Counter => quote!(counter),
            Kind::Gauge => quote!(gauge),
            Kind::Histogram => quote!(histogram),
        };
        if shared.is_empty() {
            quote! {
                #(#docs)*
                #vis fn #ident(#(#params),*) -> #ty {
                    let #labels: ::std::vec::Vec<#m::Label> = ::std::vec![#(#values),*];
                    #m::#register!(#name, #labels)
                }
            }
        } else if self.labels.is_empty() {
            quote! {
                #(#docs)*
                #vis fn #ident(&self) -> #ty {
                    #m::#register!(#name, self.#labels.clone())
                }
            }
        } else {
            quote! {
                #(#docs)*
                #vis fn #ident(&self, #(#params),*) -> #ty {
                    #m::#register!(#name, [self.#labels.as_slice(), &[#(#values),*]].concat())
                }
            }
        }
    }

    fn description(&self, m: &TokenStream, krate: &syn::Path, shared: &[Label]) -> TokenStream {
        let Self { name, help, .. } = self;
        let kind = match self.kind {
            Kind::Counter => quote!(Counter),
            Kind::Gauge => quote!(Gauge),
            Kind::Histogram => quote!(Histogram),
        };
        let labels = shared.iter().chain(&self.labels).map(|label| &label.name);
        let unit = match unit(name, self.kind) {
            Some(unit) => {
                let unit = format_ident!("{unit}");
                quote!(::core::option::Option::Some(#m::Unit::#unit))
            }
            None => quote!(::core::option::Option::None),
        };
        let buckets = match self.buckets() {
            Some(buckets) => quote!(::core::option::Option::Some(#buckets)),
            None => quote!(::core::option::Option::None),
        };
        quote! {
            #krate::Description {
                name: #name,
                kind: #krate::Kind::#kind,
                help: #help,
                labels: &[#(#labels),*],
                unit: #unit,
                buckets: #buckets,
            }
        }
    }

    /// The names of the series it gives, its own and, for a histogram, those of its
    /// buckets.
    fn series(&self) -> Vec<String> {
        let name = &self.name;
        match self.kind {
            Kind::Histogram => vec![
                name.clone(),
                format!("{name}_bucket"),
                format!("{name}_count"),
                format!("{name}_sum"),
            ],
            Kind::Counter | Kind::Gauge => vec![name.clone()],
        }
    }

    /// The buckets as a slice, an array given as one by reference.
    fn buckets(&self) -> Option<TokenStream> {
        self.buckets.as_ref().map(|buckets| match buckets {
            syn::Expr::Array(_) => quote!(&#buckets),
            _ => quote!(#buckets),
        })
    }

    /// A check, when compiled, that the buckets are some, finite and each above the one
    /// before, also when given as a constant.
    fn bucket_check(&self, krate: &syn::Path) -> Option<TokenStream> {
        let buckets = self.buckets()?;
        let span = self
            .buckets
            .as_ref()
            .map_or_else(Span::call_site, Spanned::span);
        let message = format!(
            "the buckets of `{}` are some, finite and each above the one before",
            self.name
        );
        Some(quote_spanned! {span=>
            const _: () = ::core::assert!(#krate::__private::buckets_rise(#buckets), #message);
        })
    }
}

fn kind(ty: &syn::Type) -> syn::Result<Kind> {
    let error =
        || syn::Error::new_spanned(ty, "a metric's type is `Counter`, `Gauge` or `Histogram`");
    let syn::Type::Path(path) = ty else {
        return Err(error());
    };
    let last = path.path.segments.last().ok_or_else(error)?;
    if !matches!(last.arguments, syn::PathArguments::None) {
        return Err(error());
    }
    match last.ident.to_string().as_str() {
        "Counter" => Ok(Kind::Counter),
        "Gauge" => Ok(Kind::Gauge),
        "Histogram" => Ok(Kind::Histogram),
        _ => Err(error()),
    }
}

/// The first paragraph of `docs`, as one line.
fn help(docs: &[syn::Attribute]) -> Option<String> {
    let mut lines = Vec::new();
    // A `/** .. */` comment is one attribute of many lines.
    let texts = docs.iter().filter_map(|attr| match &attr.meta {
        syn::Meta::NameValue(syn::MetaNameValue {
            value:
                syn::Expr::Lit(syn::ExprLit {
                    lit: syn::Lit::Str(text),
                    ..
                }),
            ..
        }) => Some(text.value()),
        _ => None,
    });
    for text in texts {
        for line in text.split('\n').map(str::trim) {
            if line.is_empty() {
                if lines.is_empty() {
                    continue;
                }
                return Some(lines.join(" "));
            }
            lines.push(line.to_owned());
        }
    }
    (!lines.is_empty()).then(|| lines.join(" "))
}

fn check_name(name: &syn::LitStr, kind: Kind) -> syn::Result<()> {
    let text = name.value();
    let error = |message: &str| Err(syn::Error::new(name.span(), message));
    if !is_snake_case(&text) {
        return error(
            "a metric's name is snake case, of a-z, 0-9 and single `_`, starting with a letter",
        );
    }
    match (kind, text.ends_with("_total")) {
        (Kind::Counter, false) => return error("a counter's name ends in `_total`"),
        (Kind::Gauge | Kind::Histogram, true) => {
            return error("only a counter's name ends in `_total`");
        }
        _ => {}
    }
    let unit = text.strip_suffix("_total").unwrap_or(&text);
    let other_units = [
        ("_milliseconds", "_seconds"),
        ("_microseconds", "_seconds"),
        ("_nanoseconds", "_seconds"),
        ("_minutes", "_seconds"),
        ("_hours", "_seconds"),
        ("_days", "_seconds"),
        ("_kilobytes", "_bytes"),
        ("_megabytes", "_bytes"),
        ("_gigabytes", "_bytes"),
        ("_kibibytes", "_bytes"),
        ("_mebibytes", "_bytes"),
        ("_gibibytes", "_bytes"),
        ("_percent", "_ratio"),
    ];
    if let Some((other, base)) = other_units.iter().find(|(other, _)| unit.ends_with(other)) {
        return error(&format!(
            "a metric is in a base unit, `{base}` rather than `{other}`"
        ));
    }
    Ok(())
}

/// The `metrics::Unit` variant `name` ends in, before `_total` on a counter.
fn unit(name: &str, kind: Kind) -> Option<&'static str> {
    let name = match kind {
        Kind::Counter => name.strip_suffix("_total").unwrap_or(name),
        Kind::Gauge | Kind::Histogram => name,
    };
    if name.ends_with("_seconds") {
        Some("Seconds")
    } else if name.ends_with("_bytes") {
        Some("Bytes")
    } else {
        None
    }
}

/// Whether `text` is a-z, 0-9 and single `_`, starting with a letter and not ending
/// in `_`.
fn is_snake_case(text: &str) -> bool {
    text.starts_with(|c: char| c.is_ascii_lowercase())
        && !text.ends_with('_')
        && !text.contains("__")
        && text
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}
