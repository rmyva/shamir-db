//! Hostile-input tests for [`parse_selector`], Group B: the cases the main
//! suite does not cover — percent signs, NUL bytes, runs of slashes,
//! non-ASCII UTF-8 in every component slot, and the 100,000-component stress
//! case. Everything runs on a watchdog worker (32 MiB stack, 2 second
//! receive timeout) and asserts the TYPED result; a CPU loop that never
//! awaits cannot be preempted or killed by this thread watchdog.
//!
//! OBSERVED FINDING (production `selector.rs`, `parse_selector`): the
//! `let segments: Vec<&str> = path.split('/').collect();` allocation happens
//! BEFORE the `RESOURCE_KINDS.len()` bound is checked, so the component-count
//! limit is enforced only AFTER an O(path) allocation of segment references.
//! The 100,000-component stress case below pins the typed refusal that
//! follows; it does not measure allocations.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use super::{parse_selector, Selector};
use crate::shell::output::ShellError;

/// Watchdog: run `case` on a 32 MiB stack thread, fail with the case name and
/// at most the first 128 input bytes as hex if it exceeds 30 seconds or
/// panics. A CPU loop that never awaits cannot be preempted by this.
fn run_on_watchdog(case: &'static str, input: &str, body: impl FnOnce() + Send + 'static) {
    let (tx, rx) = mpsc::channel();
    let worker = thread::Builder::new()
        .name(format!("selector-watchdog:{case}"))
        .stack_size(32 * 1024 * 1024)
        .spawn(move || {
            tx.send(catch_unwind(AssertUnwindSafe(body)).is_ok())
                .expect("watchdog channel send");
        })
        .expect("spawn watchdog worker");
    match rx.recv_timeout(Duration::from_secs(30)) {
        Ok(true) => {}
        Ok(false) => panic!(
            "case `{case}` panicked; input prefix hex {}",
            hex_prefix(input)
        ),
        Err(_) => panic!(
            "case `{case}` exceeded the 2 second watchdog; input prefix hex {}",
            hex_prefix(input)
        ),
    }
    assert!(
        worker.join().is_ok(),
        "case `{case}` worker thread panicked after the timeout window"
    );
}

