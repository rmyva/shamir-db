#[path = "../token/views.rs"]
mod views;

use std::collections::BTreeMap;

use serde::de::IgnoredAny;
use shamir_client as core;
use shamir_query_types::batch::BatchOp;
use shamir_query_types::read::query_result::QueryResultValue;
use shamir_query_types::read::{FieldId, OpSlot, QueryRecord, QueryResult};
use shamir_query_types::subscription_wire::{
    SubscribeGrant, SubscriptionResultValue, UnsubscribeGrant,
};
use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_types::wire::{DbResponse, WireFault, WireFaultCode};
use shamir_query_types::write::DVal;
use shamir_query_types::TableRef;
use zeroize::Zeroizing;

// TMap reaches the test through the query-builder re-export: the response
// `results` map is a real `TMap<OpSlot, QueryResult>`, never hand-assembled
// bytes.
use core::builder::shamir_collections::TMap;

// Captured bytes of the RETIRED named grammar. They are refusal stimulus
// now (FK1 §A release rule): the typed FFI boundary admits the numeric
// grammar only — string batch ids, string op aliases and named error
// markers must all be refused, never sniffed or normalized.
const LEGACY_NAMED_BATCH_REQUEST: &[u8] = &[
    0x82, 0xa2, b'i', b'd', 0xa1, b'q', 0xa7, b'q', b'u', b'e', b'r', b'i', b'e', b's', 0x81, 0xa4,
    b'r', b'o', b'w', b's', 0x81, 0xa4, b'f', b'r', b'o', b'm', 0xa5, b'i', b't', b'e', b'm', b's',
];

const LEGACY_NAMED_BATCH_RESPONSE: &[u8] = &[
    0x84, 0xa2, b'i', b'd', 0xa1, b'q', 0xa7, b'r', b'e', b's', b'u', b'l', b't', b's', 0x81, 0xa4,
    b'r', b'o', b'w', b's', 0x81, 0xa7, b'r', b'e', b'c', b'o', b'r', b'd', b's', 0x91, 0x82, 0xa2,
    b'i', b'd', 0x29, 0xa5, b'l', b'a', b'b', b'e', b'l', 0xa6, b'l', b'e', b'g', b'a', b'c', b'y',
    0xae, b'e', b'x', b'e', b'c', b'u', b't', b'i', b'o', b'n', b'_', b'p', b'l', b'a', b'n', 0x91,
    0x91, 0xa4, b'r', b'o', b'w', b's', 0xd9, 0x11, b'e', b'x', b'e', b'c', b'u', b't', b'i', b'o',
    b'n', b'_', b't', b'i', b'm', b'e', b'_', b'u', b's', 0x07,
];

const CLIENT_RS: &str = include_str!("../client.rs");
const CV_MOD_RS: &str = include_str!("../connect_variants/mod.rs");
const CV_CONNECT_LOCAL_RS: &str = include_str!("../connect_variants/connect_local.rs");
const CV_CONNECT_PLAIN_RS: &str = include_str!("../connect_variants/connect_plain.rs");
const CV_CONNECT_WS_RS: &str = include_str!("../connect_variants/connect_ws.rs");
const CV_CONNECT_WS_BROWSER_RS: &str = include_str!("../connect_variants/connect_ws_browser.rs");
const CV_OPTIONS_MOD_RS: &str = include_str!("../connect_variants/options/mod.rs");
const CV_OPTIONS_LOCAL_RS: &str = include_str!("../connect_variants/options/local.rs");
const CV_OPTIONS_PLAIN_RS: &str = include_str!("../connect_variants/options/plain.rs");
const CV_OPTIONS_RESUME_RS: &str = include_str!("../connect_variants/options/resume.rs");
const CV_OPTIONS_BROWSER_RS: &str = include_str!("../connect_variants/options/browser.rs");
const CV_OPTIONS_RESUME_LOCAL_RS: &str =
    include_str!("../connect_variants/options/resume_local.rs");
