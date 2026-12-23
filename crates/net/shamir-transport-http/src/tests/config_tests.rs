//! REST server configuration, route table and TLS 1.3 config tests.

use crate::config::{RestConfigError, RestLimits, RestServerConfig};
use crate::route::{resolve_route, Route, RouteError};
use crate::tests::support::tls_pair;

/// Canonical authorities are accepted and derive a `rest:` audience.
#[test]
fn canonical_authorities_are_accepted() {
    let config = RestServerConfig::new("api.example:8443").unwrap();
    assert_eq!(config.authority(), "api.example:8443");
    assert_eq!(config.audience(), "rest:api.example:8443");

    let v6 = RestServerConfig::new("[::1]:443").unwrap();
    assert_eq!(v6.audience(), "rest:[::1]:443");

    let bare = RestServerConfig::new("localhost").unwrap();
    assert_eq!(bare.authority(), "localhost");
}

/// Non-canonical authorities are rejected.
#[test]
fn non_canonical_authorities_are_rejected() {
    for authority in ["", "API.example", "host name", "host/path", "host?query"] {
        assert_eq!(
            RestServerConfig::new(authority).unwrap_err(),
            RestConfigError::InvalidAuthority,
            "authority {authority:?} must be rejected"
        );
    }
}

/// `with_limits` replaces the limits wholesale.
#[test]
fn with_limits_replaces_limits() {
    let limits = RestLimits {
        max_body_bytes: 4096,
        ..RestLimits::default()
    };
    let config = RestServerConfig::new("api.example:8443")
        .unwrap()
        .with_limits(limits);
    assert_eq!(config.limits().max_body_bytes, 4096);
}

/// Default limit constants are the documented values.
#[test]
fn default_limits_match_constants() {
    let limits = RestLimits::default();
    assert_eq!(limits.max_head_bytes, 8192);
    assert_eq!(limits.max_headers, 64);
    assert_eq!(limits.max_body_bytes, 16 * 1024 * 1024);
    assert!(limits.tls_handshake_timeout > std::time::Duration::ZERO);
    assert!(limits.head_timeout > std::time::Duration::ZERO);
    assert!(limits.body_timeout > std::time::Duration::ZERO);
    assert!(limits.write_timeout > std::time::Duration::ZERO);
    assert!(limits.connection_drain_timeout > std::time::Duration::ZERO);
}

/// The two fixed routes resolve for their allowed methods.
#[test]
fn resolve_route_matches_fixed_table() {
    assert_eq!(resolve_route("GET", "/shamir/v1/ping"), Ok(Route::Ping));
    assert_eq!(
        resolve_route("POST", "/shamir/v1/request"),
        Ok(Route::Request)
    );
    assert_eq!(
        resolve_route("POST", "/shamir/v1/ping"),
        Err(RouteError::MethodNotAllowed { allow: "GET" })
    );
    assert_eq!(
        resolve_route("GET", "/shamir/v1/request"),
        Err(RouteError::MethodNotAllowed { allow: "POST" })
    );
    assert_eq!(
        resolve_route("GET", "/shamir/v1/other"),
        Err(RouteError::NotFound)
    );
}

/// Malformed request targets are rejected before route matching.
#[test]
fn resolve_route_rejects_malformed_targets() {
    for target in [
        "",
        "shamir/v1/ping",
        "/shamir/v1/ping?x=1",
        "/shamir/v1/ping#f",
        "/shamir/v1/%70ing",
        "http://api/shamir/v1/ping",
        "/shamir/v1/ping\r",
    ] {
        assert_eq!(
            resolve_route("GET", target),
            Err(RouteError::MalformedTarget),
            "target {target:?} must be rejected"
        );
    }
}

/// `tls13_http_config` pins `http/1.1` ALPN and disables 0-RTT.
#[test]
fn tls13_http_config_pins_alpn_and_no_early_data() {
    let (server, _) = tls_pair();
    let tls = crate::tls13_http_config(&server).unwrap();
    assert_eq!(tls.alpn_protocols, vec![b"http/1.1".to_vec()]);
    assert_eq!(tls.max_early_data_size, 0);
}
