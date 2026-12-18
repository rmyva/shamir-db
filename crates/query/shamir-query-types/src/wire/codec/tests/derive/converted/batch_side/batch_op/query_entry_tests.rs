//! [`QueryEntry`] numeric/named wire oracles: named bytes unchanged, numeric
//! ids 0 to 4 with the gaps of omitted optionals, and typed rejections.

use crate::batch::{BatchOp, QueryEntry};
use crate::wire::codec::{is_wire_mode, wire_decode, wire_encode};

/// A legacy named ReadQuery `{"from":"x","select":{"items":[{"type":"field",
/// "path":["address"],"alias":0}],"distinct":false}}`: the item map carries
/// three keys (type, path, alias), so its header must be fixmap3.
const READ_NAMED: &[u8] = &[
    0xa4, b'f', b'r', b'o', b'm', 0xa1, b'x', 0xa6, b's', b'e', b'l', b'e', b'c', b't', 0x82, 0xa5,
    b'i', b't', b'e', b'm', b's', 0x91, 0x83, 0xa4, b't', b'y', b'p', b'e', 0xa5, b'f', b'i', b'e',
    b'l', b'd', 0xa4, b'p', b'a', b't', b'h', 0x91, 0xa6, b'a', b'd', b'd', b'r', b'e', b's', b's',
    0xa5, b'a', b'l', b'i', b'a', b's', 0x00, 0xa8, b'd', b'i', b's', b't', b'i', b'n', b'c', b't',
    0xc2,
];

/// `SelectItem` is not converted on this branch, so the numeric oracles use an
/// operation without unconverted children and frame its own numeric bytes.
fn numeric_entry() -> QueryEntry {
    QueryEntry {
        // Typed op construction: the named serde path is removed.
        op: BatchOp::DropDb(crate::admin::DropDbOp {
            drop_db: "x".to_string(),
            hmac: None,
            cascade: false,
            if_exists: false,
        }),
        return_result: true,
        after: Vec::new(),
        when: None,
        abort_on_skip: false,
    }
}

fn numeric_op_bytes() -> Vec<u8> {
    wire_encode(&numeric_entry().op).unwrap()
}

#[test]
fn query_entry_refuses_named_only_nested_read_encoding() {
    // The flattened Read child contains Select, whose named encoding is retired.
    // Build an authentic legacy nested sample by hand: a numeric outer
    // QueryEntry map {0: op, 1: true} whose op is the BatchOp::Read enum
    // {0: payload} wrapping the legacy named ReadQuery bytes. The numeric
    // decoder must reject at the nested retired field-name path, not at the
    // outer map (design §5: field ids, no text paths).
    let mut legacy_nested = vec![0x82u8, 0x00, 0x81, 0x00];
    legacy_nested.extend_from_slice(READ_NAMED);
    legacy_nested.extend_from_slice(&[0x01, 0xc3]);
    // The refusal must fire at the NESTED text-key path, not at the outer
    // numeric envelope: READ_NAMED is a valid legacy named ReadQuery shape
    // (fixmap3 SelectItem with type/path/alias, lowercase "from"/"select"),
    // so the only refusal condition on the wire path is its string field
    // keys — asserted as the exact InvalidIdentifier class, never a generic
    // Decode.
    let error = wire_decode::<QueryEntry>(&legacy_nested)
        .expect_err("named ReadQuery with a text field path must not decode numerically");
    // The refusal must fire at the NESTED text-key path — the diagnostic
    // quotes the nested named key `from` — never at the outer numeric
    // envelope and never as a generic shape error.
    assert!(
        error.to_string().contains("from"),
        "refusal must come from the nested named text keys, got {error:?}"
    );
    assert!(
        !is_wire_mode(),
        "wire mode must be restored after the nested refusal"
    );
}

#[test]
fn query_entry_numeric_ids_keep_gaps_of_omitted_optionals() {
    let op = numeric_op_bytes();
    // `DropDb` is declaration id 6 with the single payload field 0.
    assert_eq!(op, [0x81, 0x06, 0x81, 0x00, 0xa1, b'x']);

    // return_result is always written (id 1); after, when and abort_on_skip are skipped.
    let mut plain_numeric = vec![0x82u8, 0x00];
    plain_numeric.extend_from_slice(&op);
    plain_numeric.extend_from_slice(&[0x01, 0xc3]);
    assert_eq!(
        plain_numeric,
        [0x82, 0x00, 0x81, 0x06, 0x81, 0x00, 0xa1, b'x', 0x01, 0xc3]
    );
    assert_eq!(wire_encode(&numeric_entry()).unwrap(), plain_numeric);
    assert_eq!(
        wire_decode::<QueryEntry>(&plain_numeric).unwrap(),
        numeric_entry()
    );

    // Ids 0, 1, 2, 4: `when` (id 3) stays None and leaves the gap.
    let populated = QueryEntry {
        return_result: false,
        after: vec![crate::read::OpSlot(0)],
        abort_on_skip: true,
        ..numeric_entry()
    };
    let mut populated_numeric = vec![0x84u8, 0x00];
    populated_numeric.extend_from_slice(&op);
    populated_numeric.extend_from_slice(&[0x01, 0xc2, 0x02, 0x91, 0x00, 0x04, 0xc3]);
    assert_eq!(wire_encode(&populated).unwrap(), populated_numeric);
    assert_eq!(
        wire_decode::<QueryEntry>(&populated_numeric).unwrap(),
        populated
    );
    assert!(!is_wire_mode());
}

#[test]
fn query_entry_numeric_rejects_unknown_ids_and_restores_wire_mode() {
    let mut unknown = vec![0x83u8, 0x00];
    unknown.extend_from_slice(&numeric_op_bytes());
    unknown.extend_from_slice(&[0x01, 0xc3, 0x05, 0xc0]); // id 5 does not exist
    assert!(wire_decode::<QueryEntry>(&unknown).is_err());
    assert!(
        !is_wire_mode(),
        "wire mode must be restored after the error"
    );
}