const CV_RESUME_MOD_RS: &str = include_str!("../connect_variants/resume/mod.rs");
const CV_RESUME_SHARED_RS: &str = include_str!("../connect_variants/resume/shared.rs");
const CV_RESUME_TLS_RS: &str = include_str!("../connect_variants/resume/tls.rs");
const CV_RESUME_WS_RS: &str = include_str!("../connect_variants/resume/ws.rs");
const CV_RESUME_LOCAL_RS: &str = include_str!("../connect_variants/resume/local.rs");
const CV_RESUME_PLAIN_RS: &str = include_str!("../connect_variants/resume/plain.rs");
const CV_RESUME_WS_BROWSER_RS: &str = include_str!("../connect_variants/resume/ws_browser.rs");
const TOKEN_ADMIN_RS: &str = include_str!("../token/admin.rs");
const TOKEN_ENDPOINT_RS: &str = include_str!("../token/endpoint.rs");
const TOKEN_HTTP_CLIENT_RS: &str = include_str!("../token/http_client.rs");
const TOKEN_LOGIN_RS: &str = include_str!("../token/login.rs");
const TOKEN_MOD_RS: &str = include_str!("../token/mod.rs");
const TOKEN_VIEWS_RS: &str = include_str!("../token/views.rs");
const TOKEN_WS_RS: &str = include_str!("../token/ws.rs");

/// `true` if the bytes decode under the addon's strict numeric reader.
fn numeric_decode<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Result<T, String> {
    wire_decode::<T>(bytes).map_err(|error| error.to_string())
}

#[test]
fn captured_named_batch_fixture_is_refused_at_the_typed_ffi_boundary() {
    let request_refusal = numeric_decode::<core::BatchRequest>(LEGACY_NAMED_BATCH_REQUEST)
        .expect_err("string batch id / op aliases must not decode");
    assert!(
        !request_refusal.is_empty(),
        "the numeric reader reports a concrete refusal"
    );
    numeric_decode::<core::BatchResponse>(LEGACY_NAMED_BATCH_RESPONSE)
        .expect_err("string result aliases must not decode");
    // The retired named error marker (`{kind: "error", code, message}`) is
    // not a numeric reply root: member names are refused, never sniffed.
    let legacy_error_marker: &[u8] = &[
        0x83, 0xa4, 0x6b, 0x69, 0x6e, 0x64, 0xa5, 0x65, 0x72, 0x72, 0x6f, 0x72, 0xa4, 0x63, 0x6f,
        0x64, 0x65, 0xa1, 0x78, 0xa7, 0x6d, 0x65, 0x73, 0x73, 0x61, 0x67, 0x65, 0xa1, 0x79,
    ];
    numeric_decode::<DbResponse>(legacy_error_marker)
        .expect_err("named error fields must not decode on the numeric channel");
}

/// Numeric replacement for the retired normalization fixture: a request
/// built as the real client builds it (numeric batch id, declaration-order
/// op slots) round-trips through the addon's strict numeric reader and
/// re-encodes byte-identically. Counterexample caught: a boundary change
/// that reintroduces a named decode, drops the repo-qualified subscribe
/// source, or mangles the u64::MAX unsubscribe id.
#[test]
fn builder_id_subscription_batch_request_roundtrips_numeric_at_the_ffi_boundary() {
    let mut batch = core::builder::batch::Batch::new();
    batch.id(7);
    batch.subscribe(
        "sub",
        core::builder::batch::Subscribe::table(TableRef::with_repo("main", "items")).build(),
    );
    batch.unsubscribe("unsub", u64::MAX);
    let request = batch.build();
    assert_eq!(request.id, 7);
    assert_eq!(request.queries.len(), 2, "declaration-order op slots");
    assert_eq!(
        request.queries.get_index(0).map(|(slot, _)| *slot),
        Some(OpSlot(0))
    );
    assert_eq!(
        request.queries.get_index(1).map(|(slot, _)| *slot),
        Some(OpSlot(1))
    );

    let numeric = wire_encode(&request).expect("encode the numeric request");
    let decoded: core::BatchRequest = numeric_decode(&numeric).unwrap_or_else(|error| {
        panic!(
            "native FFI decode of the numeric subscription request failed ({error}); \
                 input hex: {}",
            hex_bounded(&numeric)
        )
    });
    assert_eq!(decoded.id, 7, "numeric batch id kept unsigned");
    assert!(decoded.queries.contains_key(&OpSlot(0)));
    assert!(decoded.queries.contains_key(&OpSlot(1)));
    match &decoded.queries[&OpSlot(0)].op {
        BatchOp::Subscribe(subscribe) => {
            assert_eq!(subscribe.subscribe.len(), 1, "one subscription source");
            assert_eq!(
                subscribe.subscribe[0].table,
                TableRef::with_repo("main", "items"),
                "repo-qualified source kept"
            );
        }
        other => panic!("slot 0 must carry a subscribe op, got {other:?}"),
    }
    match &decoded.queries[&OpSlot(1)].op {
        BatchOp::Unsubscribe(unsubscribe) => {
            assert_eq!(unsubscribe.unsubscribe, u64::MAX, "max id kept unsigned");
        }
        other => panic!("slot 1 must carry an unsubscribe op, got {other:?}"),
    }
    assert_eq!(
        wire_encode(&decoded).expect("re-encode the decoded request"),
        numeric,
        "numeric FFI normalization is idempotent"
    );
    // The named serialization of the same request is NOT accepted by the
    // numeric reader: no codec fallback at the boundary.
    let named = rmp_serde::to_vec_named(&request).expect("encode the named counterpart");
    numeric_decode::<core::BatchRequest>(&named)
        .expect_err("named encoding must not decode on the numeric channel");
}

