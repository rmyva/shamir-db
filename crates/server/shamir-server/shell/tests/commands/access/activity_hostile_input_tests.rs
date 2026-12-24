//! Hostile-input tests for the argument grammars of the rights mutations and
//! the activity cancel command, Group C: `parse_mode`
//! (`shell/commands/rights/mutate.rs`) and `parse_exec_id`
//! (`shell/commands/views/activity.rs`). Both parsers are PRIVATE, so every case is
//! driven through the real public-to-crate validation paths
//! `AccessCommand::validate` (a valid one-component selector is resolved
//! first, so a refusal here is the mode grammar's verdict) and
//! `ActivityCommand::validate`; nothing is widened and no parser is called
//! directly.
//!
//! The accepted numeric VALUE is not observable through `validate` (it
//! discards the parsed `u16`/`u64`); acceptance itself is the asserted
//! outcome, and the digit-boundary refusals pin the exact grammar.
//!
//! Everything runs on a watchdog worker (32 MiB stack, 2 second receive
//! timeout) and asserts the TYPED result; a CPU loop that never awaits cannot
//! be preempted or killed by this thread watchdog.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use super::ActivityCommand;
use crate::shell::commands::access::AccessCommand;
use crate::shell::output::ShellError;

/// Watchdog: run `case` on a 32 MiB stack thread, fail with the case name and
/// at most the first 128 input bytes as hex if it exceeds 30 seconds or
/// panics. A CPU loop that never awaits cannot be preempted by this.
fn run_on_watchdog(case: &'static str, input: &str, body: impl FnOnce() + Send + 'static) {
    let (tx, rx) = mpsc::channel();
    let worker = thread::Builder::new()
        .name(format!("grammar-watchdog:{case}"))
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

/// `chmod db1 <mode>` through `AccessCommand::validate`. The selector `db1`
/// is valid, so any refusal is the MODE grammar's own typed verdict.
fn validate_chmod_mode(mode: String) -> Result<(), ShellError> {
    AccessCommand::Chmod {
        path: String::from("db1"),
        mode,
    }
    .validate()
}

/// `activity cancel <request>` through `ActivityCommand::validate`.
fn validate_cancel_id(request: String) -> Result<(), ShellError> {
    ActivityCommand::Cancel {
        request,
        yes: false,
    }
    .validate()
}

/// The chmod MODE grammar: one to four ASCII octal digits, value at most
/// `0o7777`. Every hostile byte shape — empty, five digits, the `0o` prefix,
/// a sign, whitespace, a non-ASCII digit — is the typed `InvalidMode`
/// refusal, never a panic and never a partial acceptance.
#[test]
fn parse_mode_hostile_shapes_are_invalid_mode() {
    let cases: [(&'static str, &'static str); 8] = [
        ("empty", ""),
        ("five-octal-digits", "10000"),
        ("0o-prefix", "0o777"),
        ("plus-sign", "+777"),
        ("minus-sign", "-7"),
        ("leading-space", " 777"),
        ("trailing-space", "777 "),
        ("non-ascii-digit", "\u{667}"),
    ];
    for (case, mode) in cases {
        run_on_watchdog(case, mode, move || {
            let outcome = validate_chmod_mode(String::from(mode));
            assert!(
                matches!(outcome, Err(ShellError::InvalidMode)),
                "case `{case}`: input prefix hex {} must be a typed ShellError::InvalidMode refusal",
                hex_prefix(mode)
            );
        });
    }
}

/// The accepted side of the MODE grammar: `0`, the maximum `7777`, three
/// digits, and leading zeros (`u16::from_str_radix` accepts them). Each must
/// be an `Ok`, deterministically, on the watchdog worker.
#[test]
fn parse_mode_accepted_values_are_ok() {
    let cases: [(&'static str, &'static str); 4] = [
        ("zero", "0"),
        ("max-7777", "7777"),
        ("three-digits", "777"),
        ("leading-zeros", "0077"),
    ];
    for (case, mode) in cases {
        run_on_watchdog(case, mode, move || {
            let outcome = validate_chmod_mode(String::from(mode));
            assert!(
                outcome.is_ok(),
                "case `{case}`: input prefix hex {} must be accepted by the mode grammar",
                hex_prefix(mode)
            );
        });
    }
}

/// The `activity cancel` request id grammar: ASCII decimal digits only, at
/// most 20 digits, inside the `u64` range. Empty, sign, whitespace, a
/// non-ASCII digit, 21 digits, and `u64::MAX + 1` are each the typed `Usage`
/// refusal.
#[test]
fn parse_exec_id_hostile_shapes_are_usage() {
    let long21 = "1".repeat(21);
    let overflow = "18446744073709551616";
    let cases: [(&'static str, String); 8] = [
        ("empty", String::new()),
        ("plus-sign", String::from("+1")),
        ("minus-sign", String::from("-1")),
        ("leading-space", String::from(" 1")),
        ("trailing-space", String::from("1 ")),
        ("non-ascii-digit", String::from("\u{663}\u{664}")),
        ("twenty-one-digits", long21),
        ("u64-overflow", String::from(overflow)),
    ];
    for (case, id) in cases {
        run_on_watchdog(case, &id, {
            let id = id.clone();
            move || {
                let outcome = validate_cancel_id(id.clone());
                assert!(
                    matches!(outcome, Err(ShellError::Usage)),
                    "case `{case}`: input prefix hex {} must be a typed ShellError::Usage refusal",
                    hex_prefix(&id)
                );
            }
        });
    }
}

/// The accepted side of the request id grammar: `0`, the exact `u64`
/// boundary `18446744073709551615`, and leading zeros within the 20 digit
/// cap (`str::parse::<u64>` accepts them). Each must be an `Ok`.
#[test]
fn parse_exec_id_accepted_values_are_ok() {
    let cases: [(&'static str, String); 3] = [
        ("zero", String::from("0")),
        ("u64-max", String::from("18446744073709551615")),
        ("leading-zeros", String::from("00000000000000000007")),
    ];
    for (case, id) in cases {
        run_on_watchdog(case, &id, {
            let id = id.clone();
            move || {
                let outcome = validate_cancel_id(id.clone());
                assert!(
                    outcome.is_ok(),
                    "case `{case}`: input prefix hex {} must be accepted by the request id grammar",
                    hex_prefix(&id)
                );
            }
        });
    }
}
