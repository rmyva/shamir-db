//! F-50 Step 3a spike, re-measured on the `SDP1` Postcard generation (#2208).
//!
//! Postcard — like the removed bincode generation — is a NON-self-describing,
//! positional format: structs are laid out as their fields in declaration order
//! with NO field tags and NO trailing terminator. Two questions this file must
//! settle by measurement, not assumption:
//!
//! 1. Does `#[serde(default)]` rescue a NEW trailing field when reading
//!    OLD bytes (encoded before that field existed)? — see
//!    `serde_default_does_not_rescue_trailing_field`.
//! 2. Is the new shape stable through the REAL load path, including an explicit
//!    `Building` state? — see `decode_preserves_explicit_building_state`.
//!
//! The shadow types (`OldDescriptor`/`NewDescriptor`) are byte-faithful to the
//! pre-/post-`state` `IndexDescriptor` (same field order, types, and
//! `#[serde(default)]` on `options`); they exist ONLY to hand-encode the OLD
//! shape against the NEW shape in isolation. The integration test at the bottom
//! exercises the REAL `IndexDescriptor` + `persistence::decode_persisted_indexes`
//! load path.
//!
//! The pre-`state` FORWARD-COMPAT FALLBACK IS GONE (#2208): every such blob was
//! written by the removed `SDB2` bincode generation, and the envelope refuses
//! that magic outright instead of trying a second shape.

use crate::kind::IndexKind;
use crate::persistence::decode_persisted_indexes;
use crate::persistence::PersistedIndexes;
use crate::MetaEnvelope;
use serde::{Deserialize, Serialize};
use shamir_types::codecs::basic::postcard::{from_bytes, to_bytes};
use smallvec::smallvec;
use smallvec::SmallVec;

/// Decode ceiling for the shadow-shape measurements; every fixture is smaller.
const MAX_BYTES: usize = 4096;

// ============================================================================
// Shadow shapes (byte-faithful to the real pre-/post-`state` descriptor)
// ============================================================================

/// On-disk shape of `IndexDescriptor` BEFORE the `state` field was added.
#[derive(Serialize, Deserialize)]
struct OldDescriptor {
    pub id: u32,
    pub name: String,
    pub name_interned: u64,
    pub paths: SmallVec<[Vec<u64>; 2]>,
    pub kind: IndexKind,
    pub created_at_nanos: u64,
    #[serde(default)]
    pub options: Vec<u8>,
}

/// NEW shape: `OldDescriptor` + a trailing `state` with `#[serde(default)]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
enum SpikeState {
    #[default]
    Ready,
    Building,
}

#[derive(Debug, Serialize, Deserialize)]
struct NewDescriptor {
    pub id: u32,
    pub name: String,
    pub name_interned: u64,
    pub paths: SmallVec<[Vec<u64>; 2]>,
    pub kind: IndexKind,
    pub created_at_nanos: u64,
    #[serde(default)]
    pub options: Vec<u8>,
    #[serde(default)]
    pub state: SpikeState,
}

fn sample_old() -> OldDescriptor {
    let mut paths: SmallVec<[Vec<u64>; 2]> = SmallVec::new();
    paths.push(vec![1, 2, 3]);
    OldDescriptor {
        id: 7,
        name: "users_email".to_string(),
        name_interned: 42,
        paths,
        kind: IndexKind::Btree { unique: false },
        created_at_nanos: 1_700_000_000_000,
        options: Vec::new(),
    }
}

// ============================================================================
// 1. THE proof: `#[serde(default)]` does NOT rescue a trailing field.
// ============================================================================

/// Serialize the OLD shape, attempt to read it back as the NEW shape.
///
/// RESULT (measured): the read FAILS with
/// `postcard::Error::DeserializeUnexpectedEnd`. `#[serde(default)]` is a NO-OP
/// for a positional struct reader: it unconditionally consumes a value for
/// every declared field, and the trailing field's bytes simply are not there.
///
/// A wrong assumption here would silently break decoding for every existing
/// on-disk index descriptor the first time a field is added.
#[test]
fn serde_default_does_not_rescue_trailing_field() {
    let old_bytes = to_bytes(&sample_old()).expect("postcard encode");

    // Sanity: the OLD shape round-trips with itself.
    let _: OldDescriptor = from_bytes(&old_bytes, MAX_BYTES).expect("old shape");

    assert_eq!(
        postcard::from_bytes::<NewDescriptor>(&old_bytes).unwrap_err(),
        postcard::Error::DeserializeUnexpectedEnd,
        "a pre-`state` body read as the new shape must hit the end of the buffer"
    );
}

// ============================================================================
// 2. Control: the NEW shape round-trips with itself (state present both ends).
// ============================================================================

#[test]
fn new_shape_round_trips_with_itself() {
    let mut paths: SmallVec<[Vec<u64>; 2]> = SmallVec::new();
    paths.push(vec![9]);
    let n = NewDescriptor {
        id: 5,
        name: "idx".to_string(),
        name_interned: 99,
        paths,
        kind: IndexKind::Btree { unique: true },
        created_at_nanos: 42,
        options: vec![0xAA, 0xBB],
        state: SpikeState::Building,
    };
    let bytes = to_bytes(&n).expect("postcard encode");
    let rt: NewDescriptor = from_bytes(&bytes, MAX_BYTES).expect("postcard decode");
    assert_eq!(rt.id, 5);
    assert_eq!(rt.name_interned, 99);
    assert_eq!(rt.options, vec![0xAA, 0xBB]);
    assert_eq!(rt.state, SpikeState::Building);
}

