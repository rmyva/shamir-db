//! Counters of the process as a whole: unclean shutdowns, lost audit events
//! and log lines, logins.

use crate::security::observability::logging::lost_log_lines;

/// The sinks count their own losses; a scrape copies the total.
pub(crate) fn record_process_counters() {
    metrics::counter!("shamir_log_lines_lost_total").absolute(lost_log_lines());
}

/// Describe the counters and touch them, so that a scrape shows them at zero.
pub(crate) fn register_process_counters() {
    metrics::describe_counter!(
        "shutdown_unclean_total",
        metrics::Unit::Count,
        "Shutdowns that did not complete cleanly"
    );
    metrics::counter!("shutdown_unclean_total").increment(0);
    metrics::describe_counter!(
        "shamir_audit_events_lost_total",
        metrics::Unit::Count,
        "Audit events that were refused or could not be written"
    );
    metrics::counter!("shamir_audit_events_lost_total").increment(0);
    metrics::describe_counter!(
        "shamir_log_lines_lost_total",
        metrics::Unit::Count,
        "Log lines dropped because the log sink was full or failed"
    );
    metrics::counter!("shamir_log_lines_lost_total").increment(0);
    metrics::describe_counter!(
        "auth_attempts_total",
        metrics::Unit::Count,
        "Number of authentication attempts, bucketed by terminal result \
         label: success / bad_proof / locked_out / unknown_user / \
         rate_limited / unsupported_version / policy / io_or_decode"
    );
    for label in [
        "success",
        "bad_proof",
        "locked_out",
        "unknown_user",
        "rate_limited",
        "unsupported_version",
        "policy",
        "io_or_decode",
    ] {
        metrics::counter!("auth_attempts_total", "result" => label).increment(0);
    }
}
