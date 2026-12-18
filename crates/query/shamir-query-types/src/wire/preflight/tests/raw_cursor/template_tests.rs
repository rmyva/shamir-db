//! Hand-built byte-literal coverage for the INSERT template walker
//! (`walk_template_storage_value`): a valid EXT+1 executable template for
//! every top-level executable `FilterValue` tag (8, 9, 10, 11, 12 — §9
//! admits 8..=12 only) and one refusal
//! per strict grammar rule — `{0: ...}` payload wrappers on tags 9–11, the
//! numeric `FnCall` discriminant, required members on RefStep / FnCall /
//! FilterExpr / Cond, single nonzero field id nav steps (scalar only — the
//! old IdPath-array step form is refused), EXT type byte and trailing-byte
//! checks, the §9 top-level executable-tag closure (8..=12 only — the
//! reactive tag 16 is refused as a top-level EXT+1 tag, but is legal inside
//! a nested `FilterValue` grammar context, covered against the production
//! numeric `walk_filter_value` entry point), and the shared
//! `MAX_RAW_WIRE_DEPTH` physical-depth ledger. Every case calls the
//! production API directly and asserts the exact result.

use crate::wire::preflight::raw_cursor::{
    read_frame, walk_filter_value, walk_template_storage_value, RawCursor, RawCursorError,
};

/// Field id 17 as a canonical bin8 storage key (`K(F)`).
const KEY17: &[u8] = &[0xc4, 0x01, 0x11];

/// Wrap one MessagePack value as a one-record template body whose sole
/// field (id 17) carries `value` as an EXT+1 executable operand.
fn template(value: &[u8]) -> Vec<u8> {
    let mut body = vec![0x81];
    body.extend_from_slice(KEY17);
    body.push(0xc7);
    body.push(u8::try_from(value.len()).expect("operand fits ext8"));
    body.push(0x01); // EXT type +1 (executable operand)
    body.extend_from_slice(value);
    body
}

#[test]
fn tag8_query_ref_template_is_accepted() {
    // $query: {8: {0: op slot 0, 1: [{0: field id 17}]}} — a reference
    // navigation step is ONE nonzero scalar field id, both members present.
    let value = &[0x81, 0x08, 0x82, 0x00, 0x00, 0x01, 0x91, 0x81, 0x00, 0x11];
    assert_eq!(walk_template_storage_value(&template(value)), Ok(()));
}

#[test]
fn nav_step_rejects_id_path_array_form() {
    // The old array step form {0: [17]} is refused: a reference navigation
    // step names ONE nonzero scalar field id, never an IdPath array.
    let value = &[
        0x81, 0x08, 0x82, 0x00, 0x00, 0x01, 0x91, 0x81, 0x00, 0x91, 0x11,
    ];
    assert_eq!(
        walk_template_storage_value(&template(value)),
        Err(RawCursorError::Malformed)
    );
}

#[test]
fn tag9_fn_call_simple_template_is_accepted() {
    // $fn: {9: {0: {0: "NOW"}}} — {0: ...} wrapper, discriminant 0 (simple).
    let value = &[0x81, 0x09, 0x81, 0x00, 0x81, 0x00, 0xa3, b'N', b'O', b'W'];
    assert_eq!(walk_template_storage_value(&template(value)), Ok(()));
}

#[test]
fn tag10_filter_expr_template_is_accepted() {
    // $expr: {10: {0: {0: op 0, 1: [{2: 1}]}}} — wrapper + both members.
    let value = &[
        0x81, 0x0a, 0x81, 0x00, 0x82, 0x00, 0x00, 0x01, 0x91, 0x81, 0x02, 0x01,
    ];
    assert_eq!(walk_template_storage_value(&template(value)), Ok(()));
}

#[test]
fn tag11_cond_template_is_accepted() {
    // $cond: {11: {0: {0: is-null([17]), 1: "yes", 2: null}}} — wrapper and
    // all three Cond members.
    let value = &[
        0x81, 0x0b, 0x81, 0x00, 0x83, 0x00, 0x81, 0x09, 0x81, 0x00, 0x91, 0x11, 0x01, 0x81, 0x05,
        0xa3, b'y', b'e', b's', 0x02, 0x00,
    ];
    assert_eq!(walk_template_storage_value(&template(value)), Ok(()));
}

