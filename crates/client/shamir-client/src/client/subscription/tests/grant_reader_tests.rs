//! Expected-slot grant-reader oracles: real requests built with the query
//! builder, real raw numeric reply bodies (lane-1 literals and field-by-field
//! derivations of the §2 frames), the actual `expected_slots` +
//! `check_reply_slots` pair that runs before general DB projection.

use shamir_query_builder::batch::{Batch, Subscribe};
use shamir_query_types::read::OpSlot;
use shamir_query_types::wire::{DbRequest, CURRENT_QUERY_LANG_VERSION};

use super::super::grant_reader::{check_reply_slots, expected_slots, CheckedSlot};

fn hex_bytes(s: &str) -> Vec<u8> {
    let clean: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    (0..clean.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&clean[i..i + 2], 16).expect("test hex literal"))
        .collect()
}

fn subscribe_request(alias: &str, sources: usize) -> DbRequest {
    let mut batch = Batch::new();
    let mut sub = Subscribe::table("users");
    for index in 1..sources {
        sub = sub.add_source(
            shamir_query_builder::batch::SourceBuilder::table(format!("extra{index}")).build(),
        );
    }
    batch.subscribe(alias, sub.build());
    DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: "app".to_owned(),
        batch: batch.try_build().expect("builder batch"),
    }
}

fn unsubscribe_request(alias: &str, sub_id: u64) -> DbRequest {
    let mut batch = Batch::new();
    batch.unsubscribe(alias, sub_id);
    DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: "app".to_owned(),
        batch: batch.try_build().expect("builder batch"),
    }
}

fn check(body: &[u8], req: &DbRequest) -> Result<Vec<CheckedSlot>, crate::error::ClientError> {
    check_reply_slots(body, &expected_slots(req))
}

/// The §2 active-grant body (alias `s`, sub 7) passes with the typed id.
#[test]
fn granted_numeric_slot_passes_with_typed_id() {
    // Minimal complete Batch: `81 03 81 00 84 00 07 01 {s:{1:[],4:<grant>}} 02 90 04 05`.
    let body = hex_bytes(
        "8103810084000701810082019004 81098300c301010207 02900405"
            .replace(' ', "")
            .as_str(),
    );
    let grants = check(&body, &subscribe_request("s", 1)).expect("granted slot");
    assert_eq!(grants.len(), 1);
    assert_eq!(grants[0].slot, OpSlot(0));
    assert_eq!(grants[0].grant.sub(), Some(7));
}

/// A per-alias cap refusal grant passes without an id (typed numeric
/// fault, no diagnostic string).
#[test]
fn cap_refusal_slot_passes_without_id() {
    // Value bytes = shared vector `subresultvalue-grant-cap-refusal`
    // (numeric_vectors.json): {0:true, 1:1, 3:{0:code}} — no `sub` field,
    // and the fault is the numeric WireFault map, never the retired
    // diagnostic string.
    let body = hex_bytes(
        "8103810084000701810082019004 81098300c301010381000a 02900405"
            .replace(' ', "")
            .as_str(),
    );
    let grants = check(&body, &subscribe_request("s", 1)).expect("refused slot");
    assert_eq!(grants.len(), 1, "grants={grants:?}");
    assert_eq!(
        grants[0].grant.sub(),
        None,
        "decoded sub={:?}, expected None",
        grants[0].grant.sub()
    );
}

/// The unsubscribe grant echoes the ORIGINAL unsigned id, including
/// u64::MAX (never the legacy `as i64` cast).
#[test]
fn unsubscribe_slot_echoes_the_original_id() {
    let body = hex_bytes("8103810084000701810082019004810a8200c301cfffffffffffffffff02900405");
    let grants = check(&body, &unsubscribe_request("u", u64::MAX)).expect("unsub slot");
    assert_eq!(grants[0].grant.unsubscribed_sub_id(), Some(u64::MAX));
}

