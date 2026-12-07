//! Hostile request-status reply decoder tests for `map_reply` and
//! `map_login_failure`. `decode_db_error` is private to
//! `client/transport/token/status.rs:90`, so it is NOT called directly here —
//! its behavior is exercised through `map_reply` on 400/403 statuses; direct
//! private-function coverage is inaccessible from this module.
//!
//! Watchdog: every case runs on a worker thread bounded by a 2 s channel
//! wait. A `std::thread` CANNOT be preempted or terminated — a timed-out
//! synchronous CPU loop keeps running on its abandoned worker; the watchdog
//! only stops *reporting*, not the work. Every decoder call below (including
//! `map_login_failure`) is executed inside `watched`, and watchdog timeouts
//! report the case name and the input hex capped at 128 bytes.

use std::fmt::Write;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use bytes::Bytes;
use shamir_query_types::wire::DbResponse;

use crate::client::transport::token::{map_login_failure, map_reply, TokenReply};
use crate::error::ClientError;

fn reply(status: u16, body: Vec<u8>) -> TokenReply {
    TokenReply {
        status,
        content_type_msgpack: true,
        has_content_encoding: false,
        retry_after: None,
        body: Bytes::from(body),
    }
}

fn hex(bytes: &[u8]) -> String {
    let mut text = String::new();
    for byte in bytes.iter().take(128) {
        let _ = write!(text, "{byte:02x}");
    }
    if bytes.len() > 128 {
        text.push_str("...");
    }
    text
}

/// Runs `check` on a worker thread bounded by a 2 s watchdog. On expiry the
/// worker is abandoned (not killed): synchronous code cannot be preempted.
fn watched<T: Send + 'static>(
    case: &str,
    input: &[u8],
    check: impl FnOnce() -> T + Send + 'static,
) -> T {
    let owned = input.to_vec();
    let name = case.to_owned();
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let _ = tx.send(check());
    });
    match rx.recv_timeout(Duration::from_secs(2)) {
        Ok(value) => value,
        Err(err) => panic!("watchdog case={name} err={err} input={}", hex(&owned)),
    }
}

fn assert_http(case: &str, input: &[u8], outcome: ClientError, status: u16, code: Option<&str>) {
    match outcome {
        ClientError::Http {
            status: s, code: c, ..
        } => {
            assert_eq!(s, status, "case={case} input={}", hex(input));
            assert_eq!(c.as_deref(), code, "case={case} input={}", hex(input));
        }
        other => panic!("case={case} input={} outcome={other}", hex(input)),
    }
}

fn assert_db(case: &str, input: &[u8], outcome: ClientError, code: &str, message: &str) {
    match outcome {
        ClientError::Db {
            code: c,
            message: m,
        } => {
            assert_eq!(c, code, "case={case} input={}", hex(input));
            assert_eq!(m, message, "case={case} input={}", hex(input));
        }
        other => panic!("case={case} input={} outcome={other}", hex(input)),
    }
}

/// Same-crate producer seeds (the seeded body families used by every case).
fn db_error_seed() -> Vec<u8> {
    rmp_serde::to_vec_named(&DbResponse::Error {
        code: "bad_request".to_owned(),
        message: "invalid request".to_owned(),
    })
    .unwrap()
}

fn pong_seed() -> Vec<u8> {
    rmp_serde::to_vec_named(&DbResponse::Pong).unwrap()
}

fn login_error_seed(error: &str) -> Vec<u8> {
    rmp_serde::to_vec_named(&LoginErrorBody { error }).unwrap()
}

#[derive(serde::Serialize)]
struct LoginErrorBody<'a> {
    error: &'a str,
}

/// Reads the MessagePack map header (fixmap/map16/map32) and returns
/// (entry_count, offset_after_header).
fn map_header(body: &[u8]) -> Option<(usize, usize)> {
    match body.first()? {
        0x80..=0x8f => Some(((*body.first()? & 0x0f) as usize, 1)),
        0xde => Some((u16::from_be_bytes([body[1], body[2]]) as usize, 3)),
        0xdf => Some((
            u32::from_be_bytes([body[1], body[2], body[3], body[4]]) as usize,
            5,
        )),
        _ => None,
    }
}

