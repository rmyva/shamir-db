//! Shared fixtures for the ChgrpOp / ChmodOp / ChownOp access-op oracles:
//! the canonical sample builder and the reusable nested ResourceRef golden.

use crate::admin::access::ResourceRef;

pub(super) fn wire_table_ref() -> ResourceRef {
    ResourceRef::Table {
        table: ["db".into(), "main".into(), "users".into()],
    }
}

// The nested ResourceRef::Table {["db","main","users"]} golden (19 bytes),
// reused verbatim from converted/batch_side/resource_ref_tests.rs.
pub(super) const REF19: &[u8] = &[
    0x81, 0x02, 0x81, 0x00, 0x93, 0xa2, b'd', b'b', 0xa4, b'm', b'a', b'i', b'n', 0xa5, b'u', b's',
    b'e', b'r', b's',
];

// Field ids: 0 chgrp/chmod/chown, 1 group/mode/owner, 2 hmac (skip when None).
// 27 bytes; recount 1: 1 header + 1 key + 19 ref + 2 key/value + 4 key/hmac;
// recount 2: 27 tokens counted individually from the literal below.
pub(super) const CHGRP_FULL: &[u8] = &[
    0x83, 0x00, 0x81, 0x02, 0x81, 0x00, 0x93, 0xa2, b'd', b'b', 0xa4, b'm', b'a', b'i', b'n', 0xa5,
    b'u', b's', b'e', b'r', b's', 0x01, 0x03, 0x02, 0xa2, b'a', b'b',
];
// 27 bytes; recount 1: 1 + 1 + 19 + 2 + 4; recount 2: counted token by token.
pub(super) const CHOWN_FULL: &[u8] = &[
    0x83, 0x00, 0x81, 0x02, 0x81, 0x00, 0x93, 0xa2, b'd', b'b', 0xa4, b'm', b'a', b'i', b'n', 0xa5,
    b'u', b's', b'e', b'r', b's', 0x01, 0x07, 0x02, 0xa2, b'a', b'b',
];
// 29 bytes; recount 1: 1 header + 20 (key + 19-byte ref) + 4 (mode key + uint16)
// + 4 (hmac key + a2 ab); recount 2: 29 tokens counted from the literal.
pub(super) const CHMOD_FULL: &[u8] = &[
    0x83, 0x00, 0x81, 0x02, 0x81, 0x00, 0x93, 0xa2, b'd', b'b', 0xa4, b'm', b'a', b'i', b'n', 0xa5,
    b'u', b's', b'e', b'r', b's', 0x01, 0xcd, 0x01, 0xc0, 0x02, 0xa2, b'a', b'b',
];

// Derive anchors: ChgrpOp/ChmodOp/ChownOp declarations and attributes are
// admin/access.rs:91-130 (deny_unknown_fields; hmac default+skip);
// declaration-indexed struct keys are emitted by
// wire/codec/indexed_keys.rs:74-97 (IndexedStruct, eager field-count header,
// skip_field increments only the index).
