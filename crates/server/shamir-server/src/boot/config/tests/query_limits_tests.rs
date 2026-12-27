//! R4b-1 follow-up: `security.query_limits.max_in_flight_requests_per_session`
//! must reject `0` at startup — zero admits nothing, it is not a disable
//! switch (see `QueryLimitsConfig::max_in_flight_requests_per_session`'s doc
//! comment and `Config::validate`) — and, when the key is OMITTED, must
//! resolve to `shamir_tunables::instance_defaults::CONN_MAX_IN_FLIGHT`.

use crate::config::{
    resolve_worker_threads, Config, ConfigError, CursorLimitsConfig, ReadCacheConfig,
};
use crate::tests::boot::config::ktav_edit::insert_value;

const EXAMPLE: &str = include_str!("../../../../../../../deploy/server.example.ktav");

#[test]
fn example_profiles_admit_a_positive_per_session_in_flight_cap() {
    let cfg: Config = ktav::from_str(EXAMPLE).unwrap();
    assert!(
        cfg.security.query_limits.max_in_flight_requests_per_session >= 1,
        "shipped example must not ship a zero cap"
    );
    cfg.validate().unwrap();
}

/// The shipped example does NOT set the key; the resolved value must be
/// exactly `CONN_MAX_IN_FLIGHT`, so the session-level cap and the
/// per-connection transport semaphore start in lockstep.
#[test]
fn omitted_field_resolves_to_conn_max_in_flight() {
    assert!(
        !EXAMPLE.contains("max_in_flight_requests_per_session"),
        "example is expected to omit the key; update this test if it ever sets it"
    );
    let cfg: Config = ktav::from_str(EXAMPLE).unwrap();
    assert_eq!(
        cfg.security.query_limits.max_in_flight_requests_per_session,
        shamir_tunables::instance_defaults::CONN_MAX_IN_FLIGHT,
        "omitted field must default to CONN_MAX_IN_FLIGHT"
    );
}

/// A nonzero explicit value in the file is accepted and kept verbatim.
#[test]
fn explicit_nonzero_field_is_accepted() {
    let text = insert_value(
        EXAMPLE,
        "security.query_limits.max_in_flight_requests_per_session",
        &ktav::Value::Integer("17".into()),
    );
    assert_ne!(text, EXAMPLE, "injection point must exist in the example");
    let cfg: Config = ktav::from_str(&text).unwrap();
    assert_eq!(
        cfg.security.query_limits.max_in_flight_requests_per_session,
        17
    );
    cfg.validate().unwrap();
}

#[test]
fn zero_per_session_in_flight_cap_is_a_validation_error() {
    let mut cfg: Config = ktav::from_str(EXAMPLE).unwrap();
    cfg.security.query_limits.max_in_flight_requests_per_session = 0;
    match cfg.validate() {
        Err(ConfigError::Validation(reason)) => {
            assert!(
                reason.contains("max_in_flight_requests_per_session"),
                "error must name the offending field: {reason}"
            );
        }
        other => panic!("expected ConfigError::Validation, got {other:?}"),
    }
    // And the cap one above zero round-trips fine.
    cfg.security.query_limits.max_in_flight_requests_per_session = 1;
    cfg.validate().unwrap();
}

#[test]
fn the_read_cache_ceiling_parses_and_defaults_to_512_mib() {
    let cfg: Config = ktav::from_str(EXAMPLE).unwrap();
    assert_eq!(cfg.read_cache.max_bytes, 512 * 1024 * 1024);
    assert_eq!(ReadCacheConfig::default().max_bytes, 512 * 1024 * 1024);
    let small: ReadCacheConfig = ktav::from_str("max_bytes: 1048576\n").unwrap();
    assert_eq!(small.max_bytes, 1_048_576);
    assert!(ktav::from_str::<ReadCacheConfig>("max_byte: 1\n").is_err());
}

#[test]
fn worker_threads_follow_the_machine_and_the_setting() {
    assert_eq!(resolve_worker_threads(None, 32).unwrap(), 32);
    assert_eq!(resolve_worker_threads(None, 2).unwrap(), 4);
    assert_eq!(resolve_worker_threads(Some("12"), 2).unwrap(), 12);
    for bad in ["0", "-1", "many", "4096"] {
        assert!(resolve_worker_threads(Some(bad), 8).is_err(), "{bad}");
    }
}

/// The `security.cursors` block: omitted, it resolves to the documented
/// default constants; an explicit minimum of 1 for every field is
/// accepted; each zero is rejected at config load (there is no legitimate
/// 0-means-disabled reading).
#[test]
fn cursor_limits_default_and_reject_zero_minimums() {
    let cfg: Config = ktav::from_str(EXAMPLE).unwrap();
    assert_eq!(cfg.security.cursors.max_cursors_per_session, 16);
    assert_eq!(cfg.security.cursors.idle_timeout_secs, 60);
    assert_eq!(cfg.security.cursors.max_lifetime_secs, 600);
    assert_eq!(cfg.security.cursors.max_cursor_page_size, 10_000);
    cfg.validate().unwrap();

    // The minimum one above zero is accepted for every field.
    let mut minimal = cfg;
    minimal.security.cursors = CursorLimitsConfig {
        max_cursors_per_session: 1,
        idle_timeout_secs: 1,
        max_lifetime_secs: 1,
        max_cursor_page_size: 1,
    };
    minimal.validate().unwrap();

    // Each zero field is a validation error naming the offending field.
    for (name, set_zero) in [
        (
            "max_cursor_page_size",
            (|c: &mut Config| c.security.cursors.max_cursor_page_size = 0) as fn(&mut Config),
        ),
        (
            "idle_timeout_secs",
            (|c: &mut Config| c.security.cursors.idle_timeout_secs = 0) as fn(&mut Config),
        ),
        (
            "max_lifetime_secs",
            (|c: &mut Config| c.security.cursors.max_lifetime_secs = 0) as fn(&mut Config),
        ),
        (
            "max_cursors_per_session",
            (|c: &mut Config| c.security.cursors.max_cursors_per_session = 0) as fn(&mut Config),
        ),
    ] {
        let mut cfg: Config = ktav::from_str(EXAMPLE).unwrap();
        set_zero(&mut cfg);
        match cfg.validate() {
            Err(ConfigError::Validation(reason)) => {
                assert!(reason.contains(name), "zero {name}: {reason}");
            }
            other => panic!("zero {name} must be rejected, got {other:?}"),
        }
    }
}
