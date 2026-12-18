//! Installs the global `tracing` subscriber for a service.
//!
//! # Examples
//!
//! ```no_run
//! uima_log_tracing_subscriber::init("info");
//! ```
//!
//! # Filter
//!
//! The filter comes from `RUST_LOG` (see the [directive syntax]). When it is unset,
//! empty or invalid, the default filter given here is used; an invalid one is
//! warned about once the subscriber is up.
//!
//! # Colors
//!
//! Logs go to stdout, colored when stdout is a terminal. The environment can
//! override that:
//!
//! - `NO_COLOR` set: off.
//! - `FORCE_COLOR` set: on, even with `NO_COLOR` set.
//!
//! A variable counts as set when it isn't empty, whatever its value, so
//! `FORCE_COLOR=0` turns colors on too. `CLICOLOR` and `CLICOLOR_FORCE` are
//! ignored.
//!
//! # Panic hook
//!
//! Installing the subscriber also replaces the panic hook, so a panic anywhere in
//! the process, on any thread and caught or not, is one `error` event with target
//! `panic`, in place of the default hook's lines on stderr:
//!
//! ```text
//! ERROR panic: panicked: index out of bounds: the len is 0 but the index is 3 thread="tokio-runtime-worker" location=src/users.rs:27:18
//! ```
//!
//! The filter always lets it through, whatever `RUST_LOG` says, even `panic=off`.
//! With `RUST_BACKTRACE` set, the event carries the backtrace too. A panic before
//! the subscriber is installed still goes to the default hook.
//!
//! # Features
//!
//! - `testing`: adds the `testing` module, with `LogCapture` to check what a test
//!   logged.
//!
//! [directive syntax]: https://docs.rs/tracing-subscriber/latest/tracing_subscriber/filter/struct.EnvFilter.html#directives

use std::backtrace::{Backtrace, BacktraceStatus};
use std::io::IsTerminal as _;
use std::panic::PanicHookInfo;

use tracing::{Event, Subscriber, error, warn};
use tracing_subscriber::filter::ParseError;
use tracing_subscriber::fmt::format::Writer;
use tracing_subscriber::fmt::{FmtContext, FormatEvent, FormatFields, MakeWriter};
use tracing_subscriber::layer::SubscriberExt as _;
use tracing_subscriber::registry::LookupSpan;
use tracing_subscriber::util::SubscriberInitExt as _;
use tracing_subscriber::{EnvFilter, Layer, Registry};

#[cfg(feature = "testing")]
pub mod testing;

/// Installs the subscriber, with `default_filter` for when `RUST_LOG` is unset or
/// invalid.
///
/// Same as `Builder::new(default_filter).init()`.
///
/// # Panics
///
/// If `default_filter` isn't a valid filter, or a global subscriber is already
/// installed.
pub fn init(default_filter: impl Into<String>) {
    Builder::new(default_filter).init();
}

/// Builds the global subscriber, for when [`init`] isn't enough.
#[must_use = "call `.init()` to install the subscriber"]
pub struct Builder {
    default_filter: String,
    layers: Vec<BoxedLayer>,
    one_line: bool,
}

impl Builder {
    pub fn new(default_filter: impl Into<String>) -> Self {
        Self {
            default_filter: default_filter.into(),
            layers: Vec::new(),
            one_line: false,
        }
    }

    /// Whether to print each event on stdout as one line, with every newline in it as
    /// `\n`.
    ///
    /// It is off by default.
    ///
    /// For a log collector that reads line by line, which takes each line of a panic's
    /// message or an error's `Debug` as an event of its own.
    ///
    /// ```no_run
    /// use std::io::IsTerminal as _;
    ///
    /// uima_log_tracing_subscriber::Builder::new("info")
    ///     .one_line(!std::io::stdout().is_terminal())
    ///     .init();
    /// ```
    pub fn one_line(mut self, one_line: bool) -> Self {
        self.one_line = one_line;
        self
    }

    /// Adds a layer next to the stdout one, behind the same filter.
    pub fn with_layer(mut self, layer: impl Layer<Registry> + Send + Sync + 'static) -> Self {
        self.layers.push(Box::new(layer));
        self
    }

    /// Installs the subscriber as the global default, and the panic hook that logs
    /// through it.
    ///
    /// # Panics
    ///
    /// If the default filter isn't valid, or a global subscriber is already installed.
    pub fn init(self) {
        let (filter, invalid) = env_filter(
            std::env::var("RUST_LOG").ok().as_deref(),
            &self.default_filter,
        );

        let ansi = ColorChoice::from_env(|name| std::env::var(name).ok())
            .use_color(std::io::stdout().is_terminal());

        let options = FormatOptions {
            ansi,
            one_line: self.one_line,
        };
        subscriber(filter, self.layers, std::io::stdout, options).init();
        std::panic::set_hook(Box::new(|info| log_panic(info, &Backtrace::capture())));

        // Only now is there a subscriber to report it to.
        if let Some(error) = invalid {
            warn!(%error, default = self.default_filter, "invalid RUST_LOG, using the default filter");
        }
    }
}

