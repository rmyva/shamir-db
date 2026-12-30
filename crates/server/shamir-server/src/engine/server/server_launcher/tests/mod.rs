//! `#[cfg(test)]`-gated tests for the [`ServerLauncher`] boot path.

#[path = "metrics/activity_gauge_binding_tests.rs"]
mod activity_gauge_binding_tests;
mod backup;
mod cancel;
mod default_database_tests;
#[path = "metrics/load_metrics_binding_tests.rs"]
mod load_metrics_binding_tests;
#[path = "metrics/metrics_without_http_tests.rs"]
mod metrics_without_http_tests;
mod shutdown;