#[test]
fn tag12_param_template_is_accepted() {
    // $param: {12: {0: slot 1}} — exact one-entry payload map.
    let value = &[0x81, 0x0c, 0x81, 0x00, 0x01];
    assert_eq!(walk_template_storage_value(&template(value)), Ok(()));
}

#[test]
fn tag16_top_level_reactive_operand_is_refused() {
    // §9: EXT+1 top-level executable operands admit tags 8..=12 ONLY; the
    // reactive tag 16 is refused before mutation (the production walker and
    // the typed template validator agree), so no valid top-level tag-16
    // template exists on this wire.
    let value = &[0x81, 0x10, 0x81, 0x00, 0x00];
    assert_eq!(
        walk_template_storage_value(&template(value)),
        Err(RawCursorError::Malformed)
    );
}

#[test]
fn tag16_reactive_nested_filter_value_is_accepted() {
    // The reactive tag 16 is a legal FilterValue in a nested grammar
    // context: {6: [{16: {0: event 0}}]} — a tag-6 array element wrapping
    // the reactive payload (event selector index 0..=3) — walked through
    // the production numeric entry point, consuming the whole body.
    let body = &[0x81, 0x06, 0x91, 0x81, 0x10, 0x81, 0x00, 0x00];
    let mut cursor = RawCursor::new(body);
    assert_eq!(walk_filter_value(&mut cursor, 0), Ok(()));
    assert_eq!(cursor.position(), body.len());
}

#[test]
fn tag16_nested_filter_value_rejects_event_selector_out_of_range() {
    // The reactive payload {0: event} admits selector indexes 0..=3 only;
    // the same nested shape with selector 4 is refused.
    let body = &[0x81, 0x06, 0x91, 0x81, 0x10, 0x81, 0x00, 0x04];
    let mut cursor = RawCursor::new(body);
    assert_eq!(
        walk_filter_value(&mut cursor, 0),
        Err(RawCursorError::Malformed)
    );
}

#[test]
fn nested_filter_value_rejects_nesting_past_max_raw_wire_depth() {
    // Physical depth ledger at the raw `FilterValue` root: a value built as
    // N nested {6: [...]} element-wise FilterValues ending in the reactive
    // leaf {16: {0: 0}} occupies 2N container levels for the tag-6
    // envelopes/arrays plus 2 for the tag-16 envelope and its payload map.
    // At N = 127 that is exactly MAX_RAW_WIRE_DEPTH (= 256): accepted with
    // the whole body consumed; at N = 128 the walk must fail with
    // DepthExceeded. No EXT envelope is involved.
    let deep = |wrappers: usize| -> Vec<u8> {
        let mut body = Vec::new();
        for _ in 0..wrappers {
            body.extend_from_slice(&[0x81, 0x06, 0x91]); // {6: [ ... ]}
        }
        // innermost leaf: the allowed nested reactive value {16: {0: 0}}
        body.extend_from_slice(&[0x81, 0x10, 0x81, 0x00, 0x00]);
        body
    };
    // 127 wrappers x 2 levels + tag-16 envelope + payload map = 256.
    let deep127 = deep(127);
    let mut cursor = RawCursor::new(&deep127);
    assert_eq!(walk_filter_value(&mut cursor, 0), Ok(()));
    assert_eq!(cursor.position(), deep127.len());
    // 128 wrappers push the leaf payload map past the bound: DepthExceeded.
    let deep128 = deep(128);
    let mut cursor = RawCursor::new(&deep128);
    assert_eq!(
        walk_filter_value(&mut cursor, 0),
        Err(RawCursorError::DepthExceeded)
    );
}

#[test]
fn ref_step_requires_both_members() {
    // {8: {0: op slot}} only — the steps member is required.
    let value = &[0x81, 0x08, 0x81, 0x00, 0x00];
    assert_eq!(
        walk_template_storage_value(&template(value)),
        Err(RawCursorError::Malformed)
    );
}

#[test]
fn ref_step_requires_op_slot_member() {
    // {8: {1: []}} only — the op-slot member 0 is required alongside steps.
    let value = &[0x81, 0x08, 0x81, 0x01, 0x90];
    assert_eq!(
        walk_template_storage_value(&template(value)),
        Err(RawCursorError::Malformed)
    );
}