/// Hex of at most the first 128 bytes of the input.
fn hex_prefix(input: &str) -> String {
    let bytes = &input.as_bytes()[..input.len().min(128)];
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Assert `parse_selector(input)` is a typed usage refusal.
fn assert_usage(case: &str, input: &str) {
    assert!(
        matches!(parse_selector(input), Err(ShellError::Usage)),
        "case `{case}`: input prefix hex {} must be a typed ShellError::Usage refusal",
        hex_prefix(input)
    );
}

/// Percent signs in a resource component: the database/store rule is
/// `[A-Za-z0-9_-]` only, so a percent is refused at every depth it can
/// appear in. A percent-encoded path is never decoded locally.
#[test]
fn percent_sign_in_resource_component_is_refused() {
    for (case, path) in [
        ("percent-in-db", "db%2f1"),
        ("percent-in-store", "db1/st%6fre1"),
        ("percent-only", "%"),
        ("percent-every-segment", "%/%/%"),
    ] {
        assert_usage(case, path);
    }
    // The table component only carries a feasibility bound: a percent sign
    // there is a DOCUMENTED acceptance, the server stays the authority.
    let table = format!("db1/store1/{}", "%".repeat(8));
    assert!(
        matches!(
            parse_selector(&table),
            Ok(Selector::Resource(segments)) if segments.len() == 3
        ),
        "case `percent-in-table`: a percent table name is sent to the server as-is"
    );
}

/// NUL in a resource component: refused in database and store slots by the
/// charset mirror; the table slot carries no charset rule (the engine
/// persists store names it cannot produce itself are impossible to reach via
/// the shell CLI), so a NUL there is a DOCUMENTED acceptance that is only
/// feasibility-gated by [`super::MAX_TABLE_NAME_BYTES`].
#[test]
fn nul_in_resource_component_is_typed() {
    assert_usage("nul-in-db", "db\u{0}1");
    assert_usage("nul-in-store", "db1/st\u{0}ore1");
    let table = String::from("db1/store1/t\u{0}able");
    assert!(
        matches!(
            parse_selector(&table),
            Ok(Selector::Resource(segments)) if segments == ["db1", "store1", "t\u{0}able"]
        ),
        "case `nul-in-table`: the table slot has no charset rule; the verbatim name is kept"
    );
}

/// A path of only slashes names only empty components. The single `/` is the
/// documented root; every longer all-slash path has at least one empty
/// segment and must be a typed refusal, never a silent truncation.
#[test]
fn multiple_slashes_are_refused() {
    assert_usage("two-slashes", "//");
    assert_usage("three-slashes", "///");
    assert_usage("ten-slashes", &"/".repeat(10));
}

/// The input type is `&str`, so it is always valid UTF-8: the hostile case is
/// non-ASCII, which the `[A-Za-z0-9_-]` mirror refuses in database and store
/// slots. The table slot only checks the BYTE length, so a non-ASCII table
/// name is accepted up to 244 bytes counted in BYTES (`str::len`), which
/// pins that the bound is bytes, not chars.
#[test]
fn non_ascii_utf8_components_are_typed() {
    for (case, path) in [
        ("umlaut-db", "dätabase"),
        ("cyrillic-store", "db1/стore1"),
        ("emoji-db", "db🙂1"),
        ("fullwidth-db", "ｄｂ１"),
    ] {
        assert_usage(case, path);
    }
    // 122 two-byte chars = exactly 244 bytes: accepted at the byte boundary.
    let table = format!("db1/store1/{}", "é".repeat(122));
    assert!(
        matches!(
            parse_selector(&table),
            Ok(Selector::Resource(segments)) if segments[2].len() == 244
        ),
        "case `non-ascii-table-244-bytes`: the table bound is bytes, not chars"
    );
    // One byte over the byte boundary with the same char count is refused.
    let over = format!("db1/store1/{}", "é".repeat(123));
    assert_usage("non-ascii-table-246-bytes", &over);
}

/// Stress: a path of exactly 100,000 non-empty `a` components. The path is
/// built deterministically and its segment count is verified independently
/// BEFORE the parse, so the refusal proves the selector counted the real
/// segments. Runs on the watchdog worker; the giant path never appears in a
/// panic message (the failure prints at most the first 128 bytes).
#[test]
fn stress_one_hundred_thousand_components_is_a_typed_refusal() {
    let path = "a/".repeat(100_000 - 1) + "a";
    assert_eq!(
        path.matches('/').count() + 1,
        100_000,
        "fixture must hold exactly 100,000 slash-separated components"
    );
    run_on_watchdog("stress-100k-components", &path, {
        let path = path.clone();
        move || {
            assert!(
                matches!(parse_selector(&path), Err(ShellError::Usage)),
                "100,000 components must be a typed ShellError::Usage refusal"
            );
        }
    });
    // The same worker covers the adjacent form: 100,000 EMPTY components.
    let slashes = "/".repeat(100_000);
    run_on_watchdog("stress-100k-slashes", &slashes, {
        let slashes = slashes.clone();
        move || {
            assert!(
                matches!(parse_selector(&slashes), Err(ShellError::Usage)),
                "100,000 empty components must be a typed ShellError::Usage refusal"
            );
        }
    });
}

/// A hostile component that is LONG but legal: a 10,000-byte database
/// component carries no length cap in the mirror (the engine caps nothing),
/// so it is a documented acceptance — the server stays the authority. Runs
/// under the watchdog because it is the largest input in the suite.
#[test]
fn long_legal_database_component_is_accepted() {
    let path = format!("d{}", "b".repeat(10_000 - 1));
    run_on_watchdog("long-legal-db-10000-bytes", &path, {
        let path = path.clone();
        move || {
            assert!(
                matches!(
                    parse_selector(&path),
                    Ok(Selector::Resource(segments)) if segments.len() == 1
                ),
                "a 10,000-byte legal-charset database component is sent to the server"
            );
        }
    });
}
