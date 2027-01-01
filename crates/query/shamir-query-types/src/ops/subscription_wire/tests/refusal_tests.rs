//! Mandatory refusals and controls (report 451 §2). Every case names
//! the wire reason; a refusal must never decode into a typed value.

use crate::ops::subscription_wire::{
    decode_grant, decode_push, decode_subscription_data, encode_grant, SubscribeGrant,
    SubscriptionResultValue, SubscriptionWireError,
};

fn hex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).expect("test hex literal"))
        .collect()
}

/// A strict decoder must refuse its input; a wrongly accepted value is
/// printed so the CI log names it.
fn assert_refused<T: std::fmt::Debug, E: std::fmt::Debug>(result: Result<T, E>) {
    assert!(result.is_err(), "expected refusal, got {result:?}");
}

/// Push demux: unknown kind tag 5.
#[test]
fn unknown_push_kind_is_refused() {
    assert_refused(decode_push(&hex("83000501010202")));
}

/// Push demux: duplicate `sub` id with a missing `seq`.
#[test]
fn duplicate_push_field_id_is_refused() {
    let error = decode_push(&hex("83000301010102")).expect_err("duplicate sub");
    assert!(matches!(error, SubscriptionWireError::Decode(_)));
}

/// Push demux: a string first key (`"0"`) is not a field id.
#[test]
fn string_field_keys_are_refused() {
    assert_refused(decode_push(&hex("83a1300301010202")));
}

/// Push demux: a signed field id (`d0 00`) is refused.
#[test]
fn signed_field_keys_are_refused() {
    assert_refused(decode_push(&hex("83d0000301010202")));
}

/// Push demux: the positional array form is refused.
#[test]
fn positional_push_is_refused() {
    assert_refused(decode_push(&hex("93030102")));
}

/// Push demux: trailing bytes after the complete push root.
#[test]
fn trailing_push_bytes_are_refused() {
    let error = decode_push(&hex("8300030101020200")).expect_err("trailing");
    assert_eq!(error, SubscriptionWireError::TrailingBytes);
}

/// Event `data` as an array `[1,2,3]` is refused — the bin adapter
/// accepts bins only.
#[test]
fn event_data_array_is_refused() {
    assert_refused(decode_push(&hex("8400000101020293010203")));
}

/// Mixed named `rid` + push (string key) is refused.
#[test]
fn mixed_named_and_numeric_frame_is_refused() {
    assert_refused(decode_push(&hex("82a372696401000301010202")));
}

/// Per-kind field roles: data on a Closed push, a gap field on an
/// Event push, an absent Event data bin and nil numeric optionals.
#[test]
fn kind_field_conflicts_are_refused() {
    assert_refused(decode_push(&hex("8300040101020203c403010203")));
    assert_refused(decode_push(&hex("8500000101020203c4030102030432")));
    assert_refused(decode_push(&hex("83000001010202")));
    assert_refused(decode_push(&hex("8400010101026404c0")));
    assert_refused(decode_push(&hex("8400000101020203c0")));
}

/// The empty bin is not a complete `SubscriptionData` payload.
#[test]
fn empty_data_bin_is_refused() {
    let error = decode_subscription_data(&[]).expect_err("empty bin");
    assert_eq!(error, SubscriptionWireError::EmptyData);
}

/// A structurally valid Event bin whose payload has a trailing byte is
/// refused at the inner boundary.
#[test]
fn malformed_inner_data_is_refused() {
    let mut bin = hex("81008500a57573657273010002a16b032a0407");
    bin.push(0x00);
    assert!(decode_subscription_data(&bin).is_err());
}

/// Bad op tag and a value member inside Keys are refused; wrong
/// Records vs Keys field sets never decode into each other.
#[test]
fn data_field_rules_are_enforced() {
    assert_refused(decode_subscription_data(&hex(
        "81008600a57573657273010202a16b032a040700",
    )));
    assert_refused(decode_subscription_data(&hex(
        "81018600a57573657273010102a16b0309040500",
    )));
    assert_refused(decode_subscription_data(&hex(
        "81018400a57573657273010102a16b0309",
    )));
    assert_refused(decode_subscription_data(&hex(
        "81008500a57573657273010002a16b0303",
    )));
}