#[test]
fn fn_call_rejects_malformed_payload_wrapper() {
    // Tag 9 payload must be the one-entry {0: ...} wrapper, not a two-entry
    // map.
    let value = &[0x81, 0x09, 0x82, 0x00, 0x00, 0xa3, b'N', b'O', b'W'];
    assert_eq!(
        walk_template_storage_value(&template(value)),
        Err(RawCursorError::Malformed)
    );
}

#[test]
fn fn_call_rejects_unknown_discriminant() {
    // The FnCall discriminant map admits only keys 0 (simple) and 1
    // (complex); 5 is refused.
    let value = &[0x81, 0x09, 0x81, 0x00, 0x81, 0x05, 0xa3, b'N', b'O', b'W'];
    assert_eq!(
        walk_template_storage_value(&template(value)),
        Err(RawCursorError::Malformed)
    );
}

#[test]
fn filter_expr_rejects_malformed_payload_wrapper() {
    // Tag 10 payload must be the one-entry {0: ...} wrapper, not a two-entry
    // map (this wrapper check lives in walk_filter_expr, distinct from the
    // tag 9 and tag 11 checks).
    let value = &[0x81, 0x0a, 0x82, 0x00, 0x00, 0x01, 0x90];
    assert_eq!(
        walk_template_storage_value(&template(value)),
        Err(RawCursorError::Malformed)
    );
}

#[test]
fn cond_rejects_malformed_payload_wrapper() {
    // Tag 11 payload must be the one-entry {0: ...} wrapper, not a two-entry
    // map (this wrapper check lives in walk_cond).
    let value = &[0x81, 0x0b, 0x82, 0x00, 0x00, 0x02, 0x00];
    assert_eq!(
        walk_template_storage_value(&template(value)),
        Err(RawCursorError::Malformed)
    );
}

#[test]
fn fn_call_complex_requires_name_member() {
    // Discriminant 1 (complex) with only the args member — name is required.
    let value = &[0x81, 0x09, 0x81, 0x00, 0x81, 0x01, 0x81, 0x01, 0x90];
    assert_eq!(
        walk_template_storage_value(&template(value)),
        Err(RawCursorError::Malformed)
    );
}

#[test]
fn filter_expr_requires_args_member() {
    // Wrapper {0: {0: op index}} only — args member 1 is required.
    let value = &[0x81, 0x0a, 0x81, 0x00, 0x81, 0x00, 0x00];
    assert_eq!(
        walk_template_storage_value(&template(value)),
        Err(RawCursorError::Malformed)
    );
}

#[test]
fn cond_requires_else_member() {
    // Wrapper {0: {0: filter, 1: then}} only — else member 2 is required.
    let value = &[
        0x81, 0x0b, 0x81, 0x00, 0x82, 0x00, 0x81, 0x09, 0x81, 0x00, 0x91, 0x11, 0x01, 0x81, 0x05,
        0xa3, b'y', b'e', b's',
    ];
    assert_eq!(
        walk_template_storage_value(&template(value)),
        Err(RawCursorError::Malformed)
    );
}

#[test]
fn nav_step_rejects_zero_field_id() {
    // A reference field navigation step is ONE nonzero field id; {0: 0} is
    // refused.
    let value = &[0x81, 0x08, 0x82, 0x00, 0x00, 0x01, 0x91, 0x81, 0x00, 0x00];
    assert_eq!(
        walk_template_storage_value(&template(value)),
        Err(RawCursorError::Malformed)
    );
}

#[test]
fn ext_operand_rejects_wrong_type_byte() {
    // EXT type +2 is not an executable operand (only +1 is admitted).
    let mut body = vec![0x81];
    body.extend_from_slice(KEY17);
    body.extend_from_slice(&[0xc7, 0x05, 0x02, 0x81, 0x0c, 0x81, 0x00, 0x01]);
    assert_eq!(
        walk_template_storage_value(&body),
        Err(RawCursorError::Malformed)
    );
}