/// Numeric output leg: the whole local batch response Buffer the addon hands
/// to JS is built as a real `BatchResponse` value — grant values in the typed
/// `QueryResultValue` slot keyed by op slots, one ordinary full-row record
/// keyed by field IDs — encoded with the strict numeric encoder the FFI uses,
/// decoded back through the same boundary, and checked against independently
/// written expected values. Counterexample caught: an FFI serializer that
/// puts a grant lookalike inside `records`, drops or renames a slot, or
/// emits a named-key map instead of numeric slots.
#[test]
fn id_slot_batch_response_is_the_local_ffi_buffer_twin() {
    let mut row = TMap::default();
    row.insert(FieldId::new(1).expect("field id 1"), DVal::Int(41));
    row.insert(
        FieldId::new(2).expect("field id 2"),
        DVal::String("legacy".to_owned()),
    );
    let ordinary_row = QueryRecord::Full(DVal::Map(row), None);

    let mut results = TMap::default();
    results.insert(
        OpSlot(0),
        QueryResult {
            records: Vec::new(),
            value: Some(QueryResultValue::Grant(SubscriptionResultValue::Subscribe(
                SubscribeGrant::granted(1, 7),
            ))),
            ..Default::default()
        },
    );
    results.insert(
        OpSlot(1),
        QueryResult {
            records: Vec::new(),
            value: Some(QueryResultValue::Grant(SubscriptionResultValue::Subscribe(
                SubscribeGrant::refused(1, WireFault::code(WireFaultCode::UnsupportedOperation)),
            ))),
            ..Default::default()
        },
    );
    results.insert(
        OpSlot(2),
        QueryResult {
            records: Vec::new(),
            value: Some(QueryResultValue::Grant(
                SubscriptionResultValue::Unsubscribe(UnsubscribeGrant::new(u64::MAX)),
            )),
            ..Default::default()
        },
    );
    results.insert(
        OpSlot(3),
        QueryResult {
            records: vec![ordinary_row],
            value: None,
            ..Default::default()
        },
    );
    let built = core::BatchResponse {
        id: 7,
        results,
        execution_plan: Vec::new(),
        edge_provenance: TMap::default(),
        execution_time_us: 0,
        transaction: None,
        interner_delta: TMap::default(),
    };

    // Result values carry no named serialization at all: the retired named
    // output channel is structurally impossible, not merely unpreferred.
    assert!(
        rmp_serde::to_vec_named(&built).is_err(),
        "result values refuse named encoding"
    );

    let input = wire_encode(&built).expect("encode the numeric response");
    assert_eq!(
        input[0], 0x87,
        "fixmap with all seven BatchResponse members"
    );
    assert_eq!(input[1], 0x00, "member 0 is the echoed numeric batch id");
    assert_eq!(input[2], 0x07);
    let mut decoded: core::BatchResponse = numeric_decode(&input).unwrap_or_else(|error| {
        panic!(
            "native FFI decode of the built grant response failed ({error}); input hex: {}",
            hex_bounded(&input)
        )
    });
    assert_eq!(
        wire_encode(&decoded).expect("re-encode the decoded response"),
        input,
        "decode-then-re-encode is the identity"
    );
    // Grant values resolve only under their request-directed kind: the raw
    // slot stays unresolved until the caller supplies the role (FK1 §14).
    for slot in [OpSlot(0), OpSlot(1), OpSlot(2)] {
        decoded
            .results
            .get_mut(&slot)
            .expect("slot present")
            .resolve_value(shamir_query_types::read::query_result::QueryResultValueKind::Grant)
            .expect("grant slot resolves as a grant");
    }
    for slot in [OpSlot(0), OpSlot(1), OpSlot(2)] {
        assert_eq!(
            decoded.results[&slot].records.len(),
            0,
            "slot {slot:?} must not fabricate records"
        );
    }
    assert_eq!(
        decoded.results[&OpSlot(3)].records.len(),
        1,
        "ordinary slot keeps its row"
    );
    let QueryRecord::Full(DVal::Map(fields), _) = &decoded.results[&OpSlot(3)].records[0] else {
        panic!("full row carries a DVal map")
    };
    assert_eq!(
        fields.get(&FieldId::new(1).expect("field id 1")),
        Some(&DVal::Int(41))
    );
    assert_eq!(
        fields.get(&FieldId::new(2).expect("field id 2")),
        Some(&DVal::String("legacy".to_owned()))
    );

    let QueryResultValue::Grant(SubscriptionResultValue::Subscribe(sub)) = decoded.results
        [&OpSlot(0)]
        .value
        .as_ref()
        .expect("granted value slot present")
    else {
        panic!("slot 0 carries a subscribe grant")
    };
    assert!(sub.subscription_grant);
    assert_eq!(sub.sources_count, 1);
    assert_eq!(sub.sub, Some(7));
    assert!(sub.error.is_none(), "granted slot carries no fault");

    let QueryResultValue::Grant(SubscriptionResultValue::Subscribe(capped)) = decoded.results
        [&OpSlot(1)]
        .value
        .as_ref()
        .expect("cap-refusal value slot present")
    else {
        panic!("slot 1 carries a subscribe grant")
    };
    assert_eq!(capped.sources_count, 1);
    assert_eq!(capped.sub, None, "cap refusal carries no id");
    assert_eq!(
        capped.error.as_ref().map(|fault| fault.code),
        Some(WireFaultCode::UnsupportedOperation),
        "refusal carries a typed fault, never prose"
    );

    let QueryResultValue::Grant(SubscriptionResultValue::Unsubscribe(echo)) = decoded.results
        [&OpSlot(2)]
        .value
        .as_ref()
        .expect("unsubscribe value slot present")
    else {
        panic!("slot 2 carries an unsubscribe grant")
    };
    assert!(echo.unsubscribe_grant);
    assert_eq!(echo.sub_id, u64::MAX, "max id stays the unsigned integer");

    // Exact numeric grant bytes inside the buffer: {0:true, 1:count, 2:sub}.
    let granted_twin = [0x83, 0x00, 0xc3, 0x01, 0x01, 0x02, 0x07];
    assert!(
        input
            .windows(granted_twin.len())
            .any(|window| window == granted_twin),
        "local buffer carries the numeric grant bytes"
    );
    assert!(
        !input
            .windows(9)
            .any(|window| window[0] == 0xcf && window[1..].iter().all(|&byte| byte == 0xff)),
        "max sub id must stay the shortest unsigned form, not a padded uint64 marker"
    );
    assert!(
        !input
            .windows(20)
            .any(|window| window == b"18446744073709551615".as_ref()),
        "max sub id must not appear as decimal text"
    );
}

