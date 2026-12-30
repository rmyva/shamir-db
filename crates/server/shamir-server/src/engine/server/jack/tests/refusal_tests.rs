//! The form of a refusal, and that it always fits.

use serde_json::{json, Value};
use shamir_query_types::batch::{BatchResponse, TransactionAbortReason, TransactionInfo};
use shamir_query_types::wire::preflight::encode_reply;
use shamir_query_types::wire::{DbResponse, WireFault, WireFaultCode};

use crate::engine::server::jack::identity::SessionRefusal;
use crate::engine::server::jack::reply::{outcome_of_reply, Outcome, Refusal, MAX_REFUSAL_BYTES};

fn read(refusal: Refusal) -> Value {
    let json = refusal.into_json(7);
    assert!(json.len() <= MAX_REFUSAL_BYTES, "{} bytes", json.len());
    serde_json::from_slice(&json).expect("JSON")
}

#[test]
fn a_refusal_has_the_form_of_the_servers_own_and_says_what_happened() {
    let reply = read(Refusal::not_run(WireFaultCode::Validation, "too much"));
    assert_eq!(
        reply,
        json!({
            "kind": "error",
            "code": "validation",
            "message": "too much",
            "outcome": "not_applied",
            "retryable": false,
            "request_id": 7,
            "fault": {"code": "validation"}
        })
    );

    let reply = read(Refusal::not_now(WireFaultCode::ServerBusy, "wait"));
    assert_eq!(
        (&reply["outcome"], &reply["retryable"]),
        (&json!("not_applied"), &json!(true))
    );

    for (outcome, word) in [
        (Outcome::Applied, "applied"),
        (Outcome::Unknown, "unknown"),
        (Outcome::NotApplied, "not_applied"),
    ] {
        let refusal = Refusal::not_shown(WireFaultCode::ResultTooLarge, "large", outcome);
        assert!(refusal.has_run());
        let reply = read(refusal);
        assert_eq!(
            (&reply["outcome"], &reply["retryable"]),
            (&json!(word), &json!(false))
        );
    }
}

/// Text of the caller comes back in a message: it is cut between two
/// characters, and replaced when its escapes make it too long.
#[test]
fn a_long_message_never_breaks_the_limit() {
    let reply = read(Refusal::not_run(
        WireFaultCode::InvalidRequest,
        "ж".repeat(4096),
    ));
    let message = reply["message"].as_str().expect("a message");
    assert!(message.len() > 400 && message.chars().all(|c| c == 'ж'));

    let reply = read(Refusal::not_run(
        WireFaultCode::InvalidRequest,
        "\u{1}".repeat(4096),
    ));
    let message = reply["message"].as_str().expect("a message");
    assert!(message.contains("too long"), "{message}");
    assert_eq!(reply["outcome"], "not_applied");
}

#[test]
fn a_refused_text_is_told_with_its_place() {
    let error = shamir_query_named::parse(br#"{"op": "nope"}"#).err();
    let error = error.expect("no such request");
    let reply = read(Refusal::of_text(&error));
    assert_eq!(reply["code"], "invalid_request");
    assert!(
        reply["message"]
            .as_str()
            .expect("a message")
            .contains("$.op"),
        "{reply}"
    );
}

/// Every session refusal is before the request; only waiting helps with some.
#[test]
fn session_refusals_say_whether_waiting_helps() {
    for (refusal, code, retryable) in [
        (SessionRefusal::NotAdmitted, "access_denied", false),
        (SessionRefusal::SessionLimit, "server_busy", true),
        (SessionRefusal::TooManyRequests, "server_busy", true),
        (SessionRefusal::RateLimited, "server_busy", true),
        (SessionRefusal::Unavailable, "internal", true),
    ] {
        let reply = read(Refusal::from(refusal));
        assert_eq!(reply["code"], code, "{refusal:?}");
        assert_eq!(reply["retryable"], retryable, "{refusal:?}");
        assert_eq!(reply["outcome"], "not_applied", "{refusal:?}");
    }
}

/// What a reply that cannot be shown says about its request.
#[test]
fn the_outcome_is_read_from_the_numeric_reply() {
    let batch = |transaction| DbResponse::Batch {
        response: BatchResponse::default().with_transaction(transaction),
    };
    let committed = TransactionInfo::committed(1, 2, 3, true);
    let aborted = TransactionInfo::aborted_reason(1, TransactionAbortReason::DictionaryMismatch);
    let doubtful = TransactionInfo::indeterminate(1, 2, 3);
    for (reply, outcome) in [
        (DbResponse::Pong, Outcome::Applied),
        (batch(None), Outcome::Applied),
        (batch(Some(committed)), Outcome::Applied),
        (batch(Some(aborted.clone())), Outcome::NotApplied),
        (batch(Some(doubtful.clone())), Outcome::Unknown),
        (
            DbResponse::TxCommitted {
                transaction: aborted,
            },
            Outcome::NotApplied,
        ),
        (
            DbResponse::TxCommitted {
                transaction: doubtful,
            },
            Outcome::Unknown,
        ),
        // The operations before the one that failed may have been written.
        (
            DbResponse::Error {
                fault: Box::new(WireFault::code(WireFaultCode::Internal)),
            },
            Outcome::Unknown,
        ),
    ] {
        let numeric = encode_reply(&reply).expect("encode");
        assert_eq!(outcome_of_reply(&numeric), outcome, "{reply:?}");
    }
    assert_eq!(outcome_of_reply(b"no reply"), Outcome::Unknown);
}
