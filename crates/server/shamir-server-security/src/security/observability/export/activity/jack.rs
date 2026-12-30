//! What the series of the mcp-jack listener mean. The listener writes them; a
//! server without it shows none.

pub(crate) fn describe_jack_metrics() {
    for (name, help) in [
        (
            "shamir_jack_connections_total",
            "Connections of the mcp-jack listener by what became of them in the transport",
        ),
        (
            "shamir_jack_requests_total",
            "Database requests over mcp-jack by outcome",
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
