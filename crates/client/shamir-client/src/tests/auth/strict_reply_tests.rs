//! Strict shared request/reply body boundary tests.

use std::collections::BTreeMap;
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use shamir_collections::TMap;
use shamir_query_types::batch::BatchResponse;
use shamir_query_types::read::query_result::QueryResultValue;
use shamir_query_types::read::{OpSlot, QueryResult};
use shamir_query_types::wire::codec::wire_encode;
use shamir_query_types::wire::preflight::decode_db_request;
use shamir_query_types::wire::preflight::raw_cursor::{RawCursorError, MAX_RAW_WIRE_DEPTH};
use shamir_query_types::wire::{DbRequest, DbResponse};
use shamir_query_types::write::DVal;

use crate::builder::batch::Batch;
use crate::builder::Query;
use crate::client::decode_db_response;
use crate::{ClientError, CURRENT_QUERY_LANG_VERSION};

const CHILD_SENTINEL: &str = "SHAMIR_REPLY_DEPTH_CHILD";
const CHILD_DONE: &str = "reply-depth-child-complete";

/// Numeric depth-bound reply: one batch result whose `value` is `levels`
/// nested `QueryResultValue::Loop` layers above a leaf `Call` `DVal`
/// carrying `leaf_arrays` nested arrays. Every `QueryResult` map also
/// carries an empty `records` array sibling; the exact bound is asserted
/// at the call site.
fn deep_loop_reply(levels: usize, leaf_arrays: usize) -> DbResponse {
    let mut value = QueryResultValue::Call(
        (0..leaf_arrays).fold(DVal::Null, |value, _| DVal::Array(vec![value])),
    );
    for _ in 0..levels {
        let mut slots = BTreeMap::new();
        slots.insert(
            OpSlot(0),
            QueryResult {
                value: Some(value),
                ..Default::default()
            },
        );
        value = QueryResultValue::Loop(vec![slots]);
    }
    let mut results: TMap<OpSlot, QueryResult> = TMap::default();
    results.insert(
        OpSlot(0),
        QueryResult {
            value: Some(value),
            ..Default::default()
        },
    );
    DbResponse::Batch {
        response: BatchResponse {
            id: 1,
            results,
            execution_plan: Vec::new(),
            edge_provenance: TMap::default(),
            execution_time_us: 0,
            transaction: None,
            interner_delta: TMap::default(),
        },
    }
}

fn expect_decode_refusal(result: Result<DbResponse, ClientError>) {
    match result {
        Err(ClientError::Decode(_)) => {}
        other => panic!("expected typed ClientError::Decode refusal, got {other:?}"),
    }
}

fn expect_depth_refusal(result: Result<DbResponse, ClientError>) {
    let expected = format!(
        "strict decode refused: messagepack nesting exceeds the depth bound ({MAX_RAW_WIRE_DEPTH})"
    );
    match result {
        Err(ClientError::Decode(error)) => {
            assert_eq!(error.to_string(), expected, "expected typed depth refusal")
        }
        other => panic!("expected typed depth refusal, got {other:?}"),
    }
}

#[test]
fn reply_depth_child_entrypoint() {
    if std::env::var_os(CHILD_SENTINEL).is_none() {
        return;
    }
    let body = extreme_reply_fixture();
    assert!(matches!(
        shamir_query_types::wire::preflight::decode_db_response(&body),
        Err(shamir_query_types::wire::preflight::ReplyDecodeError::Raw(
            RawCursorError::DepthExceeded
        ))
    ));
    expect_depth_refusal(decode_db_response(&body));
    println!("{CHILD_DONE}");
}

fn extreme_reply_fixture() -> Vec<u8> {
    let response = DbResponse::Record {
        record: shamir_query_types::read::QueryRecord::Result(
            shamir_query_types::write::DVal::Null,
            None,
        ),
    };
    let mut body = wire_encode(&response).expect("numeric shallow reply");
    assert_eq!(body.pop(), Some(0xc0), "shallow reply ends with nil");
    body.extend(std::iter::repeat_n(0x91, 100_000));
    body.push(0xc0);
    body
}

fn spawn_depth_child() -> (std::process::ExitStatus, String) {
    let executable = std::env::current_exe().expect("current test executable");
    let child = Command::new(executable)
        .args([
            "--exact",
            "tests::auth::strict_reply_tests::reply_depth_child_entrypoint",
            "--nocapture",
        ])
        .env(CHILD_SENTINEL, "1")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn reply-depth child");
    wait_child(child)
}

