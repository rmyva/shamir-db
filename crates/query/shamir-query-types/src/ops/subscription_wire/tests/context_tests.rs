//! Oracles for the request-directed grant slot reader
//! ([`GrantSlot`] / [`check_grant`]): type evidence retained until
//! checked; lookalikes and mismatches refused.

use crate::ops::subscription_wire::{
    check_grant, decode_grant, CheckedGrant, ExpectedGrant, GrantSlot, SubscribeGrant,
};

fn subscribe_expectation(sources_count: u64) -> ExpectedGrant {
    ExpectedGrant::Subscribe { sources_count }
}

fn unsubscribe_expectation(sub_id: u64) -> ExpectedGrant {
    ExpectedGrant::Unsubscribe { sub_id }
}

/// An activated subscribe grant passes with the exact sources count.
#[test]
fn granted_subscribe_slot_passes() {
    let granted = decode_active_hex();
    let slot = GrantSlot::new("s", &granted, subscribe_expectation(1));
    let checked = slot.read().expect("granted slot");
    assert_eq!(
        checked,
        CheckedGrant::Subscribe(SubscribeGrant::granted(1, 7))
    );
    assert_eq!(checked.sub(), Some(7));
    assert_eq!(checked.unsubscribed_sub_id(), None);
}

/// A per-alias cap refusal passes as a subscribe grant without an id.
#[test]
fn refused_subscribe_slot_passes_without_id() {
    let checked = GrantSlot::new("s", &decode_cap_hex(), subscribe_expectation(1))
        .read()
        .expect("refused slot");
    let CheckedGrant::Subscribe(grant) = &checked else {
        panic!("expected tag 9");
    };
    assert_eq!(grant.sub, None);
    assert!(grant.error.is_some());
}

/// The unsubscribe slot echoes the ORIGINAL unsigned id, including
/// u64::MAX.
#[test]
fn unsubscribe_slot_echoes_the_original_id() {
    let max_unsub = decode_max_unsub_hex();
    let checked = GrantSlot::new("u", &max_unsub, unsubscribe_expectation(u64::MAX))
        .read()
        .expect("unsubscribe slot");
    assert_eq!(checked.unsubscribed_sub_id(), Some(u64::MAX));
    assert_eq!(checked.sub(), None);
}

/// A sources-count mismatch between the executed op and the grant is
/// refused (count mismatch).
#[test]
fn sources_count_mismatch_is_refused() {
    let active = decode_active_hex();
    let slot = GrantSlot::new("s", &active, subscribe_expectation(3));
    let error = slot.read().expect_err("count mismatch");
    assert!(matches!(
        error,
        crate::ops::subscription_wire::SubscriptionWireError::ExpectationMismatch(_)
    ));
}

/// An unsubscribe grant at a subscribe slot (and vice versa) is
/// refused; a wrong echo id is refused.
#[test]
fn kind_and_id_mismatches_are_refused() {
    let value = decode_grant(&decode_max_unsub_hex()).expect("decode");
    assert!(check_grant(subscribe_expectation(1), &value).is_err());
    let value = decode_grant(&decode_active_hex()).expect("decode");
    assert!(check_grant(unsubscribe_expectation(7), &value).is_err());
    let value = decode_grant(&decode_unsub_hex()).expect("decode");
    assert!(check_grant(unsubscribe_expectation(9), &value).is_err());
}

/// Row data that merely looks like a grant (`{sub: 7}`) is refused at
/// the union boundary: string keys are not grant tags.
#[test]
fn data_lookalike_never_registers() {
    let lookalike = hex("81a3737562 07".replace(' ', "").as_str());
    assert!(decode_grant(&lookalike).is_err());
    let row_map = hex("81a130a1 78".replace(' ', "").as_str());
    assert!(decode_grant(&row_map).is_err());
}

/// The named substitute bytes are refused by the typed union reader.
#[test]
fn named_substitute_is_refused() {
    let named = hex(NAMED_GRANT_HEX);
    assert!(decode_grant(&named).is_err());
}

/// A `QueryResult` value of an ordinary Call (empty object) is not a
/// grant; the union reader refuses rather than reinterpreting.
#[test]
fn call_row_values_are_not_grants() {
    assert!(decode_grant(&hex("80")).is_err());
    assert!(decode_grant(&hex("810901")).is_err());
}

fn decode_active_hex() -> Vec<u8> {
    hex(GRANT_ACTIVE_HEX)
}

fn decode_cap_hex() -> Vec<u8> {
    hex(GRANT_CAP_HEX)
}

fn decode_unsub_hex() -> Vec<u8> {
    hex(UNSUBSCRIBE_GRANT_HEX)
}

fn decode_max_unsub_hex() -> Vec<u8> {
    hex(UNSUBSCRIBE_MAX_HEX)
}

fn hex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).expect("test hex literal"))
        .collect()
}

/// §2 active grant `{9: {0: true, 1: 1, 2: 7}}`.
const GRANT_ACTIVE_HEX: &str = "81098300c301010207";
/// §2 cap refusal: `{9: {0: true, 1: 1, 3: {0: 10}}}` — the typed
/// WireFault map (code 10, internal) of the committed
/// `subresultvalue-grant-cap-refusal` vector; the string-error twin is
/// refused by the typed reader (see `named_substitute_is_refused`).
const GRANT_CAP_HEX: &str = "81098300c301010381000a";
/// §2 unsubscribe 7.
const UNSUBSCRIBE_GRANT_HEX: &str = "810a8200c30107";
/// §2 unsubscribe u64::MAX.
const UNSUBSCRIBE_MAX_HEX: &str = "810a8200c301cfffffffffffffffff";
/// §1 named grant twin (string-keyed, refused by the typed reader).
const NAMED_GRANT_HEX: &str =
    "82b2737562736372697074696f6e5f6772616e74c3ad736f75726365735f636f756e7401";
