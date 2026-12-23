use super::parts::FIXED_ROOTS;
use super::wire_dictionary_scan_tests::{
    check_all_types, check_completeness, check_hand_written_exist, check_snapshot_sanity, corpus,
};
use super::wire_dictionary_scan_typegraph::reachable_syn;
use crate::ops::subscription_wire::{
    decode_grant, decode_push, PushKind, KEYS_TAG, REACTIVE_ERROR_TAG, REACTIVE_SUCCESS_TAG,
    RECORDS_TAG, SUBSCRIBE_GRANT_TAG, UNSUBSCRIBE_GRANT_TAG,
};

#[test]
fn snapshot_order_pins_declaration_order_of_every_derived_wire_type() {
    let c = corpus();
    // Run the aggregate driver before the independent CHECK 0/3 existence
    // guards so missing scan entries are reported as mismatch lines here.
    let mism = check_all_types(c);
    assert!(
        mism.is_empty(),
        "wire-dictionary mismatches:\n{}",
        mism.join("\n")
    );
    check_snapshot_sanity(c).unwrap_or_else(|e| panic!("{e}"));
}

#[test]
fn snapshot_is_complete_no_silent_new_wire_type() {
    let c = corpus();
    check_snapshot_sanity(c).unwrap_or_else(|e| panic!("{e}"));
    check_completeness(c).unwrap_or_else(|e| panic!("{e}"));
    super::wire_dictionary_ledger::check(c).unwrap_or_else(|e| panic!("wire ratchet failed: {e}"));
}

#[test]
fn snapshot_hand_written_types_still_exist_in_the_crate() {
    let c = corpus();
    check_snapshot_sanity(c).unwrap_or_else(|e| panic!("{e}"));
    check_hand_written_exist(c).unwrap_or_else(|e| panic!("{e}"));
}

/// The legacy `SeedRepositoryStatus` DTO stays named-only: it is UNREACHABLE
/// from the fixed live roots even now that reply-record ID 8 is live (the ID
/// 8 payload is `SeedSubscriptionLiveStatus`, never the old DTO), and it
/// documents that with a non-empty `unreachable_reason`. Any new production
/// edge to the old DTO flips reachability, the reason goes stale, and
/// `check_completeness` fails — this test pins the negative proof itself.
#[test]
fn seed_repository_status_stays_unreachable_from_live_roots_including_reply_id_8() {
    let c = corpus();
    let snap = c
        .snapshot
        .types
        .get("SeedRepositoryStatus")
        .expect("the named-only SeedRepositoryStatus entry");
    assert!(
        !snap.unreachable_reason.is_empty(),
        "SeedRepositoryStatus must document why it is unreachable",
    );
    assert_eq!(snap.crate_name, "shamir-query-types");
    let reached = super::wire_dictionary_scan_typegraph::reachable_syn(c, FIXED_ROOTS)
        .unwrap_or_else(|e| panic!("completeness traversal failed: {e}"));
    assert!(
        !reached.contains("SeedRepositoryStatus"),
        "SeedRepositoryStatus became reachable from the live roots — \
         classify it or rewire it deliberately; the named-only proof is stale",
    );
    // The live ID 8 payload names the LIVE envelope, not the old DTO.
    let live = c
        .snapshot
        .types
        .get("SeedSubscriptionLiveStatus")
        .expect("the live ID 8 envelope entry");
    assert_eq!(
        live.path.as_deref(),
        Some("src/admin/types/repl/seed_subscription/live_status.rs")
    );
}

fn hex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).expect("test hex literal"))
        .collect()
}

/// The fixed roots are exactly the five independent wire roots: the two DB
/// roots and the three subscription roots of report 451 §2 (lane 6
/// registration). The snapshot's roots list must be this exact SET with
/// this exact COUNT — the count is DERIVED from `FIXED_ROOTS`, so the only
/// way the snapshot roots may grow is a deliberate edit of that list, and
/// any negative change (a removed root, an extra root, a renamed root)
/// fails `check_snapshot_sanity` on both sides.
#[test]
fn snapshot_roots_are_the_six_independent_wire_roots() {
    let c = corpus();
    assert_eq!(
        FIXED_ROOTS,
        [
            "DbRequest",
            "DbResponse",
            "SubscriptionPush",
            "SubscriptionData",
            "SubscriptionResultValue",
            "ReplicatedEvent"
        ]
    );
    assert_eq!(FIXED_ROOTS.len(), 6);
    let roots: std::collections::BTreeSet<&str> =
        c.snapshot.roots.iter().map(String::as_str).collect();
    let required: std::collections::BTreeSet<&str> = FIXED_ROOTS.iter().copied().collect();
    assert_eq!(roots, required);
    assert_eq!(c.snapshot.roots.len(), FIXED_ROOTS.len());
    check_snapshot_sanity(c).unwrap_or_else(|e| panic!("{e}"));
}