#[test]
fn reactive_error_rejects_named_free_text_fault() {
    assert_refused(decode_subscription_data(&hex("81038100a178")));
}

/// union must be the BARE BatchResponse).
#[test]
fn db_root_wrapped_reactive_success_is_refused() {
    assert_refused(decode_subscription_data(&hex(
        "810281038100840007018002900405",
    )));
}

/// Grant union: a wrong tag at the alias slot, record-only ids in a
/// value slot, mixed union entries and unknown tags are refused.
#[test]
fn grant_tag_rules_are_enforced() {
    assert_refused(decode_grant(&hex("81088200c30101")));
    assert_refused(decode_grant(&hex("81038200c30101")));
    assert_refused(decode_grant(&hex("810b8200c30107")));
    assert_refused(decode_grant(&hex("82098200c301010a8200c30107")));
    assert_refused(decode_grant(&hex("81090285")));
}

#[test]
fn grant_identity_fields_round_trip_opaque_text_and_refusals_stay_legacy_shaped() {
    let identity_grant = SubscribeGrant::granted(1, 7)
        .with_lineage_id("s")
        .with_history_epoch(u64::MAX);
    let identity_value = SubscriptionResultValue::Subscribe(identity_grant);
    let identity_bytes = encode_grant(&identity_value).expect("identity grant");
    assert_eq!(
        identity_bytes,
        hex("81098500c30101020704a17305cfffffffffffffffff")
    );
    assert_eq!(
        decode_grant(&identity_bytes).expect("opaque identity grant"),
        identity_value
    );
    let malformed_epoch = hex("81098500c30101020704a17305d0ffffffff");
    assert_refused(decode_grant(&malformed_epoch));
    let refused = SubscribeGrant::refused(
        1,
        crate::wire::WireFault::code(crate::wire::WireFaultCode::Internal),
    )
    .with_history_epoch(7);
    assert!(encode_grant(&SubscriptionResultValue::Subscribe(refused)).is_err());
}

/// Grant payloads: false marker, both `sub` and `error`, a missing
/// `sub_id`, duplicate field ids and trailing bytes are refused.
#[test]
fn grant_payload_rules_are_enforced() {
    assert_refused(decode_grant(&hex("81098200c20101")));
    assert_refused(decode_grant(&hex("81098400c30101020703d92d00")));
    assert_refused(decode_grant(&hex("810a8100c3")));
    assert_refused(decode_grant(&hex("81098300c3010000c3")));
    let mut bytes = hex("810a8200c30107");
    bytes.push(0x00);
    assert_eq!(
        decode_grant(&bytes),
        Err(SubscriptionWireError::TrailingBytes)
    );
}

/// Negative and imprecise ids are refused: a signed `sub_id` and a
/// float marker never decode into the u64 fields.
#[test]
fn signed_and_imprecise_ids_are_refused() {
    assert_refused(decode_grant(&hex("810a8200c301d007")));
    assert_refused(decode_grant(&hex("810a8200c301cb4010000000000000")));
    assert_refused(decode_push(&hex("83000301cb401000000000000002")));
}

/// Named metadata at numeric slots: string keys, a named grant
/// substitute and a named push shape are refused.
#[test]
fn named_metadata_at_numeric_slots_is_refused() {
    assert!(decode_grant(&hex(
        "82b2737562736372697074696f6e5f6772616e74c3ad736f75726365735f636f756e7401"
    ))
    .is_err());
    assert_refused(decode_push(&hex("83a470757368a56576656e74a373756201")));
}

/// Grant tagged unions are not data unions: feeding grant bytes to the
/// data reader and vice versa fails.
#[test]
fn unions_do_not_cross_decode() {
    assert_refused(decode_subscription_data(&hex("81098200c30101")));
    assert_refused(decode_grant(&hex("81008500a57573657273010002a16b032a0407")));
}

/// A valid named response/error control still stands OUTSIDE this
/// module: the grant union rejects it, proving no format bleed.
#[test]
fn named_response_control_bytes_are_not_a_grant() {
    assert_refused(decode_grant(&hex("82a372696401a474797065a4706f6e67")));
}
