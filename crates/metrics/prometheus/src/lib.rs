//! Exports the metrics declared with [`uima_metrics`] to Prometheus, on a port of
//! their own.
//!
//! # Examples
//!
//! ```no_run
//! # use uima_metrics::{Counter, metrics};
//! # #[metrics]
//! # pub struct JobMetrics {
//! #     /// Runs.
//! #     #[metric(name = "job_runs_total")]
//! #     runs: Counter,
//! # }
//! # async fn example() -> anyhow::Result<()> {
//! use tokio::net::TcpListener;
//! use uima_cancel::CancelToken;
//! use uima_metrics_prometheus::{MetricsServer, Prometheus};
//! use uima_subsystem::Subsystem as _;
//!
//! // Install before any metric is recorded. Until then what is recorded is dropped, and a
//! // handle taken records nothing, even after.
//! let exporter = Prometheus::new()
//!     .metrics(JobMetrics::ALL)
//!     .global_label("service", "purger")
//!     .build_info("0123abc")
//!     .install()?;
//!
//! let listener = TcpListener::bind(("127.0.0.1", 9100)).await?;
//! MetricsServer::new(listener, exporter)
//!     .run(CancelToken::new())
//!     .await?;
//! # Ok(())
//! # }
//! ```

use std::future::IntoFuture as _;
use std::time::Duration;

use anyhow::{Context as _, bail, ensure};
use axum::Router;
use axum::routing::get;
use metrics::{KeyName, Recorder as _, SharedString};
use metrics_exporter_prometheus::{
    Matcher, PrometheusBuilder, PrometheusHandle, PrometheusRecorder,
};
use tokio::net::TcpListener;
use tracing::{info, warn};
use uima_cancel::{CancelExt as _, CancelToken};
use uima_metrics::{Description, Gauge, Kind, metrics};
use uima_subsystem::Subsystem;

#[cfg(test)]
mod tests;

/// How often the server drains the histograms' samples, which otherwise pile up
/// until a scrape.
const UPKEEP_EVERY: Duration = Duration::from_secs(5);
/// How long the server waits, once cancelled, for its connections to finish.
///
/// It stays within Prometheus' default scrape timeout of 10 s.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(5);

/// The exporter's setup, installed once for the whole process.
#[derive(Debug, Default)]
pub struct Prometheus {
    metrics: Vec<&'static Description>,
    global_labels: Vec<(String, String)>,
    sha: Option<String>,
}

impl Prometheus {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds the metrics of a struct's `ALL`, so each is exported with its help and a
    /// histogram with its buckets.
    ///
    /// A histogram not added is exported as a summary, and a metric not added has no
    /// help.
    pub fn metrics(mut self, metrics: &'static [Description]) -> Self {
        self.metrics.extend(metrics);
        self
    }

    /// Adds a label every series gets, such as the service's name.
    pub fn global_label(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.global_labels.push((name.into(), value.into()));
        self
    }

    /// Exports `build_info`, always 1, labelled with `sha`, the commit the binary was
    /// built from.
    pub fn build_info(mut self, sha: impl Into<String>) -> Self {
        self.sha = Some(sha.into());
        self
    }

    /// Installs the exporter as the recorder of the whole process.
    ///
    /// # Errors
    ///
    /// Fails when a recorder is installed already, when a name is added again as
    /// another metric or clashes with the series of a histogram, when the sha is empty
    /// or has whitespace or a control character or `build_info` is added besides it,
    /// when a global label is given twice or has an empty value, and when a histogram's
    /// buckets are empty.
    pub fn install(self) -> anyhow::Result<Exporter> {
        let recorder = self.build()?;
        let handle = recorder.handle();
        metrics::set_global_recorder(recorder)
            .context("a metrics recorder is installed already")?;
        Ok(Exporter(handle))
    }

    /// The recorder [`Prometheus::install`] installs.
    fn build(mut self) -> anyhow::Result<PrometheusRecorder> {
        if let Some(sha) = &self.sha {
            ensure!(
                !sha.is_empty() && !sha.chars().any(|c| c.is_whitespace() || c.is_control()),
                "the sha of `build_info` is empty or has whitespace or a control character",
            );
            ensure!(
                !self
                    .metrics
                    .iter()
                    .any(|metric| metric.name == "build_info"),
                "`build_info` is added, which the exporter exports given a sha",
            );
            self.metrics.extend(BuildInfoMetrics::ALL);
        }
        check_declared_once(&self.metrics)?;
        check_global_labels(&self.global_labels)?;

        let mut builder = PrometheusBuilder::new();
        for metric in &self.metrics {
            if let Some(buckets) = metric.buckets {
                builder = builder
                    .set_buckets_for_metric(Matcher::Full(metric.name.to_owned()), buckets)
                    .with_context(|| format!("bad buckets for `{}`", metric.name))?;
            }
        }
        for (name, value) in self.global_labels {
            builder = builder.add_global_label(name, value);
        }
        let recorder = builder.build_recorder();

        for metric in &self.metrics {
            let name = KeyName::from_const_str(metric.name);
            let help = SharedString::const_str(metric.help);
            match metric.kind {
                Kind::Counter => recorder.describe_counter(name, metric.unit, help),
                Kind::Gauge => recorder.describe_gauge(name, metric.unit, help),
                Kind::Histogram => recorder.describe_histogram(name, metric.unit, help),
            }
        }
        // Publishes the help, which a `describe_*!` elsewhere could replace until then.
        recorder.handle().run_upkeep();
        if let Some(sha) = &self.sha {
            metrics::with_local_recorder(&recorder, || {
                BuildInfoMetrics::with(sha).build_info().set(1.0);
            });
        }
        Ok(recorder)
    }
}

