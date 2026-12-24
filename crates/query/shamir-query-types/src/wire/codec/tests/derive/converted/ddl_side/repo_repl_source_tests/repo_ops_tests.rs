//! Numeric wire oracles for `CreateRepoOp` and `AlterRepoOp`
//! (`src/admin/types/db/catalogue/repo_ops.rs`; both plain derived serde,
//! `deny_unknown_fields`, verdict `indexed`), including the nested
//! hand-written `DurabilityOverride` forms.
//!
//! Member ids follow declaration order.
//! CreateRepoOp: 0=create_repo, 1=engine (skip `None`), 2=path (skip
//! `None`), 3=tables (skip empty), 4=if_not_exists (skip `false`),
//! 5=durability (skip `None`).
//! AlterRepoOp: 0=alter_repo, 1=durability (skip `None`).
//!
//! `DurabilityOverride` (plain derived serde, `deny_unknown_fields`) is
//! indexed under the same adapter: 0=wal_commit, 1=wal_retention_max_bytes
//! (via `nonzero_u64_wire`: decimal STRING on the wire, `serialize_some`),
//! 2=on_wal_retention_exceeded, 3=replication_serve. Its nested enums are
//! plain derived `snake_case` unit enums, i.e. declaration-index u64s:
//! WalCommitTier 0=Buffered/1=Synced, RetentionOverflow
//! 0=RefuseWrites/1=DeclareGap, ReplicationServe 0=Durable/1=CompletedReseed.
//! NOTE: no prior converted oracle pins `DurabilityOverride` bytes as
//! literals (`roots_side/response_tests.rs` carries no such literal); these
//! bytes are hand-derived from the plain-derived rules above.
//!
//! INTEGER WIDTHS: N/A — neither op declares a serialized numeric integer
//! field (CreateRepoOp's `if_not_exists` is a bool; the only numeric knob,
//! `DurabilityOverride.wal_retention_max_bytes`, intentionally serializes
//! as a DECIMAL STRING via `nonzero_u64_wire`, never as numeric MessagePack
//! widths — the u64::MAX decimal-string extreme is pinned at
//! `ALTER_DURABILITY_U64_MAX`).

use crate::admin::{AlterRepoOp, CreateRepoOp};
use crate::durability::{DurabilityOverride, ReplicationServe, RetentionOverflow, WalCommitTier};
use crate::wire::codec::tests::derive::typed_error_contract::{self, Expected};
use crate::wire::codec::{wire_decode, wire_encode, StrictIdsError};

// 4 bytes; recount 1: 1 header + 3 (id0: a1+1); recount 2: 1+3=4.
const CREATE_MINIMAL: &[u8] = &[0x81, 0x00, 0xa1, b'r'];
// 8 bytes; recount 1: 1 header + 3 (id0) + 4 (id3: 91 a1+1); recount 2: 1+3+4=8.
const CREATE_TABLES: &[u8] = &[0x82, 0x00, 0xa1, b'r', 0x03, 0x91, 0xa1, b't'];
// 6 bytes; recount 1: 1 header + 3 (id0) + 2 (id4: c3); recount 2: 1+3+2=6.
const CREATE_IF_NOT_EXISTS: &[u8] = &[0x82, 0x00, 0xa1, b'r', 0x04, 0xc3];
// 20 bytes; recount 1: 1 header + 3 (id0) + 5 (id1: a3+3) + 3 (id2: a1+1)
// + 4 (id3: 91 a1+1) + 2 (id4: c3) + 2 (id5: fixmap0 durability default);
// recount 2: 1+3+5+3+4+2+2=20.
const CREATE_FULL: &[u8] = &[
    0x86, //
    0x00, 0xa1, b'r', // create_repo: "r"
    0x01, 0xa3, b'm', b'e', b'm', // engine: Some("mem")
    0x02, 0xa1, b'p', // path: Some("p")
    0x03, 0x91, 0xa1, b't', // tables: ["t"]
    0x04, 0xc3, // if_not_exists: true
    0x05, 0x80, // durability: Some(DurabilityOverride::default())
];

// 18 bytes; recount 1: 1 outer fixmap2 header + 3 (id0: key + a1 + "r")
// + 1 (the id5 map key itself) + 13 (the id5 value: inner fixmap4 header 1
// + id0 pair 2 (Synced) + id1 pair 6 (a4 + "1024") + id2 pair 2
// (DeclareGap) + id3 pair 2 (CompletedReseed)); recount 2:
// 1 + 3 + 1 + (1 + 2 + 6 + 2 + 2 = 13) = 18.
const CREATE_DURABILITY_FULL: &[u8] = &[
    0x82, //
    0x00, 0xa1, b'r', //
    0x05, 0x84, //
    0x00, 0x01, // wal_commit: Some(Synced) = index 1
    0x01, 0xa4, b'1', b'0', b'2', b'4', // wal_retention_max_bytes: "1024"
    0x02, 0x01, // on_wal_retention_exceeded: Some(DeclareGap) = index 1
    0x03, 0x01, // replication_serve: Some(CompletedReseed) = index 1
];

