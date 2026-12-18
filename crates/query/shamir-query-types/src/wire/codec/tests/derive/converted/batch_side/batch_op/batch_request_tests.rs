//! [`BatchRequest`]-rooted numeric oracles: operation-slot keys, unknown container
//! field rejection, and the nested duplicate-alias decode cap.

use crate::batch::{BatchOp, BatchRequest, QueryEntry};
use crate::read::ScopeTable;
use crate::wire::codec::{is_wire_mode, wire_decode, wire_encode, StrictIdsError};
use crate::wire::preflight::numeric_caps::{AliasCollection, NumericPreflightError};
use crate::wire::preflight::request_decode::{decode_db_request, RequestDecodeError};
use shamir_collections::TMap;

fn entry(op: BatchOp) -> QueryEntry {
    QueryEntry {
        op,
        return_result: true,
        after: Vec::new(),
        when: None,
        abort_on_skip: false,
    }
}

/// The canonical §B.6 scope table: one `["main", Inc16 of 00..0f]` entry —
/// the top-level data-request scope fence that member 13 carries on the wire.
fn scope_table() -> Vec<ScopeTable> {
    vec![ScopeTable {
        repo: "main".into(),
        incarnation: (0..=15u8).collect(),
    }]
}

fn request_with(queries: TMap<crate::read::OpSlot, QueryEntry>) -> BatchRequest {
    BatchRequest {
        id: 0,
        name: None,
        transactional: false,
        isolation: None,
        durability: None,
        index_visibility: None,
        visibility_wait: None,
        queries,
        return_all: true,
        return_only: None,
        limits: Default::default(),
        interner_epochs: TMap::default(),
        // Top-level batch: the design-required data-request scope table at
        // member 13 (the numeric grammar pinned by EXPECTED below).
        scopes: scope_table(),
    }
}

#[test]
fn batch_request_numeric_operation_slots_round_trip() {
    let mut queries = TMap::default();
    queries.insert(crate::read::OpSlot(0), entry(BatchOp::CancelTx(7)));
    queries.insert(
        crate::read::OpSlot(1),
        entry(BatchOp::CancelCursorAdmin(crate::wire::CursorId(9))),
    );
    let value = request_with(queries);
    // Design-derived exact numeric frame (§7: `name` is a tombstoned member;
    // member id 1 is FORBIDDEN and `transactional` must stay at id 2, NOT be
    // shifted down into 1 by a skipped local name field). Hand-counted against
    // the validated oracles in `roots_side/request_tests.rs`
    // (`INNER_BATCH_NUMERIC`): ids {0, 2, 7, 8, 10, 13}, limits = 8a + ten
    // default pairs (41 body bytes), QueryEntry = {0: op, 1: true},
    // CancelTx = 89, CancelCursorAdmin = 90, CursorId is transparent.
    // Retired member 12 `result_encoding` is OMITTED (design line: tombstone
    // `BatchRequest.12 result_encoding`); §B member 13 carries the required
    // data-request scope table `[[repo,Inc]…]` = [["main", Inc16 of 00..0f]],
    // matching the canonical encoding in
    // `roots_side/write_ops/deliver_mode_tests.rs` (nested-batch subframe
    // shape). The production encoder emits exactly this frame: member 13
    // `scopes` is written whenever the typed table is nonempty, retired
    // member 12 is never written.
    const EXPECTED: &[u8] = &[
        0x86, 0x00, 0x00, // id 0 as the unsigned zero (0x00), never nil 0xc0
        0x02, 0xc2, // transactional = false (member 1 absent)
        0x07, 0x82, // queries: 2 numeric slots
        0x00, 0x82, 0x00, 0x81, 0x59, 0x07, 0x01, 0xc3, // slot 0: {0:{89:7},1:true}
        0x01, 0x82, 0x00, 0x81, 0x5a, 0x09, 0x01, 0xc3, // slot 1: {0:{90:9},1:true}
        0x08, 0xc3, // return_all = true
        0x0a, 0x8a, 0x00, 0x32, 0x01, 0x0a, 0x02, 0x1e, 0x03, 0xce, 0x00, 0xa0, 0x00, 0x00, 0x04,
        0x04, 0x05, 0xcd, 0x03, 0xe8, 0x06, 0xcd, 0x27, 0x10, 0x07, 0xce, 0x00, 0x0f, 0x42, 0x40,
        0x08, 0xce, 0x00, 0x01, 0x86, 0xa0, 0x09, 0xce, 0x00, 0x0f, 0x42, 0x40,
        0x0d, // §B member 13: scopes = [["main", Inc16]]
        0x91, 0x92, 0xa4, b'm', b'a', b'i', b'n', 0xc4, 0x10, 0x00, 0x01, 0x02, 0x03, 0x04, 0x05,
        0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e, 0x0f,
    ];
    // Numeric operation slots are keys, not dynamic string aliases.
    assert!(!EXPECTED.windows(6).any(|window| window == b"second"));
    // The numeric serializer must NOT emit a member-1 tombstone for the
    // skipped local `name` field nor shift `transactional` into id 1
    // (design §7 forbids member 1 on the wire).
    assert_eq!(wire_encode(&value).unwrap(), EXPECTED);
    assert_eq!(wire_decode::<BatchRequest>(EXPECTED).unwrap(), value);
    assert!(!is_wire_mode());
}