/// A sources-count mismatch between the executed op and the grant is
/// refused: the op carried 3 sources, the grant claims 1.
#[test]
fn sources_count_mismatch_is_refused() {
    let body = hex_bytes(
        "8103810084000701810082019004 81098300c301010207 02900405"
            .replace(' ', "")
            .as_str(),
    );
    let error = check(&body, &subscribe_request("s", 3)).expect_err("count mismatch");
    assert!(
        matches!(error, crate::error::ClientError::Protocol(_)),
        "{error}"
    );
}

/// A wrong tag at the alias (unsubscribe grant at a subscribe slot, or an
/// id mismatch) is refused.
#[test]
fn wrong_tag_and_wrong_echo_id_are_refused() {
    // Tag 10 at the subscribe slot (sub_id 1, marker true).
    let wrong_tag = hex_bytes("8103810084000701810082019004810a8200c3010102900405");
    let error = check(&wrong_tag, &subscribe_request("s", 1)).expect_err("wrong tag");
    assert!(
        matches!(error, crate::error::ClientError::Protocol(_)),
        "{error}"
    );

    // Correct tag but the echoed id does not match the request.
    let wrong_echo = hex_bytes("8103810084000701810082019004810a8200c3010102900405");
    let error = check(&wrong_echo, &unsubscribe_request("u", 7)).expect_err("wrong echo id");
    assert!(
        matches!(error, crate::error::ClientError::Protocol(_)),
        "{error}"
    );
}

/// A grant carrying BOTH sub and error is refused.
#[test]
fn both_sub_and_error_is_refused() {
    // Value bytes = shared vector `subresultvalue-reject-sub-and-error`:
    // {0:true, 1:1, 2:7, 3:"x"}.
    let body = hex_bytes(
        "8103810084000701810082019004 81098400c30101020703a178 02900405"
            .replace(' ', "")
            .as_str(),
    );
    let error = check(&body, &subscribe_request("s", 1)).expect_err("both sub and error");
    assert!(
        matches!(error, crate::error::ClientError::Protocol(_)),
        "{error}"
    );
}

/// A records-carried grant substitute (`records:[{9: …}]`, no value slot)
/// at a subscription alias is refused.
#[test]
fn records_carried_substitute_is_refused() {
    // The union element is the shared single-entry grant row `81 09 …`
    // (subresultvalue-grant-active, numeric_vectors.json) carried in
    // `records` instead of the value slot. A two-entry union element
    // (`82 09 …`) under-runs the enclosing batch map and the raw scan
    // refuses the whole body as malformed BEFORE the slot reader runs.
    let body = hex_bytes("8103810084000701810081019181098300c30101020702900405");
    let error = check(&body, &subscribe_request("s", 1)).expect_err("records substitute");
    assert!(
        matches!(error, crate::error::ClientError::Protocol(_)),
        "decoded grants instead of a refusal: {error}"
    );
}

/// A negative id in the grant (signed sub value) is refused by the typed
/// decoder before any handle exists.
#[test]
fn negative_sub_id_is_refused() {
    // {9: {0:true, 1:1, 2:-1}} — sub as negative fixint 0xff.
    let body = hex_bytes("810381008400070181008201900481098300c3010102ff02900405");
    let error = check(&body, &subscribe_request("s", 1)).expect_err("negative id");
    assert!(
        matches!(error, crate::error::ClientError::Protocol(_)),
        "{error}"
    );
}

/// Duplicate granted sub ids across two subscribe aliases are refused.
#[test]
fn duplicate_granted_sub_is_refused() {
    let body = hex_bytes(
        "810381008400070182008201900481098300c301010207018201900481098300c30101020702900405",
    );
    let mut batch = Batch::new();
    batch.subscribe("s1", Subscribe::table("users").build());
    batch.subscribe("s2", Subscribe::table("users").build());
    let req = DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: "app".to_owned(),
        batch: batch.try_build().expect("builder batch"),
    };
    let error = check(&body, &req).expect_err("duplicate granted sub");
    assert!(
        matches!(error, crate::error::ClientError::Protocol(_)),
        "{error}"
    );
}

