//! The form of a refusal, and that it always fits.

use serde_json::{json, Value};
use shamir_query_named::server::parse_with_draft;
use shamir_query_named::Outcome;
use shamir_query_types::read::QueryResult;
use shamir_query_types::wire::preflight::encode_reply;
use shamir_query_types::wire::{CursorId, DbResponse, WireFaultCode};

use crate::engine::server::jack::identity::SessionRefusal;
use crate::engine::server::jack::reply::{cursor_of_page, not_applied, Refusal, MAX_REFUSAL_BYTES};
use crate::engine::server::jack::request::{confirm, Unconfirmed};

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
    let error = shamir_query_named::server::parse(br#"{"op": "nope"}"#).err();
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
        (SessionRefusal::KeyOpeningRateLimited, "server_busy", true),
        (SessionRefusal::SubnetRateLimited, "server_busy", true),
        (SessionRefusal::Unavailable, "internal", true),
    ] {
        let reply = read(Refusal::from(refusal));
        assert_eq!(reply["code"], code, "{refusal:?}");
        assert_eq!(reply["retryable"], retryable, "{refusal:?}");
        assert_eq!(reply["outcome"], "not_applied", "{refusal:?}");
        if refusal == SessionRefusal::KeyOpeningRateLimited {
            let message = reply["message"].as_str().expect("key refusal message");
            assert!(message.contains("2 openings per second"), "{reply}");
        }
        if refusal == SessionRefusal::SubnetRateLimited {
            let message = reply["message"].as_str().expect("subnet refusal message");
            assert!(message.contains("50 openings per second"), "{reply}");
            assert!(message.contains("wait a second"), "{reply}");
        }
    }
}

/// The field names are told by the same list as the request that brings them:
/// what passes by itself is worth a second try.
#[test]
fn a_refusal_of_new_field_names_says_whether_it_passes() {
    for (code, retryable) in [
        (WireFaultCode::SchemaMigrationInProgress, true),
        (WireFaultCode::ServerBusy, true),
        (WireFaultCode::SchemaMigrationInDoubt, false),
        (WireFaultCode::InternerQuotaExceeded, false),
        (WireFaultCode::Internal, false),
    ] {
        let reply = read(Refusal::unregistered(code));
        assert_eq!(reply["code"], code.label());
        assert_eq!(reply["retryable"], retryable, "{code:?}");
        assert_eq!(reply["outcome"], "not_applied", "{code:?}");
    }
}

/// The id stands at the start of every page the server writes, whatever its size.
#[test]
fn the_cursor_of_a_page_is_read_without_its_rows() {
    let page = |id| DbResponse::CursorPage {
        cursor_id: CursorId(id),
        page: Box::new(QueryResult::default()),
        has_more: true,
    };
    for id in [0, 1, 127, 128, 255, 256, 65_536, 1 << 32, u64::MAX] {
        let numeric = encode_reply(&page(id)).expect("encode");
        assert_eq!(cursor_of_page(&numeric), Some(id));
        assert_eq!(cursor_of_page(&numeric[..2]), None);
    }
    for other in [
        DbResponse::Pong,
        DbResponse::CursorClosed {
            cursor_id: CursorId(7),
        },
        DbResponse::TxRolledBack { tx_handle: 7 },
    ] {
        let numeric = encode_reply(&other).expect("encode");
        assert_eq!(cursor_of_page(&numeric), None, "{other:?}");
    }
    assert_eq!(cursor_of_page(b""), None);
}

/// A refusal from before the handler is certain, whatever its code can mean.
#[test]
fn a_refusal_from_before_the_handler_says_not_applied() {
    let named = br#"{
        "kind": "error",
        "code": "access_denied",
        "outcome": "unknown",
        "retryable": false,
        "fault": {"code": "access_denied", "repo": "main"}
    }"#;
    let reply: Value = serde_json::from_slice(&not_applied(named.to_vec())).expect("JSON");
    assert_eq!(
        reply,
        json!({
            "kind": "error",
            "code": "access_denied",
            "outcome": "not_applied",
            "retryable": false,
            "fault": {"code": "access_denied", "repo": "main"}
        })
    );
}

/// Named texts changed by bytes, through what the listener does with a request
/// before it has a dictionary: every refusal is bounded JSON that says nothing
/// ran, and nothing panics.
#[test]
fn changed_requests_are_refused_within_bounds_or_confirmed() {
    let seeds: [&[u8]; 3] = [
        br#"{"op": "ping"}"#,
        br#"{"op": "execute", "query_version": 5, "db": "app", "batch": {"id": 1,
            "queries": {"a": {"drop_table": "users", "hmac": "confirm"},
            "b": {"drop_table": "notes"}}}}"#,
        br#"{"op": "kick_sessions", "user": "bob", "hmac": "confirm"}"#,
    ];
    let bytes = b"{}[]\":,0x\\ \x80\xff$";
    let mut state = 0x2802_u64;
    let mut below = move |bound: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        usize::try_from(state % bound as u64).expect("below the bound")
    };
    for round in 0..3_000 {
        let mut text = seeds[round % seeds.len()].to_vec();
        for _ in 0..below(4) {
            let at = below(text.len());
            match below(3) {
                0 => text[at] = bytes[below(bytes.len())],
                1 => text.insert(at, bytes[below(bytes.len())]),
                _ => text.truncate(at.max(1)),
            }
        }
        match parse_with_draft(&text) {
            Err(error) => {
                let reply = read(Refusal::of_text(&error));
                assert_eq!(reply["outcome"], "not_applied");
            }
            Ok((named, mut draft)) => {
                if let Some(unconfirmed) = Unconfirmed::of(&named, &draft, true) {
                    let limit = 768 + below(4096);
                    let json = unconfirmed.refusal(limit).into_json(7);
                    assert!(json.len() <= limit.min(4096), "{} bytes", json.len());
                }
                if let Err(refusal) = confirm(&mut draft, &[7; 32]) {
                    read(refusal);
                }
            }
        }
        // Neither reads past bytes that are no reply.
        let _ = cursor_of_page(&text);
        let _ = not_applied(text);
    }
}