fn wait_child(mut child: Child) -> (std::process::ExitStatus, String) {
    let started = Instant::now();
    loop {
        if child
            .try_wait()
            .expect("wait for reply-depth child")
            .is_some()
        {
            let output = child.wait_with_output().expect("collect child output");
            let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
            text.push_str(&String::from_utf8_lossy(&output.stderr));
            return (output.status, text);
        }
        if started.elapsed() > Duration::from_secs(30) {
            let _ = child.kill();
            let _ = child.wait();
            panic!("reply-depth child exceeded its 30-second lifetime");
        }
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn reply_depth_100000_is_refused_in_child_process() {
    let (status, output) = spawn_depth_child();
    assert!(status.success(), "child failed: {status:?}\n{output}");
    assert!(
        output.contains(CHILD_DONE),
        "child marker missing: {output}"
    );
}

#[test]
fn reply_consumption_depth_and_kind_refusals_are_typed() {
    // {"kind": "pong"} with a trailing byte.
    let named_trailing = [
        0x81, 0xa4, b'k', b'i', b'n', b'd', 0xa4, b'p', b'o', b'n', b'g', 0xff,
    ];
    expect_decode_refusal(decode_db_response(&named_trailing));

    let mut numeric_trailing = wire_encode(&DbResponse::Pong).expect("numeric Pong");
    numeric_trailing.push(0xff);
    expect_decode_refusal(decode_db_response(&numeric_trailing));

    // The named depth arms are gone with the named surface (§14): the
    // depth ceiling is pinned on the numeric frames only. The exact
    // nesting is calibrated by MEASURING the encoded depth (see
    // `leaf_arrays_for_depth` in shamir-query-types' strict_body_tests),
    // never by formula: DVal itself refuses nesting beyond 64 levels, so
    // the depth must come from the loop envelope, not from one deep DVal.
    const LEAF_ARRAYS: usize = 2;
    let limit = MAX_RAW_WIRE_DEPTH;

    /// Deepest container nesting of an encoded fixture, counted from the
    /// body root (scalar = 0, root container = 1). Decodes via `rmpv`, so
    /// the measurement is independent of the production depth walker.
    fn measured_depth(bytes: &[u8]) -> usize {
        fn depth(value: &rmpv::Value) -> usize {
            match value {
                rmpv::Value::Array(items) => 1 + items.iter().map(depth).max().unwrap_or(0),
                rmpv::Value::Map(entries) => {
                    1 + entries
                        .iter()
                        .map(|(key, val)| depth(key).max(depth(val)))
                        .max()
                        .unwrap_or(0)
                }
                _ => 0,
            }
        }
        let decoded =
            rmpv::decode::read_value(&mut &bytes[..]).expect("fixture must decode as msgpack");
        depth(&decoded)
    }

    // Start one loop layer below the formula estimate so the measured
    // depth is at or under the bound, then fill the remainder with leaf
    // arrays (each contributes exactly one container).
    let mut levels = (limit.saturating_sub(5 + LEAF_ARRAYS)) / 3 + 1;
    loop {
        let bytes = wire_encode(&deep_loop_reply(levels, 1)).expect("numeric depth probe");
        if measured_depth(&bytes) + (LEAF_ARRAYS - 1) <= limit {
            break;
        }
        levels -= 1;
    }

    // Smallest leaf-array count whose encoded reply nests exactly at the
    // bound (measured on the produced bytes, never derived by formula).
    let ok_leaf_arrays = (LEAF_ARRAYS..=LEAF_ARRAYS + 64)
        .find(|&leaf_arrays| {
            let bytes = wire_encode(&deep_loop_reply(levels, leaf_arrays)).expect("numeric reply");
            measured_depth(&bytes) == limit
        })
        .expect("a leaf-array count reaches the depth bound");
    let numeric_ok =
        wire_encode(&deep_loop_reply(levels, ok_leaf_arrays)).expect("numeric depth limit");
    assert_eq!(
        measured_depth(&numeric_ok),
        limit,
        "fixture must encode exactly at the depth bound"
    );
    let numeric = decode_db_response(&numeric_ok).expect("numeric depth limit passes");
    assert!(matches!(numeric, DbResponse::Batch { .. }));
    let numeric_over =
        wire_encode(&deep_loop_reply(levels, ok_leaf_arrays + 1)).expect("numeric depth 257");
    assert_eq!(
        measured_depth(&numeric_over),
        limit + 1,
        "over-bound fixture must exceed the depth bound by one"
    );
    expect_depth_refusal(decode_db_response(&numeric_over));

    let numeric_kind = [0x81, 0xa4, b'k', b'i', b'n', b'd', 0x00];
    let error = match decode_db_response(&numeric_kind) {
        Err(ClientError::Decode(error)) => error,
        other => panic!("expected typed kind refusal, got {other:?}"),
    };
    assert_eq!(
        error.to_string(),
        "strict decode refused: the reply is keyed by text, not by numeric field ids"
    );

    assert!(matches!(
        shamir_query_types::wire::preflight::decode_db_response(&[0x81, 0x63, 0xc0]),
        Err(shamir_query_types::wire::preflight::ReplyDecodeError::NumericDecode(_))
    ));
}

#[test]
fn realistic_builder_request_bodies_pass_shared_preflight() {
    let mut batch = Batch::new();
    batch.query("items", Query::from("items").unwrap_build());
    let request = DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: "main".to_string(),
        batch: batch.build(),
    };

    // {"op": "execute"}: the numeric-only preflight refuses any text-keyed root.
    let named = [
        0x81, 0xa2, b'o', b'p', 0xa7, b'e', b'x', b'e', b'c', b'u', b't', b'e',
    ];
    assert!(
        decode_db_request(&named).is_err(),
        "a named-root request frame must be refused by the numeric-only preflight"
    );

    let numeric = wire_encode(&request).expect("numeric request body");
    decode_db_request(&numeric).expect("builder numeric request passes");
}