#[test]
fn ext_operand_rejects_trailing_payload_bytes() {
    // Six declared payload bytes around a five-byte operand — the trailing
    // byte is refused before any staging.
    let mut body = vec![0x81];
    body.extend_from_slice(KEY17);
    body.extend_from_slice(&[0xc7, 0x06, 0x01, 0x81, 0x0c, 0x81, 0x00, 0x01, 0x00]);
    assert_eq!(
        walk_template_storage_value(&body),
        Err(RawCursorError::Malformed)
    );
}

#[test]
fn ext_operand_rejects_non_executable_top_level_tag() {
    // Literal-key tag 13 is not an executable operand tag (8..=12 only);
    // the declared ext8 length covers exactly the three payload bytes.
    let mut body = vec![0x81];
    body.extend_from_slice(KEY17);
    body.extend_from_slice(&[0xc7, 0x03, 0x01, 0x81, 0x0d, 0x11]);
    assert_eq!(
        walk_template_storage_value(&body),
        Err(RawCursorError::Malformed)
    );
}

#[test]
fn field_ref_nested_filter_value_rejects_zero_id_path_segment() {
    // The $ref tag 7 is a legal nested FilterValue; its FieldTarget payload
    // is the {0: id-path} form, and a zero IdPath segment is refused by the
    // strict FieldTarget grammar (FieldId is nonzero on the wire).
    let body = &[0x81, 0x07, 0x81, 0x00, 0x91, 0x00];
    let mut cursor = RawCursor::new(body);
    assert_eq!(
        walk_filter_value(&mut cursor, 0),
        Err(RawCursorError::Malformed)
    );
}

#[test]
fn field_ref_nested_filter_value_is_accepted() {
    // The $ref tag 7 carries the {0: [field id]} FieldTarget payload; walked
    // through the production numeric entry point, consuming the whole body.
    let body = &[0x81, 0x07, 0x81, 0x00, 0x91, 0x11];
    let mut cursor = RawCursor::new(body);
    assert_eq!(walk_filter_value(&mut cursor, 0), Ok(()));
    assert_eq!(cursor.position(), body.len());
}

#[test]
fn field_ref_output_slot_target_is_accepted() {
    // The FieldTarget payload {0: 5} names output slot 5 (field-id-wire.md
    // row 2); the raw layer accepts the target structurally via
    // walk_field_target, consuming the whole body.
    let body = &[0x81, 0x07, 0x81, 0x00, 0x81, 0x00, 0x05];
    let mut cursor = RawCursor::new(body);
    assert_eq!(walk_filter_value(&mut cursor, 0), Ok(()));
    assert_eq!(cursor.position(), body.len());
}

#[test]
fn field_ref_record_identity_target_is_accepted() {
    // The FieldTarget payload {1: nil} is the record-identity target
    // (field-id-wire.md row 3); structurally legal at the raw layer,
    // consuming the whole body.
    let body = &[0x81, 0x07, 0x81, 0x00, 0x81, 0x01, 0xc0];
    let mut cursor = RawCursor::new(body);
    assert_eq!(walk_filter_value(&mut cursor, 0), Ok(()));
    assert_eq!(cursor.position(), body.len());
}

#[test]
fn tag16_reactive_nested_in_cond_value_compare_is_accepted() {
    // The reactive tag 16 is a real nested `FilterValue` operand in a legal
    // read/filter context: {11: {0: {23: {0: {16: {0: 0}}, 1: 0, 2: {2: 1}}},
    // 1: {2: 1}, 2: 0}} — Cond.condition is Filter::ValueCompare whose LEFT
    // operand is the reactive value. `walk_cond` expects its payload already
    // wrapped in the one-entry {0: Cond} map, so the tag-11 payload is the
    // {0: ...} wrapper followed by the three-member Cond map; walked by the
    // production numeric entry point, consuming the whole body.
    let body = &[
        0x81, 0x0b, 0x81, 0x00, 0x83, 0x00, 0x81, 0x17, 0x83, 0x00, 0x81, 0x10, 0x81, 0x00, 0x00,
        0x01, 0x00, 0x02, 0x81, 0x02, 0x01, 0x01, 0x81, 0x02, 0x01, 0x02, 0x00,
    ];
    let mut cursor = RawCursor::new(body);
    assert_eq!(walk_filter_value(&mut cursor, 0), Ok(()));
    assert_eq!(cursor.position(), body.len());
}

