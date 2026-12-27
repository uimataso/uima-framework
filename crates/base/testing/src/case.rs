use std::any::Any;
use std::fmt::{self, Debug};
use std::future::{Future, poll_fn};
use std::panic::{AssertUnwindSafe, Location, catch_unwind};
use std::pin::pin;
use std::task::Poll;

/// Runs the cases of a contract, each on a new context from `isolated`, and fails
/// once they have all run.
///
/// A case is an `async fn` taking `&C`, returning `()` or `Result<(), E: Debug>`. A
/// case fails when it or `isolated` panics, or it returns an error; the next case
/// runs all the same. When `Cases` is dropped after any failed, it panics listing
/// each failed case with its name, the line that ran it, and the panic message or
/// the error. Dropped while another panic unwinds, it prints that list to stderr
/// instead, so the other panic is the one shown. [`into_report`](Self::into_report)
/// gives each case's outcome instead, as a contract's own tests need to see which
/// cases a broken implementation fails.
///
/// ```
/// use uima_testing::{Cases, Report, check};
///
/// pub async fn run_all(isolated: impl AsyncFn() -> Vec<u32>) {
///     report_all(isolated).await.assert_all_passed();
/// }
///
/// async fn report_all(isolated: impl AsyncFn() -> Vec<u32>) -> Report {
///     let mut cases = Cases::new(&isolated);
///     cases.run(starts_empty).await;
///     cases.into_report()
/// }
///
/// async fn starts_empty(list: &Vec<u32>) {
///     check!(list.is_empty());
/// }
/// # #[tokio::main(flavor = "current_thread")]
/// # async fn main() {
/// run_all(async || Vec::new()).await;
///
/// let report = report_all(async || vec![1]).await;
/// check!(report.failed() == ["starts_empty"]);
/// # }
/// ```
pub struct Cases<'a, I> {
    isolated: &'a I,
    outcomes: Vec<Outcome>,
}

impl<'a, I> Cases<'a, I> {
    /// Cases that each run on a new context from `isolated`.
    pub fn new(isolated: &'a I) -> Self {
        Self {
            isolated,
            outcomes: Vec::new(),
        }
    }

    /// Runs `case` on a new context, keeping its outcome for the drop or the report.
    #[track_caller]
    pub fn run<C, R>(&mut self, case: impl AsyncFn(&C) -> R) -> impl Future<Output = ()>
    where
        I: AsyncFn() -> C,
        R: CaseOutcome,
    {
        let at = Location::caller();
        let name = case_name(&case);
        async move {
            let result = match catch_panic((self.isolated)()).await {
                Err(message) => Err(format!("isolated panicked: {message}")),
                Ok(ctx) => match catch_panic(case(&ctx)).await {
                    Err(message) => Err(format!("panicked: {message}")),
                    Ok(outcome) => outcome.into_result(),
                },
            };
            self.outcomes.push(Outcome { name, at, result });
        }
    }

    /// Each case's outcome, in the order they ran, leaving the drop nothing to report.
    pub fn into_report(mut self) -> Report {
        self.take_report()
    }

    /// The outcomes so far, leaving none behind.
    fn take_report(&mut self) -> Report {
        Report {
            outcomes: std::mem::take(&mut self.outcomes),
        }
    }
}

impl<I> Drop for Cases<'_, I> {
    fn drop(&mut self) {
        let Some(message) = self.take_report().failures() else {
            return;
        };
        // A second panic while one unwinds would abort with neither message shown.
        if std::thread::panicking() {
            #[expect(
                clippy::print_stderr,
                reason = "a test's stderr is the only place left to show the failures"
            )]
            {
                eprintln!("{message}");
            }
            return;
        }
        panic!("{message}");
    }
}

/// What each case of a run did, from [`Cases::into_report`]. See [`Cases`] for an
/// example.
#[derive(Debug)]
#[must_use = "a report fails no test until it is asserted"]
pub struct Report {
    outcomes: Vec<Outcome>,
}

impl Report {
    /// The names of the cases that failed, in the order they ran.
    #[must_use]
    pub fn failed(&self) -> Vec<&str> {
        self.outcomes
            .iter()
            .filter(|outcome| outcome.result.is_err())
            .map(|outcome| outcome.name.as_str())
            .collect()
    }

    /// Checks that every case passed.
    ///
    /// # Panics
    ///
    /// When any case failed, listing each failed one as a dropped [`Cases`] does.
    pub fn assert_all_passed(self) {
        if let Some(message) = self.failures() {
            panic!("{message}");
        }
    }

