//! The PUBLIC decode path (`decode_db_response_checked` — the function
//! both receive paths call) over the §2 wire-oracle ack frames: every
//! CHECKED grant is projected into the named `QueryResult.value` at its
//! designated op slot only, ordinary slots stay on the generic decode,
//! and refusals produce no partial result. Ids are asserted through the
//! checked `CheckedSlot` grant (exact `u64`), never through the lossy
//! named projection.

use shamir_query_builder::batch::{Batch, Subscribe};
use shamir_query_types::read::query_result::QueryResultValue;
use shamir_query_types::read::OpSlot;
use shamir_query_types::subscription_wire::{
    SubscribeGrant, SubscriptionResultValue, UnsubscribeGrant,
};
use shamir_query_types::wire::{WireFault, WireFaultCode};

use crate::client::api::decode_db_response_checked;
use crate::client::subscription::expected_slots;

fn hex_bytes(s: &str) -> Vec<u8> {
    let clean: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    (0..clean.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&clean[i..i + 2], 16).expect("test hex literal"))
        .collect()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The §2 active-grant value bytes (sub 7), from the shared wire oracle.
const GRANTED_VALUE: &str = "81098300c301010207";
/// The §2 per-alias cap-refusal value bytes (sources 1, typed fault) —
/// shared vector `subresultvalue-grant-cap-refusal` (numeric-only fault
/// contract: code 10, no diagnostic string).
const REFUSAL_VALUE: &str = "81098300c301010381000a";
/// The §2 unsubscribe-echo value bytes (u64::MAX).
const UNSUB_MAX_VALUE: &str = "810a8200c301cfffffffffffffffff";

/// The §2 batch frame around one results map: root `{3: {0: {0: id,
/// 1: results, 2: plan, 4: time}}}` — the exact oracle envelope of
/// `grant_reader_tests`, parameterised over the results-map bytes.
fn batch_body(results_hex: &str) -> Vec<u8> {
    hex_bytes(&format!("8103810084000701{results_hex}02900405"))
}

fn subscribe_request(aliases: &[&str]) -> shamir_query_types::wire::DbRequest {
    let mut batch = Batch::new();
    for alias in aliases {
        batch.subscribe(*alias, Subscribe::table("users").build());
    }
    shamir_query_types::wire::DbRequest::Execute {
        query_version: shamir_query_types::wire::CURRENT_QUERY_LANG_VERSION,
        db: "app".to_owned(),
        batch: batch.try_build().expect("builder batch"),
    }
}

fn unsubscribe_request(alias: &str, sub_id: u64) -> shamir_query_types::wire::DbRequest {
    let mut batch = Batch::new();
    batch.unsubscribe(alias, sub_id);
    shamir_query_types::wire::DbRequest::Execute {
        query_version: shamir_query_types::wire::CURRENT_QUERY_LANG_VERSION,
        db: "app".to_owned(),
        batch: batch.try_build().expect("builder batch"),
    }
}

fn decode(
    body: &[u8],
    req: &shamir_query_types::wire::DbRequest,
) -> Result<
    (
        shamir_query_types::wire::DbResponse,
        shamir_query_types::wire::preflight::BodyCodec,
        Vec<crate::client::subscription::CheckedSlot>,
    ),
    crate::error::ClientError,
> {
    decode_db_response_checked(body, &expected_slots(req))
}

/// Granted + cap refusal in one batch: both CHECKED slots are projected
/// into the named values (granted carries `sub`; the refusal carries the
/// typed fault and no sub), and the exact ids come from the checked
/// grants.
#[test]
fn granted_and_refusal_project_the_typed_values() {
    // results: {0: {1:[],4:<granted>}, 1: {1:[],4:<refusal>}}.
    let body = batch_body(&format!(
        "820082019004{GRANTED_VALUE}0182019004{REFUSAL_VALUE}"
    ));
    let (response, _, slots) = decode(&body, &subscribe_request(&["s1", "s2"]))
        .unwrap_or_else(|e| panic!("granted + refusal batch: {e} (body={})", hex(&body)));
    assert_eq!(slots.len(), 2, "slots={slots:?}");
    assert_eq!(slots[0].slot, OpSlot(0), "slots={slots:?}");
    assert_eq!(slots[0].grant.sub(), Some(7), "slots={slots:?}");
    assert_eq!(slots[1].slot, OpSlot(1), "slots={slots:?}");
    assert_eq!(slots[1].grant.sub(), None, "slots={slots:?}");

    let shamir_query_types::wire::DbResponse::Batch { response } = response else {
        panic!("expected Batch response");
    };
    assert_eq!(
        response.results[&OpSlot(0)].value,
        Some(QueryResultValue::Grant(SubscriptionResultValue::Subscribe(
            SubscribeGrant::granted(1, 7)
        ))),
        "granted slot projects the typed grant"
    );
    assert_eq!(
        response.results[&OpSlot(1)].value,
        Some(QueryResultValue::Grant(SubscriptionResultValue::Subscribe(
            SubscribeGrant::refused(1, WireFault::code(WireFaultCode::Internal))
        ))),
        "cap refusal projects the typed fault and no sub"
    );
}