#[test]
fn tag16_nested_cond_value_compare_rejects_event_selector_out_of_range() {
    // The reactive payload {0: event} admits selector indexes 0..=3 only;
    // the same legal read-context Cond shape with selector 4 is refused.
    let body = &[
        0x81, 0x0b, 0x81, 0x00, 0x83, 0x00, 0x81, 0x17, 0x83, 0x00, 0x81, 0x10, 0x81, 0x00, 0x04,
        0x01, 0x00, 0x02, 0x81, 0x02, 0x01, 0x01, 0x81, 0x02, 0x01, 0x02, 0x00,
    ];
    let mut cursor = RawCursor::new(body);
    assert_eq!(
        walk_filter_value(&mut cursor, 0),
        Err(RawCursorError::Malformed)
    );
}

#[test]
fn tag16_payload_map_depth_ledger_boundary() {
    // Physical-depth boundary for the tag-16 payload map's `enter_level`
    // charge: the cursor is positioned after 255 consumed one-element array
    // headers, so `walk_filter_value(cursor, 255)` places the tag-16
    // ENVELOPE at physical depth 256 (still within the bound) and its
    // payload map at 257 — only the payload map's own enter_level charge can
    // refuse this body.
    let body = |headers: usize| -> Vec<u8> {
        let mut bytes = vec![0x91; headers];
        bytes.extend_from_slice(&[0x81, 0x10, 0x81, 0x00, 0x00]);
        bytes
    };
    let deep = body(255);
    let mut cursor = RawCursor::new(&deep);
    for _ in 0..255 {
        assert_eq!(read_frame(&mut cursor).map(|_| ()), Ok(()));
    }
    assert_eq!(
        walk_filter_value(&mut cursor, 255),
        Err(RawCursorError::DepthExceeded),
        "payload map at physical depth 257 refused"
    );

    // Positive boundary at parent depth 254: the envelope occupies 255 and
    // the payload map exactly 256 — accepted, consuming the whole body.
    let shallow = body(254);
    let mut cursor = RawCursor::new(&shallow);
    for _ in 0..254 {
        assert_eq!(read_frame(&mut cursor).map(|_| ()), Ok(()));
    }
    assert_eq!(walk_filter_value(&mut cursor, 254), Ok(()));
    assert_eq!(cursor.position(), shallow.len());
}

/// Wrap one Filter byte string in a legal `Cond` context for the template
/// walker: {11: {0: <filter>, 1: {2: 1}, 2: 0}} — then/else always present,
/// so any refusal below is attributable to the Filter itself.
fn cond_with_filter(filter: &[u8]) -> Vec<u8> {
    let mut value = vec![0x81, 0x0b, 0x81, 0x00, 0x83, 0x00];
    value.extend_from_slice(filter);
    value.extend_from_slice(&[0x01, 0x81, 0x02, 0x01, 0x02, 0x00]);
    value
}

#[test]
fn id_path_field_target_rejects_zero_segment() {
    // FieldId is nonzero: the bare IdPath array target [0] is refused.
    let zero = &[0x81, 0x00, 0x82, 0x00, 0x91, 0x00, 0x01, 0x81, 0x02, 0x01];
    assert_eq!(
        walk_template_storage_value(&template(&cond_with_filter(zero))),
        Err(RawCursorError::Malformed)
    );
    // Positive control: a two-segment nonzero IdPath target is accepted.
    let nonzero = &[
        0x81, 0x00, 0x82, 0x00, 0x92, 0x11, 0x12, 0x01, 0x81, 0x02, 0x01,
    ];
    assert_eq!(
        walk_template_storage_value(&template(&cond_with_filter(nonzero))),
        Ok(())
    );
}

