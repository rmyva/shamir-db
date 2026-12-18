//! Strict shared request/reply body boundary tests.

use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use shamir_query_types::wire::codec::wire_encode;
use shamir_query_types::wire::preflight::raw_cursor::{RawCursorError, MAX_RAW_WIRE_DEPTH};
use shamir_query_types::wire::preflight::{decode_db_request, BodyCodec};
use shamir_query_types::wire::{DbRequest, DbResponse};

use crate::builder::batch::Batch;
use crate::builder::Query;
use crate::client::decode_db_response;
use crate::{ClientError, CURRENT_QUERY_LANG_VERSION};

const CHILD_SENTINEL: &str = "SHAMIR_REPLY_DEPTH_CHILD";
const CHILD_CODEC: &str = "SHAMIR_REPLY_DEPTH_CODEC";

fn deep_record(depth: usize) -> DbResponse {
    // Numeric rows refuse generic `Direct` payloads on the wire; the depth
    // fixture uses a tag-24 scalar row whose nested `DVal` arrays provide
    // the same nesting shape under both codecs.
    let value = (0..depth).fold(shamir_query_types::write::DVal::Null, |value, _| {
        shamir_query_types::write::DVal::Array(vec![value])
    });
    DbResponse::Record {
        record: shamir_query_types::read::QueryRecord::Result(value, None),
    }
}

fn expect_decode_refusal(result: Result<(DbResponse, BodyCodec), ClientError>) {
    match result {
        Err(ClientError::Decode(_)) => {}
        other => panic!("expected typed ClientError::Decode refusal, got {other:?}"),
    }
}

fn expect_depth_refusal(result: Result<(DbResponse, BodyCodec), ClientError>) {
    match result {
        Err(ClientError::Decode(error)) => assert!(
            error
                .to_string()
                .contains("messagepack container nesting exceeds raw wire depth bound"),
            "expected typed depth refusal, got {error}"
        ),
        other => panic!("expected typed depth refusal, got {other:?}"),
    }
}

#[test]
fn reply_depth_child_entrypoint() {
    if std::env::var_os(CHILD_SENTINEL).is_none() {
        return;
    }
    let codec = match std::env::var(CHILD_CODEC).as_deref() {
        Ok("named") => BodyCodec::Named,
        Ok("numeric") => BodyCodec::Numeric,
        other => panic!("unexpected child codec: {other:?}"),
    };
    let body = extreme_reply_fixture(codec);
    assert!(matches!(
        shamir_query_types::wire::preflight::decode_db_response(&body),
        Err(shamir_query_types::wire::preflight::ReplyDecodeError::Raw(
            RawCursorError::DepthExceeded
        ))
    ));
    expect_depth_refusal(decode_db_response(&body));
    println!("reply-depth-child-complete:{codec:?}");
}

fn extreme_reply_fixture(codec: BodyCodec) -> Vec<u8> {
    let response = DbResponse::Record {
        record: shamir_query_types::read::QueryRecord::Result(
            shamir_query_types::write::DVal::Null,
            None,
        ),
    };
    let mut body = match codec {
        BodyCodec::Named => rmp_serde::to_vec_named(&response).expect("named shallow reply"),
        BodyCodec::Numeric => wire_encode(&response).expect("numeric shallow reply"),
    };
    assert_eq!(body.pop(), Some(0xc0), "shallow reply ends with nil");
    body.extend(std::iter::repeat_n(0x91, 100_000));
    body.push(0xc0);
    body
}

fn spawn_depth_child(codec: BodyCodec) -> (std::process::ExitStatus, String) {
    let executable = std::env::current_exe().expect("current test executable");
    let codec_name = match codec {
        BodyCodec::Named => "named",
        BodyCodec::Numeric => "numeric",
    };
    let child = Command::new(executable)
        .args([
            "--exact",
            "tests::auth::strict_reply_tests::reply_depth_child_entrypoint",
            "--nocapture",
        ])
        .env(CHILD_SENTINEL, "1")
        .env(CHILD_CODEC, codec_name)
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
    // Only the numeric codec exists on the wire now (§14 removed the named
    // surface), so the depth ceiling is pinned on the numeric fixture.
    let codec = BodyCodec::Numeric;
    let (status, output) = spawn_depth_child(codec);
    assert!(
        status.success(),
        "child failed for {codec:?}: {status:?}\n{output}"
    );
    let marker = format!("reply-depth-child-complete:{codec:?}");
    assert!(
        output.contains(&marker),
        "child marker missing for {codec:?}: {output}"
    );
}

#[test]
fn reply_consumption_depth_and_kind_refusals_are_typed() {
    let mut named_trailing = rmp_serde::to_vec_named(&DbResponse::Pong).expect("named Pong");
    named_trailing.push(0xff);
    expect_decode_refusal(decode_db_response(&named_trailing));

    let mut numeric_trailing = wire_encode(&DbResponse::Pong).expect("numeric Pong");
    numeric_trailing.push(0xff);
    expect_decode_refusal(decode_db_response(&numeric_trailing));

    // The named depth arms are gone with the named surface (§14): the
    // depth ceiling is pinned on the numeric frames only.
    let limit = MAX_RAW_WIRE_DEPTH;
    let numeric_ok = wire_encode(&deep_record(limit - 2)).expect("numeric depth limit");
    let (numeric, codec) = decode_db_response(&numeric_ok).expect("numeric depth limit passes");
    assert!(matches!(numeric, DbResponse::Record { .. }));
    assert_eq!(codec, BodyCodec::Numeric);
    let numeric_over = wire_encode(&deep_record(limit - 1)).expect("numeric depth 257");
    expect_depth_refusal(decode_db_response(&numeric_over));

    let numeric_kind = [0x81, 0xa4, b'k', b'i', b'n', b'd', 0x00];
    let error = match decode_db_response(&numeric_kind) {
        Err(ClientError::Decode(error)) => error,
        other => panic!("expected typed kind refusal, got {other:?}"),
    };
    assert!(error.to_string().contains("kind` tag must be a string"));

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

    // The named request surface is removed (§14): a named frame carrying a
    // BatchOp must be refused by the shared preflight.
    let named = rmp_serde::to_vec_named(&request).expect("named request body");
    match decode_db_request(&named) {
        Err(_) => {}
        other => panic!("named builder request must be refused, got {other:?}"),
    }

    let numeric = wire_encode(&request).expect("numeric request body");
    let decoded = decode_db_request(&numeric).expect("builder numeric request passes");
    assert_eq!(decoded.codec, BodyCodec::Numeric);
}