/// The unsubscribe grant echoes the ORIGINAL unsigned id (u64::MAX) —
/// the projected named value keeps the legacy cast, the checked grant
/// keeps the exact u64.
#[test]
fn unsubscribe_echo_projects_and_keeps_the_exact_id() {
    let body = batch_body(&format!("810082019004{UNSUB_MAX_VALUE}"));
    let (response, _, slots) = decode(&body, &unsubscribe_request("u", u64::MAX))
        .unwrap_or_else(|e| panic!("unsubscribe echo batch: {e} (body={})", hex(&body)));
    assert_eq!(slots.len(), 1, "slots={slots:?}");
    assert_eq!(slots[0].slot, OpSlot(0), "slots={slots:?}");
    assert_eq!(
        slots[0].grant.unsubscribed_sub_id(),
        Some(u64::MAX),
        "slots={slots:?}"
    );

    let shamir_query_types::wire::DbResponse::Batch { response } = response else {
        panic!("expected Batch response");
    };
    assert_eq!(
        response.results[&OpSlot(0)].value,
        Some(QueryResultValue::Grant(
            SubscriptionResultValue::Unsubscribe(UnsubscribeGrant::new(u64::MAX))
        )),
        "unsubscribe slot projects the typed grant, got {:?}",
        response.results[&OpSlot(0)].value
    );
}

/// An ordinary sibling alias is untouched: its generic-decoded value
/// stays exactly what the numeric decode produced, and only the
/// designated alias is projected.
#[test]
fn ordinary_slot_stays_on_the_generic_decode() {
    // results: {0: {1:[],4:<granted>}, 1: {1:[],4:"x"}}.
    let body = batch_body(&format!("820082019004{GRANTED_VALUE}0182019004a178"));
    let (response, _, slots) = decode(&body, &subscribe_request(&["s"]))
        .unwrap_or_else(|e| panic!("mixed batch: {e} (body={})", hex(&body)));
    assert_eq!(slots.len(), 1, "slots={slots:?}");
    let shamir_query_types::wire::DbResponse::Batch { response } = response else {
        panic!("expected Batch response");
    };
    assert_eq!(
        response.results[&OpSlot(0)].value,
        Some(QueryResultValue::Grant(SubscriptionResultValue::Subscribe(
            SubscribeGrant::granted(1, 7)
        )))
    );
    assert_eq!(
        response.results[&OpSlot(1)].value,
        Some(QueryResultValue::Unresolved(rmpv::Value::String(
            "x".into()
        )))
    );
}

/// A grant lookalike at a NON-designated alias stays data: it is neither
/// refused nor projected.
#[test]
fn lookalike_at_nondesignated_slot_stays_data() {
    // results: {0: granted, 1: {sub: 7}} — the lookalike the module docs
    // name (row data, not a grant union).
    let body = batch_body(&format!(
        "820082019004{GRANTED_VALUE}018201900481a373756207"
    ));
    let (response, _, slots) = decode(&body, &subscribe_request(&["s"])).unwrap_or_else(|e| {
        panic!(
            "lookalike sibling is data, not a refusal: {e} (body={})",
            hex(&body)
        )
    });
    assert_eq!(slots.len(), 1, "slots={slots:?}");
    let shamir_query_types::wire::DbResponse::Batch { response } = response else {
        panic!("expected Batch response");
    };
    let lookalike = rmpv::Value::Map(vec![(
        rmpv::Value::String("sub".into()),
        rmpv::Value::Integer(7.into()),
    )]);
    assert_eq!(
        response.results[&OpSlot(1)].value,
        Some(QueryResultValue::Unresolved(lookalike)),
        "lookalike stays generic data, got {:?}",
        response.results[&OpSlot(1)].value
    );
    assert_ne!(
        response.results[&OpSlot(1)].value,
        Some(QueryResultValue::Grant(SubscriptionResultValue::Subscribe(
            SubscribeGrant::granted(1, 7)
        ))),
        "a non-designated lookalike is never projected, got {:?}",
        response.results[&OpSlot(1)].value
    );
}

/// Duplicate granted sub ids across two subscribe aliases are refused on
/// the public path — no response, no partial result.
#[test]
fn duplicate_granted_sub_refuses_the_whole_decode() {
    let body = batch_body("82008201900481098300c301010207018201900481098300c301010207");
    let error = decode(&body, &subscribe_request(&["s1", "s2"])).expect_err("duplicate sub");
    assert!(
        matches!(error, crate::error::ClientError::Protocol(_)),
        "expected protocol refusal, got {error} (body={})",
        hex(&body)
    );
}

/// A sources-count mismatch between the executed op and the grant is a
/// typed protocol error on the public path — never a retry, never a
/// fallback, never a partial result.
#[test]
fn mismatch_refuses_with_no_partial_result() {
    let body = batch_body(&format!("810082019004{GRANTED_VALUE}"));
    // The executed op carried 3 sources; the §2 grant claims 1.
    let mut batch = Batch::new();
    let mut sub = Subscribe::table("users");
    sub = sub
        .add_source(shamir_query_builder::batch::SourceBuilder::table("a".to_owned()).build())
        .add_source(shamir_query_builder::batch::SourceBuilder::table("b".to_owned()).build());
    batch.subscribe("s", sub.build());
    let req = shamir_query_types::wire::DbRequest::Execute {
        query_version: shamir_query_types::wire::CURRENT_QUERY_LANG_VERSION,
        db: "app".to_owned(),
        batch: batch.try_build().expect("builder batch"),
    };
    let error = decode(&body, &req).expect_err("count mismatch");
    assert!(
        matches!(error, crate::error::ClientError::Protocol(_)),
        "expected protocol refusal, got {error} (body={})",
        hex(&body)
    );
}