// ============================================================================
// 3. Integration: the REAL load path.
// ============================================================================

/// A pre-`state` blob from the removed bincode generation is an unsupported old
/// format: the envelope dispatches on the `SDB2` magic and refuses it before a
/// payload byte is read, naming the export/import remedy. The pre-`state`
/// forward-compat fallback that used to lift such blobs to `Ready` is gone.
///
/// The bytes are what the pre-#2208 writer produced for that payload shape
/// (`{ next_id: 8, descriptors: [sample_old()] }`) under the `SDB2` envelope:
/// bincode 1.3 writes fixed-width little-endian integers, a `u64` LE length
/// prefix for sequences and `String`, a `u32` LE enum variant index and a
/// one-byte `Option` tag.
#[test]
fn pre_state_bincode_blob_is_a_typed_old_format_refusal() {
    const LEGACY_PRE_STATE_SDB2: &[u8] = &[
        b'S', b'D', b'B', b'2', // magic "SDB2"
        0x01, 0x00, // version = 1 (u16 LE)
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // written_at_nanos = 0 (u64 LE)
        0x08, 0x00, 0x00, 0x00, // payload next_id = 8 (u32 LE)
        0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // descriptor count = 1
        0x07, 0x00, 0x00, 0x00, // id = 7 (u32 LE)
        0x0b, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // name length = 11
        b'u', b's', b'e', b'r', b's', b'_', b'e', b'm', b'a', b'i', b'l', // "users_email"
        0x2a, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // name_interned = 42 (u64 LE)
        0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // paths length = 1
        0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // path[0] length = 3
        0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // path[0][0] = 1 (u64 LE)
        0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // path[0][1] = 2 (u64 LE)
        0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // path[0][2] = 3 (u64 LE)
        0x00, 0x00, 0x00, 0x00, // kind = IndexKind::Btree (variant index 0, u32 LE)
        0x00, // unique = false
        0x00, 0x68, 0xe5, 0xcf, 0x8b, 0x01, 0x00,
        0x00, // created_at_nanos = 1_700_000_000_000 (u64 LE)
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // options = [] (length 0)
    ];

    let error =
        decode_persisted_indexes(LEGACY_PRE_STATE_SDB2).expect_err("old format must be refused");
    let text = error.to_string();
    for needle in ["unsupported old format", "export", "import"] {
        assert!(
            text.contains(needle),
            "old-format refusal must name the remedy: {needle:?} missing from {text:?}"
        );
    }
}

/// A NEW-shape blob with an explicit `Building` state must round-trip
/// through the REAL load path preserving `Building`.
#[test]
fn decode_preserves_explicit_building_state() {
    use crate::descriptor::IndexDescriptor;
    use crate::state::IndexState;

    let desc = {
        let mut d = IndexDescriptor::new(
            3,
            "lower_email",
            200,
            smallvec![vec![200]],
            IndexKind::Btree { unique: false },
        );
        d.state = IndexState::Building;
        d
    };
    let p = PersistedIndexes {
        next_id: 4,
        descriptors: vec![desc],
    };
    let bytes = MetaEnvelope::new(p).encode().unwrap();

    let got = decode_persisted_indexes(&bytes).unwrap();
    assert_eq!(got.descriptors.len(), 1);
    assert_eq!(
        got.descriptors[0].state,
        IndexState::Building,
        "a current-shape Building blob must decode as Building"
    );
}

/// A blob the current schema cannot decode is a typed error, never a silent
/// lift: the old magic, an unknown magic, a truncated header and a payload that
/// is not this schema all refuse.
#[test]
fn decode_corrupt_blob_errors() {
    let mut sdb2 = Vec::from(*b"SDB2");
    sdb2.extend_from_slice(&1u16.to_le_bytes());
    sdb2.extend_from_slice(&0u64.to_le_bytes());
    sdb2.extend_from_slice(b"NOT_A_VALID_PAYLOAD_AT_ALL___________");
    assert!(decode_persisted_indexes(&sdb2).is_err());

    let mut unknown_magic = Vec::from(*b"XXXX");
    unknown_magic.extend_from_slice(&1u16.to_le_bytes());
    unknown_magic.extend_from_slice(&0u64.to_le_bytes());
    assert!(decode_persisted_indexes(&unknown_magic).is_err());

    let mut truncated = MetaEnvelope::new(PersistedIndexes {
        next_id: 1,
        descriptors: Vec::new(),
    })
    .encode()
    .unwrap();
    truncated.truncate(9);
    assert!(decode_persisted_indexes(&truncated).is_err());

    let mut garbage_payload = Vec::from(*b"SDP1");
    garbage_payload.extend_from_slice(&1u16.to_le_bytes());
    garbage_payload.extend_from_slice(&0u64.to_le_bytes());
    garbage_payload.extend_from_slice(&[0xFF; 32]);
    assert!(decode_persisted_indexes(&garbage_payload).is_err());
}