/// Reads a MessagePack str marker at `pos` and returns (byte_len, header_end).
fn str_header(body: &[u8], pos: usize) -> Option<(usize, usize)> {
    let marker = *body.get(pos)?;
    match marker {
        0xa0..=0xbf => Some(((marker & 0x1f) as usize, pos + 1)),
        0xd9 => Some((*body.get(pos + 1)? as usize, pos + 2)),
        0xda => Some((
            u16::from_be_bytes([*body.get(pos + 1)?, *body.get(pos + 2)?]) as usize,
            pos + 3,
        )),
        0xdb => Some((
            u32::from_be_bytes([
                *body.get(pos + 1)?,
                *body.get(pos + 2)?,
                *body.get(pos + 3)?,
                *body.get(pos + 4)?,
            ]) as usize,
            pos + 5,
        )),
        _ => None,
    }
}

/// Skips one arbitrary MessagePack value starting at `pos`, returning the
/// offset just past it. Covers the value shapes the producer DTOs emit
/// (nil, bool, ints, str, bin, arrays, maps) plus a panic-free `None` for
/// anything else.
fn skip_value(body: &[u8], pos: usize) -> Option<usize> {
    if pos >= body.len() {
        return None;
    }
    let marker = body[pos];
    let past_header = |n: usize| -> Option<usize> { Some(pos + n) };
    match marker {
        0xa0..=0xbf | 0xd9 | 0xda | 0xdb => {
            let (_, end) = str_header(body, pos)?;
            Some(end + str_header(body, pos)?.0)
        }
        0xc4..=0xc6 => {
            let len = match marker {
                0xc4 => body[pos + 1] as usize,
                0xc5 => u16::from_be_bytes([body[pos + 1], body[pos + 2]]) as usize,
                _ => {
                    u32::from_be_bytes([body[pos + 1], body[pos + 2], body[pos + 3], body[pos + 4]])
                        as usize
                }
            };
            let header_len = match marker {
                0xc4 => 2,
                0xc5 => 3,
                _ => 5,
            };
            past_header(header_len + len)
        }
        0xc0 | 0xc2 | 0xc3 => past_header(1),
        0x00..=0x7f | 0xe0..=0xff | 0xcc | 0xcd | 0xce | 0xcf | 0xd0 | 0xd1 | 0xd2 | 0xd3 => {
            past_header(match marker {
                0xcc => 2,
                0xcd => 3,
                0xce => 5,
                0xcf => 9,
                0xd0 => 2,
                0xd1 => 3,
                0xd2 => 5,
                0xd3 => 9,
                _ => 1,
            })
        }
        0x91..=0x9f => {
            let mut cursor = pos + 1;
            for _ in 0..(marker & 0x0f) {
                cursor = skip_value(body, cursor)?;
            }
            Some(cursor)
        }
        0xdc => {
            let count = u16::from_be_bytes([body[pos + 1], body[pos + 2]]) as usize;
            let mut cursor = pos + 3;
            for _ in 0..count {
                cursor = skip_value(body, cursor)?;
            }
            Some(cursor)
        }
        0x80..=0x8f | 0xde => {
            let (count, mut cursor) = map_header(&body[pos..])?;
            cursor += pos;
            for _ in 0..count {
                cursor = skip_value(body, cursor)?;
                cursor = skip_value(body, cursor)?;
            }
            Some(cursor)
        }
        _ => None,
    }
}

/// Rebuilds the named string field of a producer-encoded MessagePack map,
/// keeping the declared string length identical but filling the payload with
/// invalid UTF-8 bytes. The body stays a structurally valid map whose field
/// value is a well-formed (length-accurate) MessagePack string holding
/// non-UTF-8 data — so the decoder must hit string decoding, not framing.
fn corrupt_named_str_field(body: &[u8], field: &str) -> Option<Vec<u8>> {
    let (count, mut cursor) = map_header(body)?;
    for _ in 0..count {
        let (key_len, key_payload) = str_header(body, cursor)?;
        let key = body.get(key_payload..key_payload + key_len)?;
        let value_pos = key_payload + key_len;
        let (val_len, val_payload) = str_header(body, value_pos)?;
        let value_end = val_payload + val_len;
        if key == field.as_bytes() {
            let mut out = body[..value_pos].to_vec();
            // Same-length string header as the parsed marker family.
            match body[value_pos] {
                0xa0..=0xbf => out.push(0xa0 | val_len as u8),
                0xd9 => out.extend_from_slice(&[0xd9, val_len as u8]),
                0xda => out.extend_from_slice(&[0xda, (val_len >> 8) as u8, val_len as u8]),
                0xdb => out.extend_from_slice(&[
                    0xdb,
                    (val_len >> 24) as u8,
                    (val_len >> 16) as u8,
                    (val_len >> 8) as u8,
                    val_len as u8,
                ]),
                _ => return None,
            }
            // Non-UTF-8 filler with the exact declared length.
            for slot in 0..val_len {
                out.push(if slot % 2 == 0 { 0xff } else { 0xfe });
            }
            out.extend_from_slice(&body[value_end..]);
            return Some(out);
        }
        cursor = skip_value(body, value_pos)?;
    }
    None
}

