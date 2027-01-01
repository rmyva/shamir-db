//! Frozen byte oracles for the slot-qualified grant union (tags 9/10).
//!
//! Every literal is transcribed from report 451 §2/§1 (row named in the
//! comment) and was re-verified by hand; expected bytes are never
//! produced by the serializer under test. Grant active / refused-cap /
//! unsubscribe / max-id literals are the report's "byte corpus to freeze"
//! table, rows 1.

use crate::ops::subscription_wire::{
    decode_grant, encode_grant, SubscribeGrant, SubscriptionResultValue, UnsubscribeGrant,
    UNSUBSCRIBE_GRANT_TAG,
};
use crate::read::query_result::{QueryResultValue, QueryResultValueKind};
use crate::wire::codec::wire_decode;
use crate::wire::db_message::DbResponse;

/// §1 named grant `g` — the legacy named-shape bytes, extended with a valid
/// required `sub` and a nil `error` so the refusal is caused by the named
/// keys themselves (the name rejection), not by missing required members.
const NAMED_GRANT_HEX: &str = concat!(
    "84b2737562736372697074696f6e5f6772616e74c3ad736f75726365735f636f756e7401",
    "a373756207a56572726f72c0",
);
/// §2 incomplete marker-only shape.
const GRANT_INCOMPLETE_HEX: &str = "81098200c30101";
/// §2 row "active (n=1, sub=7)": `{9: {0: true, 1: 1, 2: 7}}`.
const GRANT_ACTIVE_HEX: &str = "81098300c301010207";
/// Vector includes both optional repository identity members.
const GRANT_IDENTITY_HEX: &str = "81098500c30101020704a17305cfffffffffffffffff";
const GRANT_CAP_PREFIX_HEX: &str = "81098300c3010103";
/// §2 committed `subresultvalue-grant-cap-refusal` vector:
/// `{9: {0: true, 1: 1, 3: {0: 10}}}` — numeric WireFault, code 10
/// (internal); 11 bytes, recount 1: 81 09 | 83 | 00 c3 | 01 01 | 03 81 00 0a.
const GRANT_CAP_FAULT_HEX: &str = "81098300c301010381000a";
/// §2 row "unsubscribe 7": `{10: {0: true, 1: 7}}`.
const UNSUBSCRIBE_GRANT_HEX: &str = "810a8200c30107";
/// §2 max-id unsubscribe: sub_id = u64::MAX as an unsigned `cf`.
const UNSUBSCRIBE_MAX_HEX: &str = "810a8200c301cfffffffffffffffff";
/// §2 row "minimal complete Batch": numeric DB root kind 3 (Batch) wrapping
/// a numeric `BatchResponse` whose member 1 `results` maps slot 0 to a
/// numeric `QueryResult` whose member 4 value slot carries the grant union
/// bytes; execution_plan [] and time 0. Split around the value bytes so the
/// same envelope serves the positive control and the negative named fixture.
const NUMERIC_BATCH_HEX_PREFIX: &str = "8103810084000701810082019004";
const NUMERIC_BATCH_HEX_SUFFIX: &str = "02900400";

fn hex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).expect("test hex literal"))
        .collect()
}

/// §2 incomplete marker-only shape is refused by the typed union.
#[test]
fn incomplete_grant_marker_is_refused() {
    assert!(decode_grant(&hex(GRANT_INCOMPLETE_HEX)).is_err());
    let incomplete = SubscribeGrant {
        subscription_grant: true,
        sources_count: 1,
        sub: None,
        error: None,
        lineage_id: None,
        history_epoch: None,
    };
    assert!(encode_grant(&SubscriptionResultValue::Subscribe(incomplete.clone())).is_err());
    assert!(rmp_serde::to_vec(&incomplete).is_err());
    let direct = rmp_serde::from_slice::<SubscribeGrant>(&hex("8200c30101"));
    assert!(direct.is_err());
}