/// The installed exporter, for [`MetricsServer`] to serve.
#[derive(Debug, Clone)]
pub struct Exporter(PrometheusHandle);

/// Serves `/metrics` on a listener of its own, which should stay off the public
/// network, and meanwhile drains the histograms' samples so they don't pile up
/// while nobody scrapes.
///
/// Once cancelled, it stops within 5 s. A connection still open then, such as a
/// client that sent half a request, is left to the runtime, which drops it when it
/// shuts down.
#[derive(Debug)]
pub struct MetricsServer {
    listener: TcpListener,
    handle: PrometheusHandle,
}

impl MetricsServer {
    pub fn new(listener: TcpListener, exporter: Exporter) -> Self {
        Self {
            listener,
            handle: exporter.0,
        }
    }
}

impl Subsystem for MetricsServer {
    fn name(&self) -> &str {
        "metrics"
    }

    async fn run(self, cancel: CancelToken) -> anyhow::Result<()> {
        let Self { listener, handle } = self;
        if let Ok(addr) = listener.local_addr() {
            info!(%addr, "serving metrics");
        }

        let serve = axum::serve(listener, router(handle.clone()))
            .with_graceful_shutdown(cancel.cancelled())
            .into_future();
        // axum waits for every connection once shut down, so a stuck one would hold up the
        // shutdown for ever.
        let served = async {
            tokio::select! {
                served = serve => served,
                () = async {
                    cancel.cancelled().await;
                    tokio::time::sleep(SHUTDOWN_GRACE).await;
                } => {
                    warn!("stopped with connections open {SHUTDOWN_GRACE:?} after cancelled");
                    Ok(())
                }
            }
        };
        let upkeep = async {
            let mut ticker = tokio::time::interval(UPKEEP_EVERY);
            while ticker.tick().until_cancelled(&cancel).await.is_some() {
                handle.run_upkeep();
            }
        };
        let (served, ()) = tokio::join!(served, upkeep);
        served.context("failed to serve metrics")
    }
}

#[metrics(labels(sha: &str))]
struct BuildInfoMetrics {
    /// A gauge always at 1, labelled with the commit the binary was built from.
    #[metric(name = "build_info")]
    build_info: Gauge,
}

/// The server's only route.
fn router(handle: PrometheusHandle) -> Router {
    Router::new().route("/metrics", get(move || async move { handle.render() }))
}

/// Checks that each name means one metric, and that no name is one of a histogram's
/// series.
fn check_declared_once(metrics: &[&Description]) -> anyhow::Result<()> {
    for (at, metric) in metrics.iter().enumerate() {
        for earlier in &metrics[..at] {
            if earlier.name == metric.name {
                ensure!(
                    earlier == metric,
                    "`{}` is added again as another metric",
                    metric.name,
                );
            } else if let Some(series) = series(earlier).find(|s| series(metric).any(|t| t == *s)) {
                bail!(
                    "`{}` and `{}` both give the series `{series}`",
                    earlier.name,
                    metric.name,
                );
            }
        }
    }
    Ok(())
}

/// The names of the series a metric is exported as.
fn series(metric: &Description) -> impl Iterator<Item = String> {
    let suffixes: &[&str] = match metric.kind {
        Kind::Histogram => &["", "_bucket", "_count", "_sum"],
        Kind::Counter | Kind::Gauge => &[""],
    };
    suffixes
        .iter()
        .map(|suffix| format!("{}{suffix}", metric.name))
}

/// Checks that each global label is given once and has a value, since Prometheus
/// reads an empty one as no label at all.
fn check_global_labels(labels: &[(String, String)]) -> anyhow::Result<()> {
    for (at, (name, value)) in labels.iter().enumerate() {
        ensure!(
            !labels[..at].iter().any(|(earlier, _)| earlier == name),
            "the global label `{name}` is given twice",
        );
        ensure!(
            !value.is_empty(),
            "the global label `{name}` has an empty value"
        );
    }
    Ok(())
}
