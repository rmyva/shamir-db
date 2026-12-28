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

const CLIENT_BASE_RS: &str = include_str!("../client/base.rs");
const CLIENT_OPS_RS: &str = include_str!("../client/ops.rs");
const CLIENT_PUSH_RS: &str = include_str!("../client/push.rs");
const CLIENT_REQUESTS_RS: &str = include_str!("../client/requests.rs");
const CLIENT_RESUME_RS: &str = include_str!("../client/resume.rs");
const CV_PROOF_CREDENTIAL_RS: &str = include_str!("../connect_variants/proof/credential.rs");
const CV_MOD_RS: &str = include_str!("../connect_variants/mod.rs");
const CV_CONNECT_LOCAL_RS: &str = include_str!("../connect_variants/connect_local.rs");
const CV_CONNECT_PLAIN_RS: &str = include_str!("../connect_variants/connect_plain.rs");
const CV_CONNECT_HOSTED_RS: &str = include_str!("../connect_variants/connect_hosted.rs");
const CV_CONNECT_WS_BROWSER_RS: &str = include_str!("../connect_variants/connect_ws_browser.rs");
const CV_OPTIONS_MOD_RS: &str = include_str!("../connect_variants/options/mod.rs");
const CV_OPTIONS_LOCAL_RS: &str = include_str!("../connect_variants/options/local.rs");
const CV_OPTIONS_PLAIN_RS: &str = include_str!("../connect_variants/options/plain.rs");
const CV_OPTIONS_BROWSER_RS: &str = include_str!("../connect_variants/options/browser.rs");
const CV_OPTIONS_KEY_RS: &str = include_str!("../connect_variants/options/key.rs");
const CV_OPTIONS_RECONNECT_RS: &str = include_str!("../connect_variants/options/reconnect.rs");
const CV_PROOF_MOD_RS: &str = include_str!("../connect_variants/proof/mod.rs");
const CV_PROOF_KEY_RS: &str = include_str!("../connect_variants/proof/key.rs");
const CV_PROOF_KEY_LOCAL_RS: &str = include_str!("../connect_variants/proof/key_local.rs");
const CV_PROOF_RECONNECT_RS: &str = include_str!("../connect_variants/proof/reconnect.rs");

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
    // `BatchRequest` serializes numerically through ANY msgpack serializer:
    // a named surface no longer exists, while a legacy string-keyed frame
    // stays refused at the boundary (no codec fallback).
    assert_eq!(
        rmp_serde::to_vec_named(&request).expect("BatchRequest serializes numerically"),
        numeric,
        "the only msgpack encoding of the request is the numeric wire bytes"
    );
    numeric_decode::<core::BatchRequest>(LEGACY_NAMED_BATCH_REQUEST)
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
        QueryResult::default()
            .with_records(Vec::new())
            .set_value(Some(QueryResultValue::Grant(
                SubscriptionResultValue::Subscribe(SubscribeGrant::granted(1, 7)),
            ))),
    );
    results.insert(
        OpSlot(1),
        QueryResult::default()
            .with_records(Vec::new())
            .set_value(Some(QueryResultValue::Grant(
                SubscriptionResultValue::Subscribe(SubscribeGrant::refused(
                    1,
                    WireFault::code(WireFaultCode::UnsupportedOperation),
                )),
            ))),
    );
    results.insert(
        OpSlot(2),
        QueryResult::default()
            .with_records(Vec::new())
            .set_value(Some(QueryResultValue::Grant(
                SubscriptionResultValue::Unsubscribe(UnsubscribeGrant::new(u64::MAX)),
            ))),
    );
    results.insert(
        OpSlot(3),
        QueryResult::default()
            .with_records(vec![ordinary_row])
            .set_value(None),
    );
    let built = core::BatchResponse::default()
        .with_id(7)
        .with_results(results)
        .with_execution_plan(Vec::new())
        .with_edge_provenance(TMap::default())
        .with_execution_time_us(0)
        .with_transaction(None)
        .with_interner_delta(TMap::default());

    // Result values no longer consult a wire-mode flag: outside the numeric
    // wire encoder `to_vec_named` succeeds (nested QueryResult fields are
    // string-keyed), while the hand-written top-level BatchResponse map —
    // including its member-0 numeric id key — is identical in both encodings.
    let named =
        rmp_serde::to_vec_named(&built).expect("BatchResponse serializes outside wire mode");

    let input = wire_encode(&built).expect("encode the numeric response");
    assert_eq!(
        &named[..3],
        &input[..3],
        "top-level numeric member header (map header + member-0 id key) is identical"
    );
    assert_eq!(
        input[0], 0x84,
        "fixmap with the four emitted BatchResponse members (3 edge_provenance \
         omitted while empty, 5 transaction omitted, 6 interner_delta tombstoned)"
    );
    assert_eq!(input[1], 0x00, "member 0 is the echoed numeric batch id");
    assert_eq!(input[2], 0x07);
    let mut decoded: core::BatchResponse = numeric_decode(&input).unwrap_or_else(|error| {
        panic!(
            "native FFI decode of the built grant response failed ({error}); input hex: {}",
            hex_bounded(&input)
        )
    });
    // Grant values resolve only under their request-directed kind: the raw
    // slot stays unresolved until the caller supplies the role (FK1 §14),
    // and serialization refuses an unresolved value — resolve before the
    // identity re-encode.
    for slot in [OpSlot(0), OpSlot(1), OpSlot(2)] {
        decoded
            .results
            .get_mut(&slot)
            .expect("slot present")
            .resolve_value(shamir_query_types::read::query_result::QueryResultValueKind::Grant)
            .expect("grant slot resolves as a grant");
    }
    assert_eq!(
        wire_encode(&decoded).expect("re-encode the decoded response"),
        input,
        "decode-then-re-encode is the identity"
    );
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
    // Exact numeric unsubscribe-grant bytes inside the buffer: the value
    // wrapper {10: {0:true, 1:sub_id}} with sub_id = u64::MAX in its
    // SHORTEST MessagePack form (uint64 marker 0xcf + eight 0xff bytes).
    let unsubscribe_twin = [
        0x0a, 0x82, 0x00, 0xc3, 0x01, 0xcf, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    ];
    assert!(
        input
            .windows(unsubscribe_twin.len())
            .any(|window| window == unsubscribe_twin),
        "local buffer carries the exact numeric unsubscribe-grant bytes with \
         the max id in its shortest unsigned form"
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

fn derive_lines_with_debug(source: &str) -> Vec<&str> {
    source
        .lines()
        .filter(|line| line.contains("derive(") && line.contains("Debug"))
        .collect()
}

#[test]
fn option_and_view_sources_never_derive_debug() {
    for (name, source) in [
        ("client/base.rs", CLIENT_BASE_RS),
        ("client/ops.rs", CLIENT_OPS_RS),
        ("client/push.rs", CLIENT_PUSH_RS),
        ("client/requests.rs", CLIENT_REQUESTS_RS),
        ("client/resume.rs", CLIENT_RESUME_RS),
        ("connect_variants/mod.rs", CV_MOD_RS),
        ("connect_variants/connect_local.rs", CV_CONNECT_LOCAL_RS),
        ("connect_variants/connect_plain.rs", CV_CONNECT_PLAIN_RS),
        ("connect_variants/connect_hosted.rs", CV_CONNECT_HOSTED_RS),
        ("connect_variants/options/mod.rs", CV_OPTIONS_MOD_RS),
        ("connect_variants/options/local.rs", CV_OPTIONS_LOCAL_RS),
        ("connect_variants/options/plain.rs", CV_OPTIONS_PLAIN_RS),
        ("connect_variants/options/browser.rs", CV_OPTIONS_BROWSER_RS),
        ("connect_variants/options/key.rs", CV_OPTIONS_KEY_RS),
        (
            "connect_variants/options/reconnect.rs",
            CV_OPTIONS_RECONNECT_RS,
        ),
        (
            "connect_variants/connect_ws_browser.rs",
            CV_CONNECT_WS_BROWSER_RS,
        ),
        ("connect_variants/proof/mod.rs", CV_PROOF_MOD_RS),
        (
            "connect_variants/proof/credential.rs",
            CV_PROOF_CREDENTIAL_RS,
        ),
        ("connect_variants/proof/key.rs", CV_PROOF_KEY_RS),
        ("connect_variants/proof/key_local.rs", CV_PROOF_KEY_LOCAL_RS),
        ("connect_variants/proof/reconnect.rs", CV_PROOF_RECONNECT_RS),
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
        ("connect_variants/connect_local.rs", CV_CONNECT_LOCAL_RS),
        ("connect_variants/connect_plain.rs", CV_CONNECT_PLAIN_RS),
        (
            "connect_variants/connect_ws_browser.rs",
            CV_CONNECT_WS_BROWSER_RS,
        ),
        ("connect_variants/proof/key.rs", CV_PROOF_KEY_RS),
        ("connect_variants/proof/key_local.rs", CV_PROOF_KEY_LOCAL_RS),
    ] {
        assert!(source.contains("secrets::protect"), "{name} lacks protect");
    }
}