/// §2 row "active (n=1, sub=7)": field ids and the assigned id.
#[test]
fn grant_active_decodes_with_sub() {
    let value = decode_grant(&hex(GRANT_ACTIVE_HEX)).expect("active grant");
    let SubscriptionResultValue::Subscribe(grant) = &value else {
        panic!("expected tag 9");
    };
    assert!(grant.subscription_grant);
    assert_eq!(grant.sources_count, 1);
    assert_eq!(grant.sub, Some(7));
    assert!(grant.error.is_none());
}

/// §2 row "refused cap=1": per-alias refusal carries the typed fault
/// and no subscription id; the exact source count is preserved.
#[test]
fn grant_cap_refusal_decodes() {
    let value = decode_grant(&hex(GRANT_CAP_FAULT_HEX)).expect("cap refusal grant");
    let SubscriptionResultValue::Subscribe(grant) = &value else {
        panic!("expected tag 9");
    };
    assert_eq!(grant.sources_count, 1);
    assert!(grant.sub.is_none());
    assert_eq!(
        grant.error.as_ref().unwrap().code,
        crate::wire::WireFaultCode::Internal
    );
}

/// §2 rows "unsubscribe 7" and max-id: tag 10 with the ORIGINAL
/// unsigned id, including u64::MAX (never the `as i64` cast).
#[test]
fn unsubscribe_grants_decode_with_unsigned_ids() {
    let value = decode_grant(&hex(UNSUBSCRIBE_GRANT_HEX)).expect("unsubscribe 7");
    assert_eq!(
        value,
        SubscriptionResultValue::Unsubscribe(UnsubscribeGrant {
            unsubscribe_grant: true,
            sub_id: 7,
        })
    );
    let value = decode_grant(&hex(UNSUBSCRIBE_MAX_HEX)).expect("unsubscribe max");
    assert_eq!(
        value,
        SubscriptionResultValue::Unsubscribe(UnsubscribeGrant {
            unsubscribe_grant: true,
            sub_id: u64::MAX,
        })
    );
    assert_eq!(UNSUBSCRIBE_GRANT_TAG, 10);
}

/// Canonical numeric encoding reproduces the frozen literals exactly.
#[test]
fn canonical_encoding_reproduces_the_corpus() {
    let active = encode_grant(&SubscriptionResultValue::Subscribe(
        SubscribeGrant::granted(1, 7),
    ))
    .expect("encode active");
    assert_eq!(active, hex(GRANT_ACTIVE_HEX));
    let refused = encode_grant(&SubscriptionResultValue::Subscribe(
        SubscribeGrant::refused(
            1,
            crate::wire::WireFault::code(crate::wire::WireFaultCode::Internal),
        ),
    ))
    .expect("encode refused");
    let refusal_prefix = hex(GRANT_CAP_PREFIX_HEX);
    assert!(refused.starts_with(&refusal_prefix));
    assert_eq!(refused, hex(GRANT_CAP_FAULT_HEX));
    let max_count = SubscribeGrant::granted(u64::MAX, 7);
    let max_count_bytes = rmp_serde::to_vec(&max_count).expect("encode max count success");
    // Hand-derived three-member grant: {0: true, 1: u64::MAX, 2: 7}.
    assert_eq!(max_count_bytes, hex("8300c301cfffffffffffffffff0207"));
    let max_refusal = SubscribeGrant::refused(
        u64::MAX,
        crate::wire::WireFault::code(crate::wire::WireFaultCode::Internal),
    );
    let max_refusal_bytes = rmp_serde::to_vec(&max_refusal).expect("encode max count refusal");
    // Hand-derived three-member refusal: {0: true, 1: u64::MAX, 3: {0: 10}}.
    assert_eq!(max_refusal_bytes, hex("8300c301cfffffffffffffffff0381000a"));
    let decoded_max_refusal: SubscribeGrant =
        rmp_serde::from_slice(&max_refusal_bytes).expect("decode max count refusal");
    assert_eq!(decoded_max_refusal.sources_count, u64::MAX);
    let identity_grant = SubscribeGrant::granted(1, 7)
        .with_lineage_id("s")
        .with_history_epoch(u64::MAX);
    let identity_grant_value = SubscriptionResultValue::Subscribe(identity_grant.clone());
    let identity_bytes = encode_grant(&identity_grant_value).expect("identity grant encode");
    assert_eq!(identity_bytes, hex(GRANT_IDENTITY_HEX));
    assert_eq!(
        decode_grant(&identity_bytes).expect("identity grant decode"),
        identity_grant_value
    );
    assert_eq!(identity_grant.lineage_id.as_deref(), Some("s"));
    assert_eq!(identity_grant.history_epoch, Some(u64::MAX));

    let legacy_active: SubscribeGrant =
        rmp_serde::from_slice(&hex(GRANT_ACTIVE_HEX)).expect("legacy grant remains readable");
    assert_eq!(legacy_active, SubscribeGrant::granted(1, 7));

    let max = encode_grant(&SubscriptionResultValue::Unsubscribe(
        UnsubscribeGrant::new(u64::MAX),
    ))
    .expect("encode max");
    assert_eq!(max, hex(UNSUBSCRIBE_MAX_HEX));
}