#[test]
fn filter_variant_families_require_declared_members() {
    // One omission case per structurally distinct Filter payload family /
    // required bitmask: each hand-built filter omits exactly one REQUIRED
    // member and must be refused, including the families whose other members
    // are omittable (Fts mode, VectorSimilarity k, Computed cmp).
    let refusals: &[(&str, &[u8])] = &[
        // Eq (0..=5, 22): {0: target} only — member 1 required.
        ("Eq missing value", &[0x81, 0x00, 0x81, 0x00, 0x91, 0x11]),
        // Like (6..=8): {0: target} only — member 1 required.
        (
            "Like missing pattern",
            &[0x81, 0x06, 0x81, 0x00, 0x91, 0x11],
        ),
        // IsNull (9, 10, 17, 18): empty payload — member 0 required.
        ("IsNull missing target", &[0x81, 0x09, 0x80]),
        // In (11, 12, 14, 15): {0: target} only — member 1 required.
        ("In missing values", &[0x81, 0x0b, 0x81, 0x00, 0x91, 0x11]),
        // Contains (13): {0: target} only — member 1 required.
        (
            "Contains missing value",
            &[0x81, 0x0d, 0x81, 0x00, 0x91, 0x11],
        ),
        // Between (16): {0: target, 1: from} only — member 2 required.
        (
            "Between missing to",
            &[0x81, 0x10, 0x82, 0x00, 0x91, 0x11, 0x01, 0x81, 0x02, 0x01],
        ),
        // And (19, 20): empty payload — member 0 required.
        ("And missing filters", &[0x81, 0x13, 0x80]),
        // Not (21): empty payload — member 0 required.
        ("Not missing filter", &[0x81, 0x15, 0x80]),
        // ValueCompare (23): {0: left, 1: op} only — member 2 required.
        (
            "ValueCompare missing right",
            &[0x81, 0x17, 0x82, 0x00, 0x81, 0x02, 0x01, 0x01, 0x00],
        ),
        // Fts (24): {0: target} only — query member 1 required; mode (2) is
        // optional (serde default) and covered by the accept cases below.
        ("Fts missing query", &[0x81, 0x18, 0x81, 0x00, 0x91, 0x11]),
        // VectorSimilarity (25): {0: target, 1: query} only — k (2) required.
        (
            "VectorSimilarity missing k",
            &[0x81, 0x19, 0x82, 0x00, 0x91, 0x11, 0x01, 0x90],
        ),
        // Computed (26): {0: expr_op, 1: target} only — cmp (3) and value
        // (4) required; expr_args (2) stays optional.
        (
            "Computed missing cmp",
            &[0x81, 0x1a, 0x82, 0x00, 0xa1, 0x78, 0x01, 0x91, 0x11],
        ),
    ];
    for (name, filter) in refusals {
        assert_eq!(
            walk_template_storage_value(&template(&cond_with_filter(filter))),
            Err(RawCursorError::Malformed),
            "{name}: omitted required member must be refused"
        );
    }

    // Positive controls: the omittable members really are optional — each
    // family is accepted with only its required members present.
    // Fts minimal (explicit mode): {0: [17], 1: "q", 2: "m"} (limit omitted).
    let fts = &[
        0x81, 0x18, 0x83, 0x00, 0x91, 0x11, 0x01, 0xa1, 0x71, 0x02, 0xa1, 0x6d,
    ];
    assert_eq!(
        walk_template_storage_value(&template(&cond_with_filter(fts))),
        Ok(())
    );
    // Fts absent mode: {0: [17], 1: "q"} — mode (2) is a serde-default
    // optional member; the absent form is accepted alongside the explicit
    // minimal case above.
    let fts_absent_mode = &[0x81, 0x18, 0x82, 0x00, 0x91, 0x11, 0x01, 0xa1, 0x71];
    assert_eq!(
        walk_template_storage_value(&template(&cond_with_filter(fts_absent_mode))),
        Ok(())
    );
    // VectorSimilarity minimal: {0: [17], 1: [1.0f32], 2: k=1}.
    let vector = &[
        0x81, 0x19, 0x83, 0x00, 0x91, 0x11, 0x01, 0x91, 0xca, 0x3f, 0x80, 0x00, 0x00, 0x02, 0x01,
    ];
    assert_eq!(
        walk_template_storage_value(&template(&cond_with_filter(vector))),
        Ok(())
    );
    // Computed minimal: {0: "x", 1: [17], 3: "=", 4: {2: 1}} (expr_args
    // omitted).
    let computed = &[
        0x81, 0x1a, 0x84, 0x00, 0xa1, 0x78, 0x01, 0x91, 0x11, 0x03, 0xa1, 0x3d, 0x04, 0x81, 0x02,
        0x01,
    ];
    assert_eq!(
        walk_template_storage_value(&template(&cond_with_filter(computed))),
        Ok(())
    );
}
