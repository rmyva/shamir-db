//! Dispatch fixture: in-memory database, real session, numeric request
//! encoder, and strict-decode helpers for the native handler entrance.

use std::sync::Arc;
use std::time::Duration;

use shamir_connect::common::types::{BindingMode, TransportKind};
use shamir_connect::server::conn_services::ConnectionServices;
use shamir_connect::server::dispatch::RequestHandler;
use shamir_connect::server::session::{Session, SessionPermissions};
use shamir_db::ShamirDb;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::query::Query;
use shamir_query_types::filter::FilterValue;
use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_types::wire::preflight::{decode_db_response, BodyCodec};
use shamir_query_types::wire::{DbRequest, DbResponse};

use crate::db_handler::ShamirDbHandler;
use crate::version::CURRENT_QUERY_LANG_VERSION;

/// Two-second watchdog for async dispatch cases.
pub(crate) const DISPATCH_BOUND: Duration = Duration::from_secs(2);

/// Nesting depth the encoder builds for the nesting-bomb case.
pub(crate) const NESTING_DEPTH: usize = 10_000;

/// Real session with read/write permission (the fixture producer).
pub(crate) fn session() -> Session {
    Session::new(
        [0xAB; 16],
        String::from("alice"),
        SessionPermissions::new(false, false, vec![String::from("read_write")]),
        TransportKind::Tcp,
        BindingMode::TlsExporter,
        [0; 32],
        0,
    )
}

/// The crate's numeric request encoder for a valid Execute.
pub(crate) fn execute_request() -> Vec<u8> {
    let mut b = Batch::new();
    b.id(1);
    b.query("all", Query::from("items").build().expect("query"));
    let req = DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: String::from("prod"),
        batch: b.build(),
    };
    wire_encode(&req).expect("encode valid request")
}

/// Handler over a fresh in-memory database plus its shared handle.
pub(crate) async fn fixture() -> (Arc<ShamirDbHandler>, Session) {
    let db = ShamirDb::init_memory().await.expect("init memory database");
    (Arc::new(ShamirDbHandler::new(Arc::new(db))), session())
}

/// Runs one dispatch under the two-second watchdog; a timeout is a typed
/// test failure, never a refusal.
pub(crate) async fn dispatch(
    handler: &ShamirDbHandler,
    session: &Session,
    case: &str,
    req: &[u8],
) -> DbResponse {
    let started = std::time::Instant::now();
    let dispatched = tokio::time::timeout(
        DISPATCH_BOUND,
        handler.handle(session, req, &ConnectionServices::without_push(0)),
    )
    .await;
    match dispatched {
            Ok(Ok(bytes)) => {
                let (response, codec) = decode_db_response(&bytes)
                    .expect("numeric handler response must decode as DbResponse");
                assert_eq!(codec, BodyCodec::Numeric, "native entrance is numeric-only");
                response
            }
        Ok(Err(error)) => panic!(
            "case {case}: dispatch transport error: {error}; hex {}",
            hex_head(req)
        ),
        Err(_) => panic!(
            "case {case}: dispatch exceeded 2s after {}ms (watchdog only fires at await points); hex {}",
            started.elapsed().as_millis(),
            hex_head(req)
        ),
    }
}

/// Builds a real accepted numeric `DbRequest::Execute` whose WHERE filter carries
/// `depth`-deep `FilterValue::Array` nesting with a `Null` leaf — a nested
/// request field the production deserializer visits (it decodes
/// `ReadQuery.where` inside the batch), not a root-level array it can
/// refuse on type alone. Built entirely from the crate's typed producers.
pub(crate) fn deep_execute_request(depth: usize) -> Vec<u8> {
    let mut value = FilterValue::Null;
    for _ in 0..depth {
        value = FilterValue::Array(vec![value]);
    }
    // The dispatch target database does not exist, so the field id never
    // reaches a real dictionary: a local fixture dictionary is enough.
    let mut dict = shamir_query_builder::dict::LocalFieldDictionary::new();
    dict.touch(
        "a",
        shamir_query_types::read::FieldId::new(1).expect("field id"),
    )
    .expect("dictionary touch");
    let mut b = Batch::new();
    b.id(1);
    b.try_query(
        "all",
        Query::from("items")
            .with_scope(std::rc::Rc::new(dict))
            .where_eq("a", value),
    )
    .expect("query");
    let req = DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: String::from("prod"),
        batch: b.build(),
    };
    wire_encode(&req).expect("encode deep request")
}