/// The local DB-error marker Buffer the addon hands to JS is the typed
/// numeric fault record `{14: {0: code}}` — never named fields, never prose.
#[test]
fn db_error_marker_is_the_typed_numeric_fault_record() {
    let error = DbResponse::Error {
        fault: Box::new(WireFault::code(WireFaultCode::Validation)),
    };
    let bytes = wire_encode(&error).expect("encode numeric error marker");
    assert_eq!(
        bytes,
        [0x81, 0x0e, 0x81, 0x00, 0x06],
        "one-entry map {{Error variant 14: WireFault {{0: validation(6)}}}}"
    );
    let decoded: DbResponse = numeric_decode(&bytes).expect("decode the error marker");
    let DbResponse::Error { fault } = &decoded else {
        panic!("marker decodes as DbResponse::Error")
    };
    assert_eq!(fault.code, WireFaultCode::Validation);
    assert!(
        fault.repo.is_none() && fault.path.is_none(),
        "bare code fault"
    );
    // Former DB-message member 1 stays forbidden on the wire, even by hand.
    let with_prose: &[u8] = &[0x82, 0x00, 0x06, 0xa1, b'x'];
    numeric_decode::<WireFault>(with_prose)
        .expect_err("WireFault member 1 (former DB message) must be refused");
}

