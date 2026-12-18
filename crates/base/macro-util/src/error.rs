/// The errors found so far, kept so that one build reports them all.
#[derive(Debug, Default)]
pub struct Errors(Option<syn::Error>);

impl Errors {
    pub fn push(&mut self, error: syn::Error) {
        match &mut self.0 {
            Some(errors) => errors.combine(error),
            None => self.0 = Some(error),
        }
    }

    /// What `result` holds, or `None` with its error kept.
    pub fn ok<T>(&mut self, result: syn::Result<T>) -> Option<T> {
        result.map_err(|error| self.push(error)).ok()
    }

    /// The errors kept, as one.
    ///
    /// # Errors
    ///
    /// Fails with every error kept, combined into one [`syn::Error`], when any was.
    pub fn finish(self) -> syn::Result<()> {
        self.0.map_or(Ok(()), Err)
    }
}

#[cfg(test)]
mod tests {
    use uima_testing::{assert, check};

    use super::*;

    fn error(message: &str) -> syn::Error {
        syn::Error::new(proc_macro2::Span::call_site(), message)
    }

    #[test]
    fn errors_keeps_each_error_in_order() {
        check!(Errors::default().finish().is_ok());

        let mut errors = Errors::default();
        check!(errors.ok(Ok(1)) == Some(1));
        check!(errors.ok::<u8>(Err(error("first"))) == None);
        errors.push(error("second"));

        assert!(let Err(all) = errors.finish());
        let messages: Vec<String> = all.into_iter().map(|e| e.to_string()).collect();
        check!(messages == ["first", "second"]);
    }
}