/// Deep request bytes WITHOUT building a deep Rust value: a real
/// producer-encoded depth-1 request is spliced with raw repeated
/// fixarray(1) markers around the producer's own null leaf, so no
/// recursive `FilterValue` is constructed, cloned, serialized or
/// dropped beyond depth 1 and the bytes grow iteratively.
pub(crate) fn deep_execute_request_spliced(depth: usize) -> Vec<u8> {
    splice_nested_value(deep_execute_request(1), depth)
}

/// Numeric-codec equivalent of [`deep_execute_request_spliced`], using the
/// same query-builder-produced request before encoding its numeric wire form.
pub(crate) fn deep_execute_request_spliced_numeric(depth: usize) -> Vec<u8> {
    let request = wire_decode::<DbRequest>(&deep_execute_request(1))
        .expect("decode builder-produced request");
    let shallow = wire_encode(&request).expect("encode numeric builder request");
    splice_numeric_nested_value(shallow, depth)
}

/// Numeric filter values nest as `{6: [..]}` (two containers per array
/// level) and end in `0` (Null, no container) or `{1: true}` (one
/// container). `extra` is the number of containers added over the bare Null
/// leaf, so any physical depth is reachable.
fn splice_numeric_nested_value(shallow: Vec<u8>, extra: usize) -> Vec<u8> {
    let needle = [0x81_u8, 0x06_u8, 0x91_u8, 0x00_u8]; // {Array: [Null]}
    let hits: Vec<usize> = shallow
        .windows(4)
        .enumerate()
        .filter(|(_, w)| *w == needle)
        .map(|(at, _)| at)
        .collect();
    assert_eq!(
        hits.len(),
        1,
        "numeric depth-1 producer request must contain exactly one array+null filter value"
    );
    let at = hits[0];
    let mut out = Vec::with_capacity(shallow.len() + 3 * (extra / 2) + 3);
    out.extend_from_slice(&shallow[..at]);
    for _ in 0..extra / 2 {
        out.extend_from_slice(&[0x81, 0x06, 0x91]);
    }
    if extra % 2 == 1 {
        out.extend_from_slice(&[0x81, 0x01, 0xc3]); // {Bool: true} leaf
    } else {
        out.push(0x00); // Null leaf
    }
    out.extend_from_slice(&shallow[at + 4..]);
    out
}

fn splice_nested_value(shallow: Vec<u8>, depth: usize) -> Vec<u8> {
    let needle = [0x81_u8, 0x06_u8, 0x91_u8, 0x00_u8]; // {Array: [Null]}
    let hits: Vec<usize> = shallow
        .windows(needle.len())
        .enumerate()
        .filter(|(_, window)| *window == needle)
        .map(|(at, _)| at)
        .collect();
    assert_eq!(
        hits.len(),
        1,
        "depth-1 producer request must contain exactly one array+null filter value"
    );
    let at = hits[0];
    let mut out = Vec::with_capacity(shallow.len() + (depth.saturating_sub(1)) * 3);
    out.extend_from_slice(&shallow[..at]);
    for _ in 1..depth {
        out.extend_from_slice(&[0x81, 0x06, 0x91]);
    }
    out.push(0x00);
    out.extend_from_slice(&shallow[at + needle.len()..]);
    out
}

/// Hex-encodes at most the first 128 bytes for failure messages.
pub(crate) fn hex_head(input: &[u8]) -> String {
    let end = input.len().min(128);
    let mut out = String::new();
    for byte in &input[..end] {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}