/// A skipped / filtered sibling (alias absent from `results`) is
/// tolerated with no grant — only the executed, returned slots count.
#[test]
fn absent_slot_is_a_skip_not_a_refusal() {
    // Body whose `results` only carries alias `s`, while the request also
    // expected `other`: the absent sibling contributes nothing.
    let body = hex_bytes(
        "8103810084000701810082019004 81098300c301010207 02900405"
            .replace(' ', "")
            .as_str(),
    );
    let mut batch = Batch::new();
    batch.subscribe("s", Subscribe::table("users").build());
    batch.subscribe("other", Subscribe::table("logs").build());
    let req = DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: "app".to_owned(),
        batch: batch.try_build().expect("builder batch"),
    };
    let grants = check(&body, &req).expect("absent slot tolerated");
    assert_eq!(grants.len(), 1);
    assert_eq!(grants[0].grant.sub(), Some(7));
}

/// The routing-width id 2^53+1 survives as an exact u64.
#[test]
fn large_sub_id_is_exact() {
    // sub value encoded as uint64 `cf` + 8 bytes (the shared routing-width
    // vector encoding), NOT a 9-byte `ce` run.
    let body = hex_bytes(
        "8103810084000701810082019004 81098300c3010102cf0020000000000001 02900405"
            .replace(' ', "")
            .as_str(),
    );
    let grants = check(&body, &subscribe_request("s", 1)).expect("large id slot");
    assert_eq!(
        grants[0].grant.sub(),
        Some(0x0020_0000_0000_0001),
        "decoded sub={:?}, expected 0x0020000000000001",
        grants[0].grant.sub()
    );
}

/// A legacy named map in the numeric designated value slot is refused by
/// the same request-directed slot reader used before response projection.
#[test]
fn legacy_named_map_in_numeric_grant_slot_is_refused() {
    let body = hex_bytes(
        "810381008400070181008201900483b2737562736372697074696f6e5f6772616e74c3ad736f75726365735f636f756e7401a37375620702900405",
    );
    let error = check(&body, &subscribe_request("s", 1)).expect_err("legacy map in grant slot");
    assert!(
        matches!(&error, crate::error::ClientError::Protocol(_)),
        "legacy map passed strict slot reader: {error}"
    );
}

/// A named reply keeps the legacy path byte-identical: no strict slot
/// enforcement, no grants.
#[test]
fn named_reply_is_untouched() {
    // {"kind":"batch","response":{id,results:{s:{records:[],value:<named
    // grant map>}},execution_plan,execution_time_us}}.
    let body = hex_bytes(
        "82a46b696e64a56261746368a8726573706f6e736584a2696407a7726573756c7473810082a77265636f72647390a576616c756583b2737562736372697074696f6e5f6772616e74c3ad736f75726365735f636f756e7401a373756207ae657865637574696f6e5f706c616e90b1657865637574696f6e5f74696d655f757305",
    );
    let grants = check(&body, &subscribe_request("s", 1)).expect("named legacy");
    assert!(grants.is_empty());
}

/// A whole-request DB error (no batch root) falls through untouched so
/// the ordinary decode path surfaces the DB error.
#[test]
fn whole_request_error_falls_through() {
    // Numeric error root `81 01 81 00 {"error":"x"}` (variant 1, error payload).
    let body = hex_bytes("81018100a56572726f72a178");
    let grants = check(&body, &subscribe_request("s", 1)).expect("not a batch root");
    assert!(grants.is_empty());
}

/// A request without subscription ops captures no expectations: any
/// numeric reply is left entirely to the ordinary decode path.
#[test]
fn request_without_subscription_ops_is_untouched() {
    let req = DbRequest::Ping;
    assert!(expected_slots(&req).is_empty());
    let body = hex_bytes("810381008400070181008201900481098300c30101020702900405");
    let grants = check(&body, &req).expect("no expectations");
    assert!(grants.is_empty());
}