#[test]
fn map_reply_controls_and_refusals() {
    let pong = pong_seed();
    let control_body = pong.clone();
    let control = watched("map-reply/control", &pong, move || {
        map_reply(reply(200, control_body))
    });
    assert!(matches!(control, Ok(DbResponse::Pong)));

    for end in 0..pong.len() {
        let input = pong[..end].to_vec();
        let hexed = hex(&input);
        let closure_body = input.clone();
        let result = watched(&format!("map-reply/prefix/{end}"), &input, move || {
            map_reply(reply(200, closure_body))
        });
        assert!(
            matches!(result, Err(ClientError::Decode(_))),
            "case=map-reply/prefix/{end} offset={end} byte=NA input={}",
            hexed
        );
    }

    // Nesting bomb: 10,000 nested one-element arrays around nil in a 200 body.
    let mut bomb = vec![0x91u8; 10_000];
    bomb.push(0xc0);
    let bomb_body = bomb.clone();
    let bomb_reply = reply(200, bomb_body);
    let result = watched("map-reply/nesting-bomb", &bomb, move || {
        map_reply(bomb_reply)
    });
    assert!(
        matches!(result, Err(ClientError::Decode(_))),
        "case=map-reply/nesting-bomb input={}",
        hex(&bomb)
    );
}

#[test]
fn error_status_bodies_map_precisely_via_map_reply() {
    let seed = db_error_seed();

    // Control: typed Db error with code and message preserved.
    let control_body = seed.clone();
    let outcome = watched("db-error/control", &seed, move || {
        map_reply(reply(400, control_body)).unwrap_err()
    });
    assert_db(
        "db-error/control",
        &seed,
        outcome,
        "bad_request",
        "invalid request",
    );

    // Truncated producer seeds: decode fails, plain Http fallback, no code.
    for end in 0..seed.len() {
        let input = seed[..end].to_vec();
        let closure_body = input.clone();
        let outcome = watched(&format!("db-error/prefix/{end}"), &input, move || {
            map_reply(reply(400, closure_body)).unwrap_err()
        });
        assert_http(
            &format!("db-error/prefix/{end}"),
            &input,
            outcome,
            400,
            None,
        );
    }

    // Over-long code (>64 chars): still a typed Db variant, code preserved.
    let long_code = "a".repeat(65);
    let over_long = rmp_serde::to_vec_named(&DbResponse::Error {
        code: long_code.clone(),
        message: "invalid request".to_owned(),
    })
    .unwrap();
    let over_long_body = over_long.clone();
    let over_long_reply = reply(400, over_long_body);
    let outcome = watched("db-error/long-code", &over_long, move || {
        map_reply(over_long_reply).unwrap_err()
    });
    assert_db(
        "db-error/long-code",
        &over_long,
        outcome,
        &long_code,
        "invalid request",
    );

    // Invalid UTF-8 in the `message` field of the typed producer DTO body:
    // framing stays valid, plain Http fallback, no panic.
    let invalid = corrupt_named_str_field(&db_error_seed(), "message").unwrap();
    let invalid_body = invalid.clone();
    let invalid_reply = reply(400, invalid_body);
    let outcome = watched("db-error/invalid-utf8", &invalid, move || {
        map_reply(invalid_reply).unwrap_err()
    });
    assert_http("db-error/invalid-utf8", &invalid, outcome, 400, None);

    // Wrong value type in the error body: plain Http fallback.
    let wrong_type = pong_seed();
    let wrong_type_body = wrong_type.clone();
    let wrong_type_reply = reply(400, wrong_type_body);
    let outcome = watched("db-error/wrong-type", &wrong_type, move || {
        map_reply(wrong_type_reply).unwrap_err()
    });
    assert_http("db-error/wrong-type", &wrong_type, outcome, 400, None);

    // Nesting bomb in a 400 body: falls back to plain Http, never panics.
    let mut bomb = vec![0x91u8; 10_000];
    bomb.push(0xc0);
    let bomb_body = bomb.clone();
    let bomb_reply = reply(400, bomb_body);
    let outcome = watched("db-error/nesting-bomb", &bomb, move || {
        map_reply(bomb_reply).unwrap_err()
    });
    assert_http("db-error/nesting-bomb", &bomb, outcome, 400, None);
}

