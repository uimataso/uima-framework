//! `LogCapture` as an app's tests use it. Only another crate can check that the
//! `testing` feature makes it public, as the crate's own tests see it either way.

#![cfg(feature = "testing")]

use tracing::{Level, warn};
use uima_log_tracing_subscriber::testing::LogCapture;
use uima_testing::check;

#[test]
fn the_testing_feature_exposes_log_capture() {
    let logs = LogCapture::start();
    warn!("retrying later");

    check!(logs.has_message(Level::WARN, "retrying"));
}