#[test]
fn batch_request_refuses_local_name_on_wire() {
    let mut request = request_with(TMap::default());
    request.name = Some("debug-only".into());
    // Local serialization of the local-only name is not itself forbidden
    // (no generic named `.is_err()` assumption); the wire contract is that
    // the numeric decoder rejects the member-1 frame (design §7).
    let named = rmp_serde::to_vec_named(&request).unwrap();
    assert!(!named.windows(10).any(|window| window == b"debug-only"));
    let with_local_name = [0x83, 0x00, 0x00, 0x01, 0xa1, b'x', 0x07, 0x80];
    assert!(wire_decode::<BatchRequest>(&with_local_name).is_err());
    assert!(!is_wire_mode());
}
#[test]
fn batch_request_numeric_rejects_unknown_container_field_ids() {
    // Hand-built VALID COMPLETE baseline: members {0, 2, 7, 8, 10, 13} —
    // unsigned request id 0, transactional=false, a required `queries` map
    // with one fully typed entry, return_all, the ten default limit pairs,
    // and the assigned §B scope13 table — plus exactly one unknown container
    // member in the mutation: id 14, which no design revision assigns
    // (member 13 is the assigned `scopes` slot, so it must NOT be asserted
    // unknown). Hand count of the baseline: 86 | 00 00 | 02 c2 |
    // 07 81 00 82 00 81 59 07 01 c3 | 08 c3 | 0a 8a <40> | 0d <25> =
    // 1+2+2+10+2+42+26 = 85 bytes. Positive control and mutation differ ONLY
    // in the map header (0x86 -> 0x87) and the appended {14: nil} pair.
    let mut frame = Vec::new();
    frame.push(0x86);
    frame.extend_from_slice(&[
        0x00, 0x00, // id = unsigned zero
        0x02, 0xc2, // transactional = false (member 1 forbidden)
        0x07, 0x81, // queries: one numeric slot (required member)
        0x00, 0x82, 0x00, 0x81, 0x59, 0x07, 0x01, 0xc3, // slot 0: {0:{89:7},1:true}
        0x08, 0xc3, // return_all = true
    ]);
    frame.extend_from_slice(&[0x0a, 0x8a]);
    frame.extend_from_slice(&[
        0x00, 0x32, 0x01, 0x0a, 0x02, 0x1e, 0x03, 0xce, 0x00, 0xa0, 0x00, 0x00, 0x04, 0x04, 0x05,
        0xcd, 0x03, 0xe8, 0x06, 0xcd, 0x27, 0x10, 0x07, 0xce, 0x00, 0x0f, 0x42, 0x40, 0x08, 0xce,
        0x00, 0x01, 0x86, 0xa0, 0x09, 0xce, 0x00, 0x0f, 0x42, 0x40,
    ]);
    // §B member 13: scopes = [["main", Inc16 of 00..0f]] (25 bytes).
    frame.push(0x0d);
    frame.extend_from_slice(&[
        0x91, 0x92, 0xa4, b'm', b'a', b'i', b'n', 0xc4, 0x10, 0x00, 0x01, 0x02, 0x03, 0x04, 0x05,
        0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e, 0x0f,
    ]);
    // Positive control: the complete 85-byte baseline (six members
    // {0, 2, 7, 8, 10, 13}, fixmap 0x86) is genuinely valid before the
    // mutation.
    assert_eq!(frame.len(), 85);
    assert!(wire_decode::<BatchRequest>(&frame).is_ok());
    // Mutation: ONLY the unknown member 14 is added (header 0x86 -> 0x87).
    frame[0] = 0x87;
    frame.extend_from_slice(&[0x0e, 0xc0]);
    assert!(matches!(
        wire_decode::<BatchRequest>(&frame),
        Err(StrictIdsError::Decode(_))
    ));
    assert!(!is_wire_mode());
}