// 6 bytes; recount 1: 1 header + 3 (id0) + 2 (id1: fixmap0); recount 2: 1+3+2=6.
const ALTER_WITH_DEFAULT_DURABILITY: &[u8] = &[0x82, 0x00, 0xa1, b'r', 0x01, 0x80];

// 28 bytes; recount 1: 1 header + 3 (id0) + 24 (id1: inner fixmap1 with
// id1 = b4 + 20 ASCII digits of u64::MAX); recount 2: 1+3+
// (1 + 2 + 21 = 24) = 28.
const ALTER_DURABILITY_U64_MAX: &[u8] = &[
    0x82, //
    0x00, 0xa1, b'r', //
    0x01, 0x81, //
    0x01, 0xb4, b'1', b'8', b'4', b'4', b'6', b'7', b'4', b'4', b'0', b'7', b'3', b'7', b'0', b'9',
    b'5', b'5', b'1', b'6', b'1', b'5', // "18446744073709551615"
];

fn base() -> CreateRepoOp {
    CreateRepoOp {
        create_repo: "r".into(),
        engine: None,
        path: None,
        tables: Vec::new(),
        if_not_exists: false,
        durability: None,
    }
}

#[test]
fn create_repo_op_has_exact_numeric_bytes() {
    let cases: [(CreateRepoOp, &[u8]); 5] = [
        (base(), CREATE_MINIMAL),
        (
            CreateRepoOp {
                tables: vec!["t".into()],
                ..base()
            },
            CREATE_TABLES,
        ),
        (
            CreateRepoOp {
                if_not_exists: true,
                ..base()
            },
            CREATE_IF_NOT_EXISTS,
        ),
        (
            CreateRepoOp {
                create_repo: "r".into(),
                engine: Some("mem".into()),
                path: Some("p".into()),
                tables: vec!["t".into()],
                if_not_exists: true,
                durability: Some(DurabilityOverride::default()),
            },
            CREATE_FULL,
        ),
        (
            CreateRepoOp {
                create_repo: "r".into(),
                engine: None,
                path: None,
                tables: Vec::new(),
                if_not_exists: false,
                durability: Some(DurabilityOverride {
                    wal_commit: Some(WalCommitTier::Synced),
                    wal_retention_max_bytes: Some(std::num::NonZeroU64::new(1024).unwrap()),
                    on_wal_retention_exceeded: Some(RetentionOverflow::DeclareGap),
                    replication_serve: Some(ReplicationServe::CompletedReseed),
                    ..Default::default()
                }),
            },
            CREATE_DURABILITY_FULL,
        ),
    ];
    assert_eq!(cases.len(), 5);
    for (value, golden) in cases {
        assert_eq!(wire_encode(&value).unwrap(), golden, "{golden:02x?}");
        assert_eq!(wire_decode::<CreateRepoOp>(golden).unwrap(), value);
    }
    // Decode holes: engine/path/tables/if_not_exists/durability all absent
    // → defaults (None / empty / false / None), compared against an
    // independently built `base()` (the `cases` array was moved by the loop).
    let decoded = wire_decode::<CreateRepoOp>(CREATE_MINIMAL).unwrap();
    assert_eq!(decoded, base());
}

#[test]
fn alter_repo_op_has_exact_numeric_bytes() {
    let with_default = AlterRepoOp {
        alter_repo: "r".into(),
        durability: Some(DurabilityOverride::default()),
    };
    assert_eq!(
        wire_encode(&with_default).unwrap(),
        ALTER_WITH_DEFAULT_DURABILITY
    );
    assert_eq!(
        wire_decode::<AlterRepoOp>(ALTER_WITH_DEFAULT_DURABILITY).unwrap(),
        with_default
    );

    let u64_max = AlterRepoOp {
        alter_repo: "r".into(),
        durability: Some(DurabilityOverride {
            wal_retention_max_bytes: Some(std::num::NonZeroU64::new(u64::MAX).unwrap()),
            ..DurabilityOverride::default()
        }),
    };
    assert_eq!(wire_encode(&u64_max).unwrap(), ALTER_DURABILITY_U64_MAX);
    assert_eq!(
        wire_decode::<AlterRepoOp>(ALTER_DURABILITY_U64_MAX).unwrap(),
        u64_max
    );

    // Decode hole: durability absent → None.
    let minimal: &[u8] = &[0x81, 0x00, 0xa1, b'r'];
    let decoded = wire_decode::<AlterRepoOp>(minimal).unwrap();
    assert_eq!(decoded.durability, None);
    assert_eq!(wire_encode(&decoded).unwrap(), minimal);
}