type BoxedLayer = Box<dyn Layer<Registry> + Send + Sync>;

/// The subscriber [`Builder::init`] installs, with the stdout writer as a parameter
/// so tests can read what it prints.
fn subscriber<W>(
    filter: EnvFilter,
    layers: Vec<BoxedLayer>,
    writer: W,
    options: FormatOptions,
) -> impl Subscriber + Send + Sync + 'static
where
    W: for<'w> MakeWriter<'w> + Send + Sync + 'static,
{
    let fmt_layer = tracing_subscriber::fmt::layer()
        .with_line_number(true)
        .with_ansi(options.ansi)
        .with_writer(writer)
        .map_event_format(|format| EventFormat {
            // `EventFormat` can't pass on whether to color through the `Writer` it makes.
            format: format.with_ansi(options.ansi),
            one_line: options.one_line,
        });

    // Last, so it wins over any directive for `panic`, as a panic is never noise.
    let filter = filter.add_directive("panic=error".parse().expect("a valid directive"));

    tracing_subscriber::registry()
        // An empty `Vec` layer hints `LevelFilter::OFF` and so silences every event; `None`
        // hints nothing.
        .with((!layers.is_empty()).then_some(layers))
        .with(fmt_layer)
        .with(filter)
}

/// How [`subscriber`] prints each event.
#[derive(Debug, Clone, Copy, Default)]
struct FormatOptions {
    ansi: bool,
    one_line: bool,
}

/// `format`, with each event on one line when `one_line`.
struct EventFormat<F> {
    format: F,
    one_line: bool,
}

impl<S, N, F> FormatEvent<S, N> for EventFormat<F>
where
    S: Subscriber + for<'a> LookupSpan<'a>,
    N: for<'a> FormatFields<'a> + 'static,
    F: FormatEvent<S, N>,
{
    fn format_event(
        &self,
        ctx: &FmtContext<'_, S, N>,
        mut writer: Writer<'_>,
        event: &Event<'_>,
    ) -> std::fmt::Result {
        if !self.one_line {
            return self.format.format_event(ctx, writer, event);
        }

        let mut text = String::new();
        self.format
            .format_event(ctx, Writer::new(&mut text), event)?;
        let text = text.strip_suffix('\n').unwrap_or(&text);
        writeln!(writer, "{}", text.replace('\n', r"\n"))
    }
}

/// Logs a panic as one error event, with `backtrace` when it was captured.
fn log_panic(info: &PanicHookInfo<'_>, backtrace: &Backtrace) {
    let thread = std::thread::current();
    let thread = thread.name().unwrap_or("<unnamed>");
    let location = info
        .location()
        .map_or_else(String::new, ToString::to_string);
    let message = info.payload_as_str().unwrap_or("no message");
    if backtrace.status() == BacktraceStatus::Captured {
        error!(target: "panic", thread, %location, %backtrace, "panicked: {message}");
    } else {
        error!(target: "panic", thread, %location, "panicked: {message}");
    }
}

/// Returns `rust_log` as the filter, or `default` when `rust_log` is unset, blank
/// or invalid.
///
/// An invalid `rust_log` also returns its error, for the caller to log once the
/// subscriber is up.
///
/// # Panics
///
/// If `default` doesn't parse, even when `rust_log` is used.
fn env_filter(rust_log: Option<&str>, default: &str) -> (EnvFilter, Option<ParseError>) {
    let default = EnvFilter::try_new(default)
        .unwrap_or_else(|error| panic!("invalid default filter {default:?}: {error}"));

    match rust_log
        .filter(|s| !s.trim().is_empty())
        .map(EnvFilter::try_new)
    {
        Some(Ok(filter)) => (filter, None),
        Some(Err(error)) => (default, Some(error)),
        None => (default, None),
    }
}

/// What the environment asks for colors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ColorChoice {
    Never,
    Always,
    /// Color only on a terminal.
    Auto,
}

impl ColorChoice {
    /// Reads the color variables, which the crate docs list, through `var`.
    fn from_env(var: impl Fn(&str) -> Option<String>) -> Self {
        let is_set = |name| var(name).is_some_and(|value| !value.is_empty());
        if is_set("FORCE_COLOR") {
            Self::Always
        } else if is_set("NO_COLOR") {
            Self::Never
        } else {
            Self::Auto
        }
    }