    /// The list of the failed cases, or `None` when every case passed.
    fn failures(&self) -> Option<String> {
        let list: Vec<String> = self
            .outcomes
            .iter()
            .filter_map(|Outcome { name, at, result }| {
                let failure = result.as_ref().err()?;
                Some(format!("\n- case `{name}`, run at {at}, {failure}"))
            })
            .collect();
        if list.is_empty() {
            return None;
        }
        Some(format!(
            "{} of {} cases failed:{}",
            list.len(),
            self.outcomes.len(),
            list.concat()
        ))
    }
}

/// Shows the failed cases as a dropped [`Cases`] lists them, or that every case
/// passed.
impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.failures() {
            Some(failures) => f.write_str(&failures),
            None => {
                let ran = self.outcomes.len();
                write!(f, "{ran} of {ran} cases passed")
            }
        }
    }
}

/// How one case ran.
#[derive(Debug)]
struct Outcome {
    name: String,
    at: &'static Location<'static>,
    result: Result<(), String>,
}

/// Runs `future`, turning a panic in it into `Err` with the panic's message.
async fn catch_panic<T>(future: impl Future<Output = T>) -> Result<T, String> {
    let mut future = pin!(future);
    poll_fn(
        |cx| match catch_unwind(AssertUnwindSafe(|| future.as_mut().poll(cx))) {
            Ok(Poll::Pending) => Poll::Pending,
            Ok(Poll::Ready(output)) => Poll::Ready(Ok(output)),
            Err(payload) => Poll::Ready(Err(panic_message(&*payload).to_owned())),
        },
    )
    .await
}

/// What a case returns, either `()` or a `Result` whose error fails the case.
pub trait CaseOutcome {
    /// The case's outcome as a `Result`.
    ///
    /// # Errors
    ///
    /// Fails with a description of the failure when the case failed.
    fn into_result(self) -> Result<(), String>;
}

impl CaseOutcome for () {
    fn into_result(self) -> Result<(), String> {
        Ok(())
    }
}

impl<E: Debug> CaseOutcome for Result<(), E> {
    fn into_result(self) -> Result<(), String> {
        self.map_err(|error| format!("returned an error: {error:?}"))
    }
}

/// The case function's name without its module path or generics, such as
/// `starts_empty`, `a closure` or `a function pointer`.
fn case_name<F>(_: &F) -> String {
    let name = std::any::type_name::<F>();
    // `type_name` drops a pointer's `for<...>` binder, so a pointer starts with `fn(`
    // or its ABI, after the `&` of a case taken by reference.
    let pointer = name.trim_start_matches('&');
    if pointer.starts_with("fn(") || pointer.starts_with("extern \"") {
        return "a function pointer".to_owned();
    }
    // Drop every `<...>`, as in `passes<Ctx>` or `<Postgres as Suite>::reads_one`.
    // The `>` of an arrow, as in `passes<fn() -> u8>`, closes no bracket. Saturate
    // anyway, so a `>` in a char const generic can't panic before the case runs.
    let mut depth = 0_usize;
    let mut previous = None;
    let path: String = name
        .chars()
        .filter(|&c| {
            let keep = match c {
                '<' => {
                    depth += 1;
                    false
                }
                '>' if previous != Some('-') => {
                    depth = depth.saturating_sub(1);
                    false
                }
                _ => depth == 0,
            };
            previous = Some(c);
            keep
        })
        .collect();
    // Only the last segment says it's a closure: a case's generics, or the case
    // itself, can be made in one, such as the body of a `#[tokio::test]`.
    let last = path.rsplit("::").next().unwrap_or_default();
    if last == "{{closure}}" {
        return "a closure".to_owned();
    }
    last.to_owned()
}

fn panic_message(payload: &(dyn Any + Send)) -> &str {
    if let Some(message) = payload.downcast_ref::<&str>() {
        message
    } else if let Some(message) = payload.downcast_ref::<String>() {
        message
    } else {
        "a non-string payload"
    }
}

#[cfg(test)]
mod tests {
    use std::pin::Pin;
    use std::sync::atomic::{AtomicU32, Ordering};

    use super::*;
    use crate::{assert, check};

    struct Ctx {
        id: u32,
    }

    /// The panic message of `run`, which must panic.
    async fn panic_of(run: impl Future<Output = ()> + Send + 'static) -> String {
        let payload = tokio::spawn(run).await.unwrap_err().into_panic();
        panic_message(&*payload).to_owned()
    }

    /// `file:line:` of the line `offset` lines below the caller's.
    #[track_caller]
    fn line_below(offset: u32) -> String {
        let caller = Location::caller();
        format!("{}:{}:", caller.file(), caller.line() + offset)
    }