/// Named (`rmp_serde` named-mode) behavior of BOTH ops is untouched: the
/// named bytes decode back to an equal value and re-encode stably.
#[test]
fn repo_ops_named_forms_round_trip_unchanged() {
    let create = base();
    let named = rmp_serde::to_vec_named(&create).unwrap();
    let back: CreateRepoOp = rmp_serde::from_slice(&named).unwrap();
    assert_eq!(back, create);
    assert_eq!(rmp_serde::to_vec_named(&back).unwrap(), named);

    let create_full = CreateRepoOp {
        engine: Some("mem".into()),
        tables: vec!["t".into()],
        if_not_exists: true,
        durability: Some(DurabilityOverride::default()),
        ..base()
    };
    let named = rmp_serde::to_vec_named(&create_full).unwrap();
    let back: CreateRepoOp = rmp_serde::from_slice(&named).unwrap();
    assert_eq!(back, create_full);
    assert_eq!(rmp_serde::to_vec_named(&back).unwrap(), named);

    let alter = AlterRepoOp {
        alter_repo: "r".into(),
        durability: Some(DurabilityOverride {
            wal_commit: Some(WalCommitTier::Synced),
            ..DurabilityOverride::default()
        }),
    };
    let named = rmp_serde::to_vec_named(&alter).unwrap();
    let back: AlterRepoOp = rmp_serde::from_slice(&named).unwrap();
    assert_eq!(back, alter);
    assert_eq!(rmp_serde::to_vec_named(&back).unwrap(), named);
}

fn assert_rejected(bytes: &[u8], expected: Expected) {
    let error = wire_decode::<CreateRepoOp>(bytes).expect_err("unexpectedly decoded");
    assert!(
        typed_error_contract::matches(&error, expected),
        "{bytes:02x?} gave {error:?}, expected {expected:?}"
    );
}

#[test]
fn create_repo_op_rejects_plain_serde_decode_classes() {
    // Undeclared member id 6 (declared ids are 0..=5): a COMPLETE
    // otherwise-valid CREATE_MINIMAL frame (all other members legitimately
    // skipped by their serde holes) plus the next undeclared key id6 = nil,
    // so the rejection exercises ONLY plain derived serde
    // `deny_unknown_fields` (→ Decode via `entry.rs:47-59`). Map header
    // counts all 2 present entries.
    assert_rejected(&[0x82, 0x00, 0xa1, b'r', 0x06, 0xc0], Expected::Decode);
    // Wrong member type: create_repo nil.
    assert_rejected(&[0x81, 0x00, 0xc0], Expected::Decode);
    // Nested deny_unknown_fields: durability (id5, declared 0..=5 outer)
    // holds a DurabilityOverride map containing the undeclared member
    // {9: nil} (DurabilityOverride declares ids 0..=3;
    // `durability_override.rs:54-58` carries the `deny_unknown_fields`
    // derive, so this is Decode from plain derived serde, kept as Decode).
    // Outer map counts both present entries (id0 + id5).
    assert_rejected(
        &[0x82, 0x00, 0xa1, b'r', 0x05, 0x81, 0x09, 0xc0],
        Expected::Decode,
    );
    // Trailing bytes after a valid frame.
    let mut trailing = CREATE_MINIMAL.to_vec();
    trailing.push(0xff);
    assert_rejected(&trailing, Expected::Decode);
    // Scalar where a struct map is expected.
    assert_rejected(&[0x00], Expected::Decode);
    // Positional array where a struct map is expected.
    let error = wire_decode::<CreateRepoOp>(&[0x90]).unwrap_err();
    assert!(
        matches!(error, StrictIdsError::PositionalStruct),
        "{error:?}"
    );
    // Signed / string member identifiers.
    assert_rejected(&[0x81, 0xd0, 0x00, 0x00], Expected::InvalidIdentifier);
    assert_rejected(&[0x81, 0xa1, b'x', 0x00], Expected::InvalidIdentifier);
}

#[test]
fn alter_repo_op_rejects_plain_serde_decode_classes() {
    let decode = |bytes: &[u8]| {
        let error = wire_decode::<AlterRepoOp>(bytes).unwrap_err();
        assert!(
            typed_error_contract::matches(&error, Expected::Decode),
            "{error:?}"
        );
    };
    // Undeclared member id 2 (declared ids are 0..=1): a valid `alter_repo`
    // id0 = "r" (durability id1 legitimately skipped when None) plus the
    // next undeclared key id2 = nil, so the rejection exercises ONLY plain
    // derived serde `deny_unknown_fields`. Map header counts both entries.
    decode(&[0x82, 0x00, 0xa1, b'r', 0x02, 0xc0]);
    // SEPARATE nested unknown-field case: durability id1 holds a
    // DurabilityOverride map with the undeclared member {6: nil}
    // (DurabilityOverride declares ids 0..=5 and
    // carries `deny_unknown_fields`, so this is Decode from plain derived
    // serde).
    decode(&[0x82, 0x00, 0xa1, b'r', 0x01, 0x81, 0x06, 0xc0]);
    // Wrong member type: durability is a string (not a map).
    decode(&[0x82, 0x00, 0xa1, b'r', 0x01, 0xa1, b'x']);
    // Trailing bytes after a valid frame.
    let mut trailing = ALTER_WITH_DEFAULT_DURABILITY.to_vec();
    trailing.push(0xff);
    decode(&trailing);
    // Scalar where a struct map is expected.
    decode(&[0x00]);
    // String member identifier.
    let error = wire_decode::<AlterRepoOp>(&[0x81, 0xa1, b'x', 0x00]).unwrap_err();
    assert!(
        typed_error_contract::matches(&error, Expected::InvalidIdentifier),
        "{error:?}"
    );
}
