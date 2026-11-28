use proc_macro2::{Span, TokenStream};
use quote::quote;
use uima_testing::check;

use super::*;

fn name(text: &str, kind: Kind) -> syn::Result<()> {
    check_name(&syn::LitStr::new(text, Span::call_site()), kind)
}

fn label(text: &str) -> Label {
    syn::parse_str(text).unwrap()
}

#[test]
fn a_name_is_snake_case() {
    for text in ["a", "job_runs", "http2_requests"] {
        check!(is_snake_case(text), "{text}");
    }
    for text in [
        "",
        "Job",
        "_job",
        "job_",
        "job__runs",
        "2xx",
        "job-runs",
        "jobRuns",
    ] {
        check!(!is_snake_case(text), "{text}");
    }
}

#[test]
fn a_name_is_in_a_base_unit_before_total() {
    let others = [
        "milliseconds",
        "microseconds",
        "nanoseconds",
        "minutes",
        "hours",
        "days",
        "kilobytes",
        "megabytes",
        "gigabytes",
        "kibibytes",
        "mebibytes",
        "gibibytes",
        "percent",
    ];
    for other in others {
        check!(
            name(&format!("job_wait_{other}"), Kind::Gauge).is_err(),
            "{other}"
        );
        check!(
            name(&format!("job_wait_{other}_total"), Kind::Counter).is_err(),
            "{other}"
        );
    }
    check!(name("job_wait_seconds_total", Kind::Counter).is_ok());
    check!(name("job_read_bytes", Kind::Histogram).is_ok());
}

#[test]
fn only_a_counters_name_ends_in_total() {
    check!(name("job_runs_total", Kind::Counter).is_ok());
    check!(name("job_runs", Kind::Counter).is_err());
    check!(name("job_runs_total", Kind::Gauge).is_err());
    check!(name("job_wait_seconds_total", Kind::Histogram).is_err());
}

#[test]
fn the_unit_is_the_names_end_before_total() {
    check!(unit("job_wait_seconds_total", Kind::Counter) == Some("Seconds"));
    check!(unit("job_read_bytes_total", Kind::Counter) == Some("Bytes"));
    check!(unit("job_wait_seconds", Kind::Gauge) == Some("Seconds"));
    check!(unit("job_runs_total", Kind::Counter) == None);
    check!(unit("job_seconds_left", Kind::Gauge) == None);
}

#[test]
fn prometheus_labels_are_taken() {
    for text in ["job", "instance", "le", "quantile"] {
        check!(
            check_labels(&[], &[label(&format!("{text}: &str"))]).is_err(),
            "{text}"
        );
    }
    check!(check_labels(&[], &[label("job_name: &str")]).is_ok());
}

#[test]
fn a_label_is_given_once_among_the_structs_and_its_own() {
    let shared = [label("job_name: &str")];
    check!(check_labels(&[], &[label("a: &str"), label("a: u8")]).is_err());
    check!(check_labels(&shared, &[label("job_name: &str")]).is_err());
    check!(check_labels(&shared, &[label("outcome: &str")]).is_ok());
    check!(check_labels(&[], &[label("Outcome: &str")]).is_err());
    check!(
        check_labels(&[], &[label("r#type: &str")]).is_ok(),
        "a raw name"
    );
    check!(check_labels(&[], &[label("r#match: &str"), label("r#match: u16")]).is_err());
}

#[test]
fn the_help_is_the_first_paragraph_as_one_line() {
    let help = |docs: &[&str]| {
        let attrs: Vec<syn::Attribute> = docs
            .iter()
            .map(|doc| syn::parse_quote!(#[doc = #doc]))
            .collect();
        super::help(&attrs)
    };
    check!(help(&[" Runs,", " by outcome.", "", " More."]).as_deref() == Some("Runs, by outcome."));
    check!(
        help(&["", " Runs."]).as_deref() == Some("Runs."),
        "past blank lines first"
    );
    check!(
        help(&["\n    Runs,\n    by outcome.\n\n    More.\n"]).as_deref()
            == Some("Runs, by outcome."),
        "a block comment"
    );
    check!(help(&[]) == None);
    check!(help(&["", " "]) == None);
}

#[test]
fn the_table_lists_each_metric_with_every_label() {
    let field: syn::Field = syn::parse_quote! {
        /// Runs | tries.
        #[metric(name = "job_runs_total", labels(outcome: Outcome))]
        runs: Counter
    };
    let shared = [label("job_name: &str")];
    let metric = Metric::parse(&field, &shared).unwrap();
    let table = table(&[metric], &shared);
    check!(table[1] == "# Metrics");
    check!(
        table.last().unwrap()
            == "| `job_runs_total` | counter | `job_name`, `outcome` | Runs \\| tries. |"
    );
}

/// The doc comments on what `metrics(args)` generates from `item`, the struct's and then each
/// function's.
fn docs(args: TokenStream, item: TokenStream) -> (Vec<String>, Vec<(String, Vec<String>)>) {
    let texts = |attrs: &[syn::Attribute]| {
        attrs
            .iter()
            .filter_map(|attr| match &attr.meta {
                syn::Meta::NameValue(doc) if attr.path().is_ident("doc") => {
                    Some(quote!(#doc).to_string())
                }
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let file: syn::File = syn::parse2(expand(args, item).unwrap()).unwrap();
    let mut on_struct = Vec::new();
    let mut functions = Vec::new();
    for item in &file.items {
        match item {
            syn::Item::Struct(item) => on_struct = texts(&item.attrs),
            syn::Item::Impl(item) => {
                for item in &item.items {
                    if let syn::ImplItem::Fn(function) = item {
                        functions.push((function.sig.ident.to_string(), texts(&function.attrs)));
                    }
                }
            }
            _ => {}
        }
    }
    (on_struct, functions)
}

#[test]
fn the_struct_keeps_its_attributes_and_each_function_its_fields_docs() {
    for args in [quote!(), quote!(labels(job_name: &str))] {
        let (on_struct, functions) = docs(
            args.clone(),
            quote! {
                /// The metrics of a job.
                struct JobMetrics {
                    /// Runs.
                    #[metric(name = "job_runs_total")]
                    runs: Counter,
                }
            },
        );
        check!(
            on_struct
                .first()
                .is_some_and(|doc| doc.contains("The metrics of a job."))
        );
        check!(on_struct.iter().any(|doc| doc.contains("# Metrics")));
        let runs = functions.iter().find(|(name, _)| name == "runs").unwrap();
        check!(runs.1.iter().any(|doc| doc.contains("Runs.")), "{args}");
    }
}

#[test]
fn what_it_generates_names_the_crate_by_its_path() {
    let item = quote! {
        /// The metrics of a job.
        struct JobMetrics {
            /// Runs.
            #[metric(name = "job_runs_total", labels(outcome: &str))]
            runs: Counter,

            /// Waits.
            #[metric(name = "job_wait_seconds", buckets = [1.0])]
            wait: Histogram,
        }
    };
    for args in [
        quote!(crate = renamed),
        quote!(crate = renamed, labels(job_name: &str)),
    ] {
        let generated = expand(args, item.clone()).unwrap().to_string();
        check!(generated.contains("renamed"));
        check!(!generated.contains("uima_metrics"), "{generated}");
    }
}