/// The member-id allocation of report 451 §2 is pinned against the
/// DECLARATION order the scanner sees: the grant tags 9/10 deliberately
/// SKIP the record-only hole 0..=8 (they are NOT the enum order 0/1 of
/// `SubscriptionResultValue`), while the data-union tags 0..=3, the push
/// struct field ids 0..=4 and the `PushKind` ids 0..=4 ARE declaration
/// order. A retag, a reordering or a new variant drifts either the
/// constants, the scanned variant order or the control-frame decode below.
#[test]
fn subscription_member_ids_pin_the_report_451_allocation() {
    let c = corpus();
    // Grant tags 9/10 over the reserved record-only hole 0..=8.
    assert_eq!(SUBSCRIBE_GRANT_TAG, 9);
    assert_eq!(UNSUBSCRIBE_GRANT_TAG, 10);
    let grant_variants: Vec<String> = c
        .scan
        .get("SubscriptionResultValue")
        .expect("grant union scan entry")
        .variants
        .iter()
        .map(|v| v.name.clone())
        .collect();
    assert_eq!(grant_variants, ["Subscribe", "Unsubscribe"]);
    // The tags are NOT the declaration indexes — the hole 0..=8 is skipped.
    assert_ne!(SUBSCRIBE_GRANT_TAG, 0);
    assert_ne!(UNSUBSCRIBE_GRANT_TAG, 1);
    // Data-union tags ARE declaration order (no hole).
    assert_eq!(RECORDS_TAG, 0);
    assert_eq!(KEYS_TAG, 1);
    assert_eq!(REACTIVE_SUCCESS_TAG, 2);
    assert_eq!(REACTIVE_ERROR_TAG, 3);
    let data_variants: Vec<String> = c
        .scan
        .get("SubscriptionData")
        .expect("data union scan entry")
        .variants
        .iter()
        .map(|v| v.name.clone())
        .collect();
    assert_eq!(
        data_variants,
        ["Records", "Keys", "ReactiveSuccess", "ReactiveError"]
    );
    // Push struct field ids 0..=4 in declaration order.
    let push_fields: Vec<String> = c
        .scan
        .get("SubscriptionPush")
        .expect("push struct scan entry")
        .fields
        .iter()
        .map(|f| f.name.clone())
        .collect();
    assert_eq!(push_fields, ["kind", "sub", "seq", "data", "gap_at"]);
    // PushKind ids ARE declaration order: each control frame `83 00 K 01 01
    // 02 02` decodes to the variant at index K (Event/Gap need their wider
    // frames).
    let kinds = [
        ("8400000101020203c403010203", PushKind::Event),
        ("840001010102640432", PushKind::Gap),
        ("83000201010202", PushKind::SlowConsumer),
        ("83000301010202", PushKind::Ready),
        ("83000401010202", PushKind::Closed),
    ];
    let push_variants: Vec<String> = c
        .scan
        .get("PushKind")
        .expect("push kind scan entry")
        .variants
        .iter()
        .map(|v| v.name.clone())
        .collect();
    assert_eq!(
        push_variants,
        ["Event", "Gap", "SlowConsumer", "Ready", "Closed"]
    );
    for (frame, kind) in kinds {
        assert_eq!(
            decode_push(&hex(frame)).expect("control frame").kind,
            kind,
            "push kind id drifted for {frame}"
        );
    }
    // The tag-9 slot stays a grant slot, not a record id: the union reader
    // accepts tag 9 and refuses the reserved hole at the same boundary.
    assert!(decode_grant(&hex("81098300c301010200")).is_ok());
    assert!(decode_grant(&hex("81088300c301010200")).is_err());
}

/// The BIN adapter and the grant slot are registered ONLY at their expected
/// paths: `SubscriptionPush.data` stays `Option<Vec<u8>>` — a Vec of bytes
/// is NOT a source graph edge into the `SubscriptionData` interior (the
/// union is reachable ONLY as an independent root) — and `QueryResult.value`
/// is the typed `Option<QueryResultValue>`, whose `Grant` variant is the
/// single typed edge to the grant union. A future widening of either field
/// flips reachability and fails this pin.
#[test]
fn bin_and_grant_edges_are_registered_only_at_the_expected_paths() {
    let c = corpus();
    let push = c.scan.get("SubscriptionPush").expect("push scan entry");
    let data_field = push
        .fields
        .iter()
        .find(|f| f.name == "data")
        .expect("push data field");
    assert_eq!(data_field.ty, "Option<Vec<u8>>");
    let result = c.scan.get("QueryResult").expect("QueryResult scan entry");
    let value_field = result
        .fields
        .iter()
        .find(|f| f.name == "value")
        .expect("QueryResult value field");
    assert_eq!(value_field.ty, "Option<QueryResultValue>");
    // The push struct reaches ONLY its own kind enum plus its OWN scalar
    // leaves (`sub`/`seq`/`gap_at: u64`, the `Vec<u8>` bin element `u8`):
    // the traversal classifies these as ordinary scalar edges of the push
    // root itself, NOT bin/grant edges — the bin contents stay opaque at
    // this boundary, so no `SubscriptionData`-interior type may appear.
    let from_push = reachable_syn(c, &["SubscriptionPush"]).expect("push traversal");
    let from_push: Vec<&str> = from_push.iter().map(String::as_str).collect();
    assert_eq!(
        from_push,
        ["PushKind", "SubscriptionPush", "u64", "u8"],
        "the push root must reach only its kind enum and its own scalar leaves \
         (u64 = sub/seq/gap_at, u8 = the bin element); any SubscriptionData- \
         interior type here would be an unintended source graph edge through \
         the data bin, got {from_push:?}"
    );
    // The public result value slot reaches the grant union ONLY through the
    // typed `QueryResultValue::Grant` edge.
    let from_result = reachable_syn(c, &["QueryResult"]).expect("QueryResult traversal");
    assert!(from_result.contains("QueryResultValue"));
    assert!(from_result.contains("SubscriptionResultValue"));
    assert!(from_result.contains("SubscribeGrant"));
    assert!(from_result.contains("UnsubscribeGrant"));
}