#[test]
fn nested_batch_numeric_alias_cap_counts_raw_duplicate_entries() {
    // Actual numeric DATA REQUEST root through `decode_db_request` (never a
    // named-request preflight on a `BatchOp` payload): root map is
    // `{2: Execute {1: db "x", 2: BatchRequest {0: request id, 7: queries}}}`
    // — the shape of `wire/preflight/tests/request_decode_tests.rs:690-738`
    // with the stale `id: nil` replaced by the design-required unsigned
    // `0x00`. Each `queries` entry is a numeric operation-slot key plus a
    // fully typed `QueryEntry {0: {89: 7}, 1: true}` (`BatchOp::CancelTx(7)`,
    // declaration id 89; CursorId is transparent). The `queries` map header
    // for 1001 entries is map16 `de 03 e9` (1001 < 65536; `0xdd` would be
    // array32, a header-shape lie). The stream is built by hand with a loop
    // because TMap insertion would collapse duplicate keys.
    let cap = 1000usize;
    fn entry(slot: usize) -> Vec<u8> {
        let mut bytes = Vec::new();
        // Canonical shortest unsigned slot encoding (fixint / uint8 / uint16).
        if slot < 0x80 {
            bytes.push(slot as u8);
        } else if slot <= u8::MAX as usize {
            bytes.extend_from_slice(&[0xcc, slot as u8]);
        } else {
            bytes.extend_from_slice(&[0xcd, (slot >> 8) as u8, slot as u8]);
        }
        // QueryEntry {0: BatchOp::CancelTx(7) = {89: 7}, 1: true} (7 bytes).
        bytes.extend_from_slice(&[0x82, 0x00, 0x81, 0x59, 0x07, 0x01, 0xc3]);
        bytes
    }
    fn queries(count: usize) -> Vec<u8> {
        let mut bytes = Vec::new();
        if count <= u16::MAX as usize {
            bytes.push(0xde); // map16
            bytes.extend_from_slice(&(count as u16).to_be_bytes());
        } else {
            bytes.push(0xdf); // map32
            bytes.extend_from_slice(&(count as u32).to_be_bytes());
        }
        for slot in 0..count {
            bytes.extend_from_slice(&entry(slot));
        }
        bytes
    }
    fn root(batch_queries: &[u8]) -> Vec<u8> {
        // Execute payload BatchRequest = full valid member set {0, 2, 7, 8,
        // 10, 13} (fixmap 0x86, mirroring the verified EXPECTED baseline):
        // 86 | 00 00 | 02 c2 | 07 <queries> | 08 c3 | 0a 8a <40> | 0d <25>.
        let mut bytes = vec![
            0x81, 0x02, // {Execute
            0x82, 0x01, 0xa1, b'x', //   db: "x"
            0x02, 0x86, //   batch: BatchRequest, six members
            0x00, 0x00, //     id = unsigned zero
            0x02, 0xc2, //     transactional = false
            0x07, //     queries: <follows>
        ];
        bytes.extend_from_slice(batch_queries);
        bytes.extend_from_slice(&[
            0x08, 0xc3, // return_all = true
            0x0a, 0x8a, 0x00, 0x32, 0x01, 0x0a, 0x02, 0x1e, 0x03, 0xce, 0x00, 0xa0, 0x00, 0x00,
            0x04, 0x04, 0x05, 0xcd, 0x03, 0xe8, 0x06, 0xcd, 0x27, 0x10, 0x07, 0xce, 0x00, 0x0f,
            0x42, 0x40, 0x08, 0xce, 0x00, 0x01, 0x86, 0xa0, 0x09, 0xce, 0x00, 0x0f, 0x42, 0x40,
            0x0d, 0x91, 0x92, 0xa4, b'm', b'a', b'i', b'n', 0xc4, 0x10, 0x00, 0x01, 0x02, 0x03,
            0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e, 0x0f,
        ]);
        bytes
    }

    // At-cap positive control: exactly 1000 entries are accepted by BOTH the
    // raw caps preflight and the full entry point (decode_db_request orders
    // raw depth validation, then the numeric caps walker, then the strict
    // typed decode — depth checks run before cap counting).
    let at_cap = root(&queries(cap));
    assert!(
        decode_db_request(&at_cap).is_ok(),
        "at-cap 1000-entry numeric request must decode"
    );

    // Over-cap: the 1001st entry trips the alias cap with the exact numeric
    // diagnostic, observed via the public request decoder.
    let over_cap = root(&queries(cap + 1));
    match decode_db_request(&over_cap) {
        Err(RequestDecodeError::NumericCaps(NumericPreflightError::AliasCapExceeded(
            AliasCollection::Queries,
        ))) => {}
        other => panic!("expected NumericCaps(AliasCapExceeded(Queries)), got {other:?}"),
    }
    assert!(
        !is_wire_mode(),
        "wire mode must be restored after the cap error"
    );
}
