//! Numeric-wire round-trip tests for `FkAction` and the `ForeignKeyDto.on_delete`
//! / `on_update` fields (Phase D.0 / ②.2a).
//!
//! The critical invariant under test: a LEGACY `ForeignKeyDto` stored WITHOUT
//! an `on_delete` / `on_update` field MUST deserialize to `FkAction::NoAction`
//! so that existing persisted schemas do not change behavior on reload.
//!
//! `FkAction` unit variants travel as their declaration-order numeric index
//! (NoAction=0, Restrict=1, Cascade=2, SetNull=3); DTO fields keep slots
//! 0 ref_table / 1 ref_field / 2 on_delete / 3 on_update, and default actions
//! are omitted from the wire.

use crate::admin::{FkAction, ForeignKeyDto};
use shamir_types::mpack;

fn id_path(value: u64) -> crate::read::IdPath {
    crate::read::IdPath::new(vec![field_id(value)]).unwrap()
}

fn field_id(value: u64) -> crate::read::FieldId {
    crate::read::FieldId::new(value).unwrap()
}

// ── helpers ─────────────────────────────────────────────────────────────────

fn wire_bytes(v: &ForeignKeyDto) -> Vec<u8> {
    crate::wire::codec::wire_encode(v).expect("numeric serialize")
}

fn round_trip(v: &ForeignKeyDto) -> ForeignKeyDto {
    let bytes = wire_bytes(v);
    crate::wire::codec::wire_decode(&bytes).expect("numeric deserialize")
}

fn fk(ref_table: &str, on_delete: FkAction, on_update: FkAction) -> ForeignKeyDto {
    ForeignKeyDto {
        ref_table: ref_table.to_string(),
        ref_field: id_path(1),
        on_delete,
        on_update,
    }
}

// ── wire shape per variant ──────────────────────────────────────────────────

/// `NoAction` is the serde default AND must be omitted from the wire
/// (`skip_serializing_if = "FkAction::is_no_action"`).
#[test]
fn fk_no_action_omitted_from_wire() {
    let no_action = fk("parent", FkAction::NoAction, FkAction::NoAction);
    let expected = [
        0x82, 0x00, 0xa6, b'p', b'a', b'r', b'e', b'n', b't', 0x01, 0x91, 0x01,
    ];
    assert_eq!(wire_bytes(&no_action), expected);
    assert_eq!(no_action.ref_field.segments().len(), 1);
    assert_eq!(round_trip(&no_action), no_action);
}

#[test]
fn fk_restrict_wire_shape() {
    let restrict = fk("parent", FkAction::Restrict, FkAction::NoAction);
    let expected = [
        0x83, 0x00, 0xa6, b'p', b'a', b'r', b'e', b'n', b't', 0x01, 0x91, 0x01, 0x02, 0x01,
    ];
    assert_eq!(wire_bytes(&restrict), expected);
    assert_eq!(round_trip(&restrict), restrict);
}

#[test]
fn fk_cascade_wire_shape() {
    let cascade = fk("parent", FkAction::Cascade, FkAction::NoAction);
    let expected = [
        0x83, 0x00, 0xa6, b'p', b'a', b'r', b'e', b'n', b't', 0x01, 0x91, 0x01, 0x02, 0x02,
    ];
    assert_eq!(wire_bytes(&cascade), expected);
    assert_eq!(round_trip(&cascade), cascade);
}

#[test]
fn fk_set_null_wire_shape() {
    let set_null = fk("parent", FkAction::SetNull, FkAction::NoAction);
    let expected = [
        0x83, 0x00, 0xa6, b'p', b'a', b'r', b'e', b'n', b't', 0x01, 0x91, 0x01, 0x02, 0x03,
    ];
    assert_eq!(wire_bytes(&set_null), expected);
    assert_eq!(round_trip(&set_null), set_null);
}

// ── Phase ②.2a — on_update wire shape ───────────────────────────────────────

/// `on_update: Cascade` survives a numeric round-trip and appears at slot 3.
#[test]
fn fk_on_update_cascade_round_trip() {
    let on_update_cascade = fk("parent", FkAction::NoAction, FkAction::Cascade);
    let expected = [
        0x83, 0x00, 0xa6, b'p', b'a', b'r', b'e', b'n', b't', 0x01, 0x91, 0x01, 0x03, 0x02,
    ];
    assert_eq!(wire_bytes(&on_update_cascade), expected);
    assert_eq!(round_trip(&on_update_cascade), on_update_cascade);
}

/// Both actions set (on_delete=SetNull, on_update=Cascade) round-trip together.
#[test]
fn fk_both_actions_round_trip() {
    let both = fk("parent", FkAction::SetNull, FkAction::Cascade);
    let expected = [
        0x84, 0x00, 0xa6, b'p', b'a', b'r', b'e', b'n', b't', 0x01, 0x91, 0x01, 0x02, 0x03, 0x03,
        0x02,
    ];
    assert_eq!(wire_bytes(&both), expected);
    assert_eq!(round_trip(&both), both);
}

// ── backward-compat: legacy bytes WITHOUT on_delete ────────────────────────

/// Numeric omitted-actions round-trip defaults to NoAction; named-form bytes are refused.
#[test]
fn fk_numeric_omitted_actions_round_trip_and_named_form_is_refused() {
    let no_action = fk("parent", FkAction::NoAction, FkAction::NoAction);
    assert_eq!(no_action.ref_field.segments().len(), 1);
    let bytes = wire_bytes(&no_action);
    let decoded: ForeignKeyDto =
        crate::wire::codec::wire_decode(&bytes).expect("numeric deserialize");
    assert_eq!(decoded.on_delete, FkAction::NoAction);
    assert_eq!(decoded.on_update, FkAction::NoAction);

    let named = mpack!({"ref_table": "parent", "ref_field": [1]});
    let named_bytes = rmp_serde::to_vec_named(&named).unwrap();
    assert!(
        crate::wire::codec::wire_decode::<ForeignKeyDto>(&named_bytes).is_err(),
        "named form is refused by the numeric wire decoder"
    );
}

/// `FkAction::default() == NoAction` — the conservative wire default.
#[test]
fn fk_action_default_is_no_action() {
    assert_eq!(FkAction::default(), FkAction::NoAction);
}

/// `is_no_action` predicate is correct for all variants.
#[test]
fn fk_action_is_no_action_predicate() {
    assert!(FkAction::NoAction.is_no_action());
    assert!(!FkAction::Restrict.is_no_action());
    assert!(!FkAction::Cascade.is_no_action());
    assert!(!FkAction::SetNull.is_no_action());
}