    async fn passes<C>(_: &C) {}

    async fn passes_with_char<const C: char>(_: &Ctx) {}

    async fn passes_with_ok<C>(_: &C) -> Result<(), String> {
        Ok(())
    }

    async fn fails_a_check(ctx: &Ctx) {
        check!(ctx.id == 0);
    }

    async fn panics(_: &Ctx) {
        panic!("boom");
    }

    async fn panics_with_a_number(_: &Ctx) {
        std::panic::panic_any(42_u8);
    }

    async fn returns_an_error(ctx: &Ctx) -> Result<(), String> {
        Err(format!("no row {}", ctx.id))
    }

    async fn fails_after_an_await(_: &Ctx) {
        tokio::task::yield_now().await;
        check!(1 + 1 == 3);
    }

    #[tokio::test]
    async fn passing_cases_return() {
        let isolated = async || Ctx { id: 1 };
        let mut cases = Cases::new(&isolated);

        cases.run(passes).await;
        cases.run(passes_with_ok).await;
    }

    #[tokio::test]
    async fn each_case_gets_a_new_context() {
        let made = AtomicU32::new(0);
        let isolated = async || Ctx {
            id: made.fetch_add(1, Ordering::SeqCst),
        };
        let mut cases = Cases::new(&isolated);

        cases.run(passes).await;
        cases
            .run(async |ctx: &Ctx| {
                check!(ctx.id == 1);
            })
            .await;
        drop(cases);
        check!(made.load(Ordering::SeqCst) == 2);
    }

    #[tokio::test]
    async fn a_case_that_awaits_runs_to_its_end() {
        let done = AtomicU32::new(0);
        let isolated = async || Ctx { id: 1 };
        let mut cases = Cases::new(&isolated);

        cases
            .run(async |_: &Ctx| {
                tokio::task::yield_now().await;
                done.store(1, Ordering::SeqCst);
            })
            .await;
        drop(cases);
        check!(done.load(Ordering::SeqCst) == 1);
    }

    #[tokio::test]
    async fn cases_after_a_failure_still_run_and_each_failure_is_listed() {
        let at = line_below(4);
        let message = panic_of(async {
            let isolated = async || Ctx { id: 7 };
            let mut cases = Cases::new(&isolated);
            cases.run(fails_a_check).await;
            cases.run(passes).await;
            cases.run(panics).await;
        })
        .await;

        let mut lines = message.lines();
        check!(lines.next() == Some("2 of 3 cases failed:"));
        let first = lines.next().unwrap_or_default();
        check!(first.starts_with("- case `fails_a_check`, run at "));
        check!(first.contains(&at));
        check!(first.ends_with("panicked: check failed"));
        let second = lines.next().unwrap_or_default();
        check!(second.starts_with("- case `panics`, run at "));
        check!(second.ends_with("panicked: boom"));
        check!(lines.next() == None);
    }

    #[tokio::test]
    async fn a_failure_after_an_await_fails_the_case() {
        let message = panic_of(async {
            let isolated = async || Ctx { id: 7 };
            Cases::new(&isolated).run(fails_after_an_await).await;
        })
        .await;

        check!(message.contains("\n- case `fails_after_an_await`, run at "));
    }