/// Bounded hex preview of decoder input, so a CI decode failure names its
/// bytes from the log alone.
fn hex_bounded(bytes: &[u8]) -> String {
    let mut hex: Vec<String> = bytes
        .iter()
        .take(96)
        .map(|byte| format!("{byte:02x}"))
        .collect();
    if bytes.len() > 96 {
        hex.push("...".to_owned());
    }
    hex.join(" ")
}

fn key_set(bytes: &[u8]) -> Vec<String> {
    let map: BTreeMap<String, IgnoredAny> =
        rmp_serde::from_slice(bytes).expect("view decodes as a string-keyed map");
    map.into_keys().collect()
}

fn sorted(keys: &[&str]) -> Vec<String> {
    let mut keys: Vec<String> = keys.iter().map(|key| (*key).to_owned()).collect();
    keys.sort();
    keys
}

#[test]
fn created_token_view_wire_shape_is_named_and_not_an_error_marker() {
    let _ = views::CreatedTokenView::from_created;
    let view = views::CreatedTokenView {
        id: "abc".to_owned(),
        token: Zeroizing::new("shk1.secret".to_owned()),
        label: "ci".to_owned(),
        owner: "admin".to_owned(),
        mode: core::ApiTokenMode::ReadWrite,
        channels: core::ApiTokenChannels::Both,
        databases: Some(vec!["prod".to_owned()]),
        created_at_ns: 1,
        expires_at_ns: 2,
    };
    let bytes = rmp_serde::to_vec_named(&view).expect("encode created token view");
    assert_eq!(
        key_set(&bytes),
        sorted(&[
            "id",
            "token",
            "label",
            "owner",
            "mode",
            "channels",
            "databases",
            "created_at_ns",
            "expires_at_ns",
        ])
    );
    assert_eq!(bytes[0], 0x89);
    assert_eq!(&bytes[1..4], [0xa2, b'i', b'd']);
    // Not the numeric DbResponse::Error marker (`81 0e …`).
    assert_ne!(&bytes[..2], [0x81, 0x0e]);
}

#[test]
fn login_view_wire_shape_has_binary_id_and_is_not_an_error_marker() {
    let _ = views::LoginView::from_outcome;
    let id: [u8; 16] = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16];
    let view = views::LoginView {
        token: Zeroizing::new("shk1.secret".to_owned()),
        id,
        owner: "admin".to_owned(),
        label: "http-login".to_owned(),
        mode: core::LoginMode::ReadOnly,
        channels: core::LoginChannels::Rest,
        databases: None,
        created_at_ns: 1,
        expires_at_ns: 2,
    };
    let bytes = rmp_serde::to_vec_named(&view).expect("encode login view");
    assert_eq!(
        key_set(&bytes),
        sorted(&[
            "token",
            "id",
            "owner",
            "label",
            "mode",
            "channels",
            "databases",
            "created_at_ns",
            "expires_at_ns",
        ])
    );
    assert_eq!(bytes[0], 0x89);
    assert_eq!(&bytes[1..7], [0xa5, b't', b'o', b'k', b'e', b'n']);
    assert!(bytes
        .windows(18)
        .any(|window| window[0] == 0xc4 && window[1] == 0x10 && window[2..] == id));
    // Not the numeric DbResponse::Error marker (`81 0e …`).
    assert_ne!(&bytes[..2], [0x81, 0x0e]);
}