/// §2 row "minimal complete Batch": a legacy named grant-shaped value in
/// the numeric result-record slot is preserved by the generic reply decode
/// (the value stays `Unresolved`) and must be refused when the slot is
/// resolved as a grant.
#[test]
fn minimal_batch_root_with_legacy_named_grant_slot_is_refused() {
    let mut bytes = hex(NUMERIC_BATCH_HEX_PREFIX);
    bytes.extend_from_slice(&hex(NAMED_GRANT_HEX));
    bytes.extend_from_slice(&hex(NUMERIC_BATCH_HEX_SUFFIX));
    let mut reply: DbResponse =
        wire_decode(&bytes).expect("numeric batch root decodes generically");
    let DbResponse::Batch { response } = &mut reply else {
        panic!("expected Batch reply");
    };
    let result = response
        .results
        .get_mut(&crate::read::OpSlot(0))
        .expect("slot 0 result");
    assert!(result.resolve_value(QueryResultValueKind::Grant).is_err());
}

/// Matching positive control: the same numeric envelope with the active
/// grant union bytes in the value slot resolves slot 0 as a typed grant.
#[test]
fn minimal_batch_root_with_numeric_grant_slot_resolves() {
    let mut bytes = hex(NUMERIC_BATCH_HEX_PREFIX);
    bytes.extend_from_slice(&hex(GRANT_ACTIVE_HEX));
    bytes.extend_from_slice(&hex(NUMERIC_BATCH_HEX_SUFFIX));
    let mut reply: DbResponse = wire_decode(&bytes).expect("numeric batch root");
    let DbResponse::Batch { response } = &mut reply else {
        panic!("expected Batch reply");
    };
    let result = response
        .results
        .get_mut(&crate::read::OpSlot(0))
        .expect("slot 0 result");
    result
        .resolve_value(QueryResultValueKind::Grant)
        .expect("grant slot resolves");
    assert!(matches!(
        result.value,
        Some(QueryResultValue::Grant(SubscriptionResultValue::Subscribe(
            _
        )))
    ));
}

/// §1 legacy named grant-shaped value bytes are refused by the
/// request-directed numeric grant decoder; row 14 never sniffs this shape.
#[test]
fn legacy_named_grant_value_is_refused() {
    assert!(QueryResultValue::decode(&hex(NAMED_GRANT_HEX), QueryResultValueKind::Grant,).is_err());
}

/// Tags 9 and 10 remain grant values when the request directs decoding.
#[test]
fn request_directed_grant_decode_keeps_tags_9_and_10() {
    assert!(matches!(
        QueryResultValue::decode(&hex(GRANT_ACTIVE_HEX), QueryResultValueKind::Grant),
        Ok(QueryResultValue::Grant(SubscriptionResultValue::Subscribe(
            _
        )))
    ));
    assert!(matches!(
        QueryResultValue::decode(&hex(UNSUBSCRIBE_GRANT_HEX), QueryResultValueKind::Grant),
        Ok(QueryResultValue::Grant(
            SubscriptionResultValue::Unsubscribe(_)
        ))
    ));
}
