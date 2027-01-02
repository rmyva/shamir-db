//! What the series of the mcp-jack listener mean. The listener writes them; a
//! server without it shows none.

pub(crate) fn describe_jack_metrics() {
    for (name, help) in [
        (
            "shamir_jack_connections_total",
            "Connections of the mcp-jack listener by transport result; shamir_jack_connections_total{result=\"key_request_limit\"} counts only per-key concurrency admission refusals, not post-auth rate-limit refusals",
        ),
        (
            "shamir_jack_requests_total",
            "Database requests over mcp-jack by outcome; post-auth rate-limit refusals increment shamir_jack_requests_total{outcome=\"not_run\"}",
        ),
        (
            "shamir_jack_ambiguous_keys_total",
            "Uses of a login key that more than one account has active: refused",
        ),
    ] {
        metrics::describe_counter!(name, metrics::Unit::Count, help);
    }
    metrics::describe_gauge!(
        "shamir_jack_sessions",
        metrics::Unit::Count,
        "Open sessions of the mcp-jack listener, one per login key"
    );
}