fn derive_lines_with_debug(source: &str) -> Vec<&str> {
    source
        .lines()
        .filter(|line| line.contains("derive(") && line.contains("Debug"))
        .collect()
}

#[test]
fn option_and_view_sources_never_derive_debug() {
    for (name, source) in [
        ("client.rs", CLIENT_RS),
        ("connect_variants/mod.rs", CV_MOD_RS),
        ("connect_variants/connect_local.rs", CV_CONNECT_LOCAL_RS),
        ("connect_variants/connect_plain.rs", CV_CONNECT_PLAIN_RS),
        ("connect_variants/connect_ws.rs", CV_CONNECT_WS_RS),
        ("connect_variants/options/mod.rs", CV_OPTIONS_MOD_RS),
        ("connect_variants/options/local.rs", CV_OPTIONS_LOCAL_RS),
        ("connect_variants/options/plain.rs", CV_OPTIONS_PLAIN_RS),
        ("connect_variants/options/resume.rs", CV_OPTIONS_RESUME_RS),
        ("connect_variants/options/browser.rs", CV_OPTIONS_BROWSER_RS),
        (
            "connect_variants/options/resume_local.rs",
            CV_OPTIONS_RESUME_LOCAL_RS,
        ),
        (
            "connect_variants/connect_ws_browser.rs",
            CV_CONNECT_WS_BROWSER_RS,
        ),
        ("connect_variants/resume/mod.rs", CV_RESUME_MOD_RS),
        ("connect_variants/resume/shared.rs", CV_RESUME_SHARED_RS),
        ("connect_variants/resume/tls.rs", CV_RESUME_TLS_RS),
        ("connect_variants/resume/ws.rs", CV_RESUME_WS_RS),
        ("connect_variants/resume/local.rs", CV_RESUME_LOCAL_RS),
        ("connect_variants/resume/plain.rs", CV_RESUME_PLAIN_RS),
        (
            "connect_variants/resume/ws_browser.rs",
            CV_RESUME_WS_BROWSER_RS,
        ),
        ("token/admin.rs", TOKEN_ADMIN_RS),
        ("token/endpoint.rs", TOKEN_ENDPOINT_RS),
        ("token/http_client.rs", TOKEN_HTTP_CLIENT_RS),
        ("token/login.rs", TOKEN_LOGIN_RS),
        ("token/mod.rs", TOKEN_MOD_RS),
        ("token/views.rs", TOKEN_VIEWS_RS),
        ("token/ws.rs", TOKEN_WS_RS),
    ] {
        assert!(
            derive_lines_with_debug(source).is_empty(),
            "{name} derives Debug"
        );
    }
}

#[test]
fn secret_bearing_sources_protect_their_secrets() {
    for (name, source) in [
        ("token/http_client.rs", TOKEN_HTTP_CLIENT_RS),
        ("token/ws.rs", TOKEN_WS_RS),
        ("token/login.rs", TOKEN_LOGIN_RS),
        ("connect_variants/connect_local.rs", CV_CONNECT_LOCAL_RS),
        ("connect_variants/connect_plain.rs", CV_CONNECT_PLAIN_RS),
        ("connect_variants/resume/shared.rs", CV_RESUME_SHARED_RS),
        (
            "connect_variants/connect_ws_browser.rs",
            CV_CONNECT_WS_BROWSER_RS,
        ),
        ("connect_variants/resume/local.rs", CV_RESUME_LOCAL_RS),
        ("connect_variants/resume/plain.rs", CV_RESUME_PLAIN_RS),
        (
            "connect_variants/resume/ws_browser.rs",
            CV_RESUME_WS_BROWSER_RS,
        ),
    ] {
        assert!(source.contains("secrets::protect"), "{name} lacks protect");
    }
}