#[test]
fn login_failure_bodies_map_precisely_via_map_login_failure() {
    // Control: producer-encoded `error` key carries a valid code.
    let control = login_error_seed("unauthorized");
    let control_body = control.clone();
    let control_reply = reply(401, control_body);
    let outcome = watched("login-error/control", &control, move || {
        map_login_failure(&control_reply)
    });
    assert_http(
        "login-error/control",
        &control,
        outcome,
        401,
        Some("unauthorized"),
    );

    // Truncated producer seed: code lost, plain Http, status preserved.
    for end in 0..control.len() {
        let input = control[..end].to_vec();
        let closure_body = input.clone();
        let outcome = watched(&format!("login-error/prefix/{end}"), &input, move || {
            map_login_failure(&reply(401, closure_body))
        });
        assert_http(
            &format!("login-error/prefix/{end}"),
            &input,
            outcome,
            401,
            None,
        );
    }

    // Over-long code: parsed but rejected by the code pattern, Http code None.
    let long = login_error_seed(&"a".repeat(65));
    let long_body = long.clone();
    let outcome = watched("login-error/long-code", &long, move || {
        map_login_failure(&reply(400, long_body))
    });
    assert_http("login-error/long-code", &long, outcome, 400, None);

    // Invalid UTF-8 in the `error` field of the typed producer DTO body:
    // framing stays valid, plain Http fallback, no panic.
    let invalid = corrupt_named_str_field(&login_error_seed("unauthorized"), "error").unwrap();
    let invalid_body = invalid.clone();
    let outcome = watched("login-error/invalid-utf8", &invalid, move || {
        map_login_failure(&reply(400, invalid_body))
    });
    assert_http("login-error/invalid-utf8", &invalid, outcome, 400, None);

    // Wrong body type (Pong): decode fails, plain Http fallback.
    let wrong_type = pong_seed();
    let wrong_type_body = wrong_type.clone();
    let outcome = watched("login-error/wrong-type", &wrong_type, move || {
        map_login_failure(&reply(400, wrong_type_body))
    });
    assert_http("login-error/wrong-type", &wrong_type, outcome, 400, None);

    // Nesting bomb: decode fails, plain Http fallback, never panics.
    let mut bomb = vec![0x91u8; 10_000];
    bomb.push(0xc0);
    let bomb_body = bomb.clone();
    let outcome = watched("login-error/nesting-bomb", &bomb, move || {
        map_login_failure(&reply(400, bomb_body))
    });
    assert_http("login-error/nesting-bomb", &bomb, outcome, 400, None);

    // Truncated Pong body at 429 keeps retry-after semantics via Http.
    let pong = pong_seed();
    let truncated = pong[..pong.len() / 2].to_vec();
    let mut limited = reply(429, truncated.clone());
    limited.retry_after = Some(Duration::from_secs(7));
    let truncated_hexed = hex(&truncated);
    let outcome = watched("login-error/retry-after", &truncated, move || {
        map_login_failure(&limited)
    });
    match outcome {
        ClientError::Http {
            status,
            retry_after,
            ..
        } => {
            assert_eq!(
                status, 429,
                "case=login-error/retry-after input={truncated_hexed}"
            );
            assert_eq!(retry_after, Some(Duration::from_secs(7)));
        }
        other => panic!("case=login-error/retry-after outcome={other:?}"),
    }
}
