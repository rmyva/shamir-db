//! Round 373 (`InsertOp.on_conflict` wire closure): the exact numeric bytes of
//! the atomic get-or-create conflict clause, pinned through the REAL Rust
//! encoder.
//!
//! - `InsertOp.on_conflict` is declaration key 4; member 1 is tombstoned, so
//!   the accepted empty-record frame contains only member 0 (`insert_into`)
//!   and member 4 (`on_conflict`). `InsertConflict.target` is key 0 and
//!   `InsertConflict.action` is key 1.
//! - `ConflictAction` is a plain derived externally tagged unit enum
//!   (`rename_all = "lowercase"`), so its numeric form is the bare
//!   declaration index: `Select` = `0x00` (`indexed_keys.rs`
//!   `serialize_unit_variant`).
//! - The skipped members (`records_idmsgpack` empty, `select: None`) stay
//!   omitted and the map header counts only the WRITTEN entries (serde's
//!   derive computes the serialized field count at runtime, so the accepted
//!   frame is fixmap2 (members 0 and 4), not fixmap5. The refusal vectors
//!   include record member 2, so their header is fixmap3 (`0x83`).
//! - Typed refusals: an unknown action id (`Select` is the only variant, so
//!   id 1 has no declaration), a NIL marker at the numeric action site and a
//!   frame truncated inside the `on_conflict` payload are all the `Decode`
//!   class of the shared contract, exactly like the plain-enum unknown-id
//!   cases of `at_tests.rs` / `ddl_op_kind_tests.rs`.

use crate::read::{FieldId, IdPath};
use crate::wire::codec::tests::derive::typed_error_contract::{self, Expected};
use crate::wire::codec::{wire_decode, wire_encode};
use crate::write::{ConflictAction, InsertConflict, InsertOp};
use crate::TableRef;

/// The accepted select-form frame (task #2196): `InsertOp { insert_into:
/// "users", records_idmsgpack: [], select: None,
/// on_conflict: Some(InsertConflict { target: [1], action: Select }) }`.
/// 16 bytes: [82 header = 1] + [00 + a5"users" = 7] + [04 + 82 00 91 91 01 01 00 = 8].
const INSERT_ONCONFLICT_SELECT: &[u8] = &[
    0x82, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x04, 0x82, 0x00, 0x91, 0x91, 0x01, 0x01, 0x00,
];

/// Unknown action id: the accepted frame with the `action` slot carrying
/// declaration id 1, which `ConflictAction` does not declare.
const INSERT_ONCONFLICT_UNKNOWN_ACTION: &[u8] = &[
    0x83, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x02, 0x91, 0xc4, 0x05, 0x81, 0xc4, 0x01, 0x01,
    0x07, 0x04, 0x82, 0x00, 0x91, 0x91, 0x01, 0x01, 0x01,
];

/// Wrong slot: the NIL marker at the numeric variant site of
/// `InsertConflict.action` (the numeric grammar wants the bare declaration
/// id; nil is serde `invalid_type` at the enum site, the `Decode` class on
/// both the Rust and the TypeScript decoder).
const INSERT_ONCONFLICT_WRONG_SLOT: &[u8] = &[
    0x83, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x02, 0x91, 0xc4, 0x05, 0x81, 0xc4, 0x01, 0x01,
    0x07, 0x04, 0x82, 0x00, 0x91, 0x91, 0x01, 0x01, 0xc0,
];

/// Truncated: the accepted frame cut INSIDE the `on_conflict` payload, after
/// the `InsertConflict` map header.
const INSERT_ONCONFLICT_TRUNCATED: &[u8] = &[
    0x83, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x02, 0x91, 0xc4, 0x05, 0x81, 0xc4, 0x01, 0x01,
    0x07, 0x04, 0x82,
];

fn insert_on_conflict_select() -> InsertOp {
    InsertOp {
        insert_into: TableRef::new("users"),
        records_idmsgpack: Vec::new(),
        select: None,
        on_conflict: Some(InsertConflict {
            target: vec![IdPath::new(vec![FieldId::new(1).unwrap()]).unwrap()],
            action: ConflictAction::Select,
        }),
    }
}

#[test]
fn insert_on_conflict_select_numeric_bytes_are_pinned_by_the_real_encoder() {
    let value = insert_on_conflict_select();
    assert_eq!(
        wire_encode(&value).unwrap(),
        INSERT_ONCONFLICT_SELECT,
        "the real encoder must pin the exact select-form bytes"
    );
    let decoded: InsertOp = wire_decode(INSERT_ONCONFLICT_SELECT).unwrap();
    assert_eq!(decoded, value);
    assert_eq!(
        wire_encode(&decoded).unwrap(),
        INSERT_ONCONFLICT_SELECT,
        "decode-then-reencode must be byte-exact"
    );
}

#[test]
fn insert_on_conflict_typed_refusals_name_the_exact_contract_class() {
    let cases: &[(&[u8], Expected)] = &[
        (INSERT_ONCONFLICT_UNKNOWN_ACTION, Expected::Decode),
        (INSERT_ONCONFLICT_WRONG_SLOT, Expected::Decode),
        (INSERT_ONCONFLICT_TRUNCATED, Expected::Decode),
    ];
    for &(bytes, expected) in cases {
        let error = wire_decode::<InsertOp>(bytes).unwrap_err();
        assert!(
            typed_error_contract::matches(&error, expected),
            "{bytes:02x?} gave {error:?}, expected {expected:?}"
        );
    }
}