    #[tokio::test]
    async fn an_error_names_the_case_and_the_line_and_shows_the_error() {
        let at = line_below(3);
        let message = panic_of(async {
            let isolated = async || Ctx { id: 7 };
            Cases::new(&isolated).run(returns_an_error).await;
        })
        .await;

        assert!(message.starts_with("1 of 1 cases failed:\n- case `returns_an_error`, run at "));
        check!(message.contains(&at));
        check!(message.ends_with(r#"returned an error: "no row 7""#));
    }

    #[tokio::test]
    async fn a_panic_outside_the_cases_is_the_one_shown() {
        let message = panic_of(async {
            let isolated = async || Ctx { id: 7 };
            let mut cases = Cases::new(&isolated);
            cases.run(fails_a_check).await;
            panic!("outside");
        })
        .await;

        check!(message == "outside");
    }

    #[tokio::test]
    async fn a_non_string_panic_says_so() {
        let message = panic_of(async {
            let isolated = async || Ctx { id: 7 };
            Cases::new(&isolated).run(panics_with_a_number).await;
        })
        .await;

        check!(message.ends_with("panicked: a non-string payload"));
    }

    #[tokio::test]
    async fn a_panicking_isolated_names_the_case_and_the_line() {
        let at = line_below(3);
        let message = panic_of(async {
            let isolated = async || -> Ctx { panic!("db down") };
            Cases::new(&isolated).run(passes).await;
        })
        .await;

        assert!(message.contains("\n- case `passes`, run at "));
        check!(message.contains(&at));
        check!(message.ends_with("isolated panicked: db down"));
    }

    /// The report of a run of `passes`, `fails_a_check` and `panics`, in that order.
    async fn report_of_three() -> Report {
        let isolated = async || Ctx { id: 7 };
        let mut cases = Cases::new(&isolated);
        cases.run(passes).await;
        cases.run(fails_a_check).await;
        cases.run(panics).await;
        cases.into_report()
    }

    #[tokio::test]
    async fn a_report_names_the_failed_cases_in_the_order_they_ran() {
        let report = report_of_three().await;

        check!(report.failed() == ["fails_a_check", "panics"]);
    }

    #[tokio::test]
    async fn a_report_of_passing_cases_names_none_and_asserts() {
        let isolated = async || Ctx { id: 7 };
        let mut cases = Cases::new(&isolated);
        cases.run(passes).await;
        cases.run(passes_with_ok).await;
        let report = cases.into_report();

        check!(report.failed().is_empty());
        report.assert_all_passed();
    }

    #[tokio::test]
    async fn asserting_a_report_panics_listing_each_failed_case() {
        let at = line_below(5);
        let message = panic_of(async {
            let isolated = async || Ctx { id: 7 };
            let mut cases = Cases::new(&isolated);
            cases.run(passes).await;
            cases.run(fails_a_check).await;
            cases.into_report().assert_all_passed();
        })
        .await;

        assert!(message.starts_with("1 of 2 cases failed:\n- case `fails_a_check`, run at "));
        check!(message.contains(&at));
        check!(message.ends_with("panicked: check failed"));
        check!(message.lines().count() == 2);
    }

    #[tokio::test]
    async fn a_report_shows_only_its_failed_cases() {
        let shown = report_of_three().await.to_string();

        check!(shown.starts_with("2 of 3 cases failed:\n- case `fails_a_check`, run at "));
        check!(shown.lines().count() == 3);
    }

    #[tokio::test]
    async fn a_report_of_passing_cases_shows_they_passed() {
        let isolated = async || Ctx { id: 7 };
        let mut cases = Cases::new(&isolated);
        cases.run(passes).await;

        check!(cases.into_report().to_string() == "1 of 1 cases passed");
    }

    #[tokio::test]
    async fn cases_turned_into_a_report_leave_the_drop_nothing() {
        let ran = tokio::spawn(report_of_three()).await;

        check!(ran.is_ok());
    }

    #[test]
    fn a_case_name_drops_the_path_and_generics() {
        check!(case_name(&passes::<Ctx>) == "passes");
        check!(case_name(&passes::<fn() -> u8>) == "passes");
        // A `>` in a char const generic must not panic, whatever the name.
        check!(case_name(&passes_with_char::<'>'>).starts_with("passes_with_char"));
        check!(case_name(&fails_a_check) == "fails_a_check");
    }

    #[test]
    fn a_case_over_a_type_made_in_a_closure_is_named_by_its_function() {
        // As a context type made in a `#[tokio::test]`, whose body is an async block.
        let in_closure = || {
            struct InClosure;
            case_name(&passes::<InClosure>)
        };

        check!(in_closure() == "passes");
    }

    #[test]
    fn a_case_declared_in_a_closure_is_named_by_its_function() {
        // As an `async fn` case written in the body of a `#[tokio::test]`.
        let in_closure = || {
            async fn inner(_: &Ctx) {}
            case_name(&inner)
        };

        check!(in_closure() == "inner");
    }

    #[test]
    fn a_trait_method_case_is_named_by_its_method() {
        trait Suite {
            async fn reads_one(ctx: &Ctx);
        }
        struct Postgres;
        impl Suite for Postgres {
            async fn reads_one(_: &Ctx) {}
        }

        check!(case_name(&<Postgres as Suite>::reads_one) == "reads_one");
    }

    #[test]
    fn a_closure_case_is_named_a_closure() {
        check!(case_name(&async |_: &Ctx| {}) == "a closure");
    }

    #[test]
    fn a_function_pointer_case_is_named_a_function_pointer() {
        let pointer: fn(&Ctx) -> Pin<Box<dyn Future<Output = ()>>> = |_| Box::pin(async {});
        check!(case_name(&pointer) == "a function pointer");
        // As a case taken from an array of them by reference.
        check!(case_name(&&pointer) == "a function pointer");
        extern "C" fn takes_a_byte(_: u8) {}
        let c_pointer: extern "C" fn(u8) = takes_a_byte;
        check!(case_name(&c_pointer) == "a function pointer");
    }
}
