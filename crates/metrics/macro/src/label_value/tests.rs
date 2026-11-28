use quote::quote;
use uima_testing::check;

use super::*;

#[test]
fn what_it_generates_names_the_crate_by_its_path() {
    let generated = expand(quote! {
        #[label(crate = renamed)]
        enum Outcome {
            Succeeded,
        }
    })
    .unwrap()
    .to_string();

    check!(generated.contains("renamed"));
    check!(!generated.contains("uima_metrics"), "{generated}");
}