    fn use_color(self, is_terminal: bool) -> bool {
        match self {
            Self::Never => false,
            Self::Always => true,
            Self::Auto => is_terminal,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::sync::{Arc, Mutex};

    use uima_testing::{assert, check};

    use tracing::{debug, info, info_span};

    use super::*;

    // Installs the global subscriber and the panic hook, so it relies on nextest running each test
    // in its own process.
    #[test]
    fn init_installs_the_global_subscriber_and_the_panic_hook() {
        init("info");
        check!(tracing::dispatcher::has_been_set());

        let logged = panic_logged_through(|| panic!("broken"));
        check!(logged.contains("panicked: broken"), "{logged}");
    }

    /// What `panicking` logs through a subscriber writing to a [`Captured`], as the
    /// panic hook installed now logs it.
    fn panic_logged_through(panicking: impl FnOnce() + std::panic::UnwindSafe) -> String {
        panic_logged_with("info", panicking)
    }

    /// [`panic_logged_through`] with `filter`.
    fn panic_logged_with(
        filter: &str,
        panicking: impl FnOnce() + std::panic::UnwindSafe,
    ) -> String {
        let stdout = Captured::default();
        let writer = stdout.clone();
        let subscriber = subscriber(
            EnvFilter::new(filter),
            Vec::new(),
            move || writer.clone(),
            FormatOptions::default(),
        );
        tracing::subscriber::with_default(subscriber, || {
            check!(std::panic::catch_unwind(panicking).is_err());
        });
        stdout.text()
    }

    // Sets the panic hook, so it relies on nextest running each test in its own process.
    #[test]
    fn a_panic_is_logged_as_one_error_event_with_its_thread_and_location() {
        std::panic::set_hook(Box::new(|info| log_panic(info, &Backtrace::disabled())));
        let number = 7;
        let line = line!() + 1;
        let logged = panic_logged_through(|| panic!("broken {number}"));

        check!(logged.lines().count() == 1, "{logged}");
        check!(logged.contains(" ERROR panic: "), "{logged}");
        check!(logged.contains("panicked: broken 7"), "{logged}");
        let thread = std::thread::current().name().unwrap().to_owned();
        check!(logged.contains(&format!("thread=\"{thread}\"")), "{logged}");
        check!(
            logged.contains(&format!("location={}:{line}:", file!())),
            "{logged}"
        );
        check!(!logged.contains("backtrace"), "{logged}");

        let logged = panic_logged_through(|| std::panic::panic_any(number));
        check!(logged.contains("panicked: no message"), "{logged}");
    }

    // Sets the panic hook, so it relies on nextest running each test in its own process.
    #[test]
    fn a_panic_is_logged_whatever_the_filter() {
        std::panic::set_hook(Box::new(|info| log_panic(info, &Backtrace::disabled())));
        for filter in ["app=debug", "off", "panic=off"] {
            let logged = panic_logged_with(filter, || panic!("broken"));
            check!(logged.contains("panicked: broken"), "{filter}: {logged}");
        }
    }

    // Sets the panic hook, so it relies on nextest running each test in its own process.
    #[test]
    fn a_captured_backtrace_goes_with_the_panic() {
        std::panic::set_hook(Box::new(|info| {
            log_panic(info, &Backtrace::force_capture())
        }));
        let logged = panic_logged_through(|| panic!("broken"));

        check!(logged.contains("panicked: broken"), "{logged}");
        check!(logged.contains("backtrace="), "{logged}");
        check!(
            logged.contains("a_captured_backtrace_goes_with_the_panic"),
            "the frames: {logged}"
        );
    }

    /// A writer that keeps what was written, for reading back after logging.
    #[derive(Clone, Default)]
    struct Captured(Arc<Mutex<Vec<u8>>>);

    impl Captured {
        fn text(&self) -> String {
            String::from_utf8(self.0.lock().unwrap().clone()).unwrap()
        }

        fn layer(&self) -> BoxedLayer {
            let writer = self.clone();
            Box::new(tracing_subscriber::fmt::layer().with_writer(move || writer.clone()))
        }
    }

    impl Write for Captured {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// Logs one event at info and one at debug through `subscriber`.
    fn log_two_events(subscriber: impl Subscriber + Send + Sync + 'static) {
        tracing::subscriber::with_default(subscriber, || {
            info!("shown");
            debug!("filtered");
        });
    }

    #[test]
    #[should_panic(expected = "invalid default filter")]
    fn invalid_default_panics_even_with_a_valid_rust_log() {
        env_filter(Some("info"), "info,=[");
    }

    fn color_choice(vars: &[(&str, &str)]) -> ColorChoice {
        ColorChoice::from_env(|name| {
            vars.iter()
                .find(|(n, _)| *n == name)
                .map(|(_, v)| v.to_string())
        })
    }

    #[test]
    fn color_follows_the_terminal_by_default() {
        check!(color_choice(&[]) == ColorChoice::Auto);
        check!(ColorChoice::Auto.use_color(true));
        check!(!ColorChoice::Auto.use_color(false));
    }

    #[test]
    fn no_color_turns_colors_off_whatever_its_value() {
        for value in ["1", "0", "false"] {
            check!(color_choice(&[("NO_COLOR", value)]) == ColorChoice::Never);
        }
        check!(!ColorChoice::Never.use_color(true));
    }

    #[test]
    fn force_color_turns_colors_on_whatever_its_value() {
        for value in ["1", "0", "false"] {
            check!(color_choice(&[("FORCE_COLOR", value)]) == ColorChoice::Always);
        }
        check!(ColorChoice::Always.use_color(false));
    }

    #[test]
    fn force_color_wins_over_no_color() {
        check!(color_choice(&[("NO_COLOR", "1"), ("FORCE_COLOR", "1")]) == ColorChoice::Always);
    }

    #[test]
    fn empty_counts_as_unset() {
        for name in ["NO_COLOR", "FORCE_COLOR"] {
            check!(color_choice(&[(name, "")]) == ColorChoice::Auto);
        }
    }

    #[test]
    fn clicolor_variables_are_ignored() {
        check!(color_choice(&[("CLICOLOR_FORCE", "1"), ("CLICOLOR", "0")]) == ColorChoice::Auto);
    }

    #[test]
    fn logs_without_extra_layers() {
        let stdout = Captured::default();
        let writer = stdout.clone();
        log_two_events(subscriber(
            EnvFilter::new("info"),
            Vec::new(),
            move || writer.clone(),
            FormatOptions::default(),
        ));

        check!(stdout.text().contains("shown"));
        check!(!stdout.text().contains("filtered"));
    }

    #[test]
    fn every_extra_layer_gets_the_filtered_events() {
        let (stdout, first, second) = (
            Captured::default(),
            Captured::default(),
            Captured::default(),
        );
        let writer = stdout.clone();
        let layers = vec![first.layer(), second.layer()];
        log_two_events(subscriber(
            EnvFilter::new("info"),
            layers,
            move || writer.clone(),
            FormatOptions::default(),
        ));

        for captured in [stdout, first, second] {
            check!(captured.text().contains("shown"));
            check!(!captured.text().contains("filtered"));
        }
    }

    #[test]
    fn rust_log_wins_when_valid() {
        let (filter, invalid) = env_filter(Some("warn"), "info");
        check!(filter.to_string() == "warn");
        check!(invalid.is_none());
    }

    #[test]
    fn unset_rust_log_uses_the_default_quietly() {
        let (filter, invalid) = env_filter(None, "info");
        check!(filter.to_string() == "info");
        check!(invalid.is_none());
    }

    #[test]
    fn blank_rust_log_counts_as_unset() {
        let (filter, invalid) = env_filter(Some(" "), "info");
        check!(filter.to_string() == "info");
        check!(invalid.is_none());
    }

    #[test]
    fn invalid_rust_log_uses_the_default_and_reports_it() {
        let (filter, invalid) = env_filter(Some("info,=["), "info");
        check!(filter.to_string() == "info");
        check!(invalid.is_some());
    }

    /// What an event whose message, field and span field each hold a newline prints,
    /// and one more event after it.
    fn printed(options: FormatOptions) -> String {
        let stdout = Captured::default();
        let writer = stdout.clone();
        let subscriber = subscriber(
            EnvFilter::new("info"),
            Vec::new(),
            move || writer.clone(),
            options,
        );
        tracing::subscriber::with_default(subscriber, || {
            let _span = info_span!("job", input = %"e\nf").entered();
            error!(error = %"c\nd", "a\nb");
            info!("next");
        });
        stdout.text()
    }

    #[test]
    fn one_line_prints_each_event_as_one_line() {
        let one_line = FormatOptions {
            one_line: true,
            ..Default::default()
        };
        let text = printed(one_line);

        check!(text.ends_with('\n'), "{text}");
        let lines = text.lines().collect::<Vec<_>>();
        assert!(lines.len() == 2, "{text}");
        for part in [r"a\nb", r"c\nd", r"e\nf"] {
            check!(lines[0].contains(part), "{part}: {text}");
        }
        check!(lines[1].ends_with("next"), "{text}");

        let colored = printed(FormatOptions {
            ansi: true,
            ..one_line
        });
        check!(colored.contains("\x1b[31mERROR"), "{colored}");
    }

    #[test]
    fn newlines_are_kept_without_one_line() {
        let text = printed(FormatOptions::default());

        for part in ["a\nb", "c\nd", "e\nf"] {
            check!(text.contains(part), "{part}: {text}");
        }
    }
}
