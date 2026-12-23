//! Hostile-input coverage for the incoming TLS acceptance performed by the
//! accept loops (`engine/server/server_launcher/accept_loops.rs:35` binds
//! `tokio::time::timeout(ctx.auth_init_timeout, acceptor.accept(tcp))`)
//! (#2188).
//!
//! Reachability limit, stated explicitly: the loop item
//! `accept_loop_tcp` (`accept_loops.rs:35`) is `pub(super)` inside
//! `engine::server::server_launcher`; this suite lives in the separate
//! `crate::tests::security::entry_tls` subtree, so no plain standard
//! child-module path reaches it, and the `server_launcher` folder is
//! already at the 7-entry layout cap (http, launch.rs, listeners.rs,
//! mod.rs, support, tests, accept_loops.rs). Source visibility and layout
//! are therefore not widened or restructured. The exact private consumer
//! that remains untested here is the `accept_loop_tcp` wiring itself —
//! the connection-slot reservation plus the
//! `tokio::time::timeout(ctx.auth_init_timeout, acceptor.accept(tcp))`
//! wrap and its cancelled-connection handling. These tests cover only the
//! acceptance stage it calls: a real `TlsAcceptor::accept` built from the
//! crate's own PEM producer (`crate::tls::load_or_generate`) and
//! `shamir_transport_tcp::tls::make_server_config_from_pem`, driven by
//! mutations of a real `TlsConnector` flight, with a real connector as
//! the accepted control. Caps cited: TLS 1.3-only configs
//! (`shamir_transport_tcp::tls`).
//!
//! Watchdog note: each case runs under a two-second deadline, but a timeout
//! cannot preempt a CPU loop that never awaits; every loop here is bounded
//! by construction.
//!
//! Allocation: no counting allocator; `src/main.rs` owns the binary
//! allocator and no test binary here declares one.

#[path = "support.rs"]
mod support;

#[path = "tls_accept_tests.rs"]
mod tls_accept_tests;
