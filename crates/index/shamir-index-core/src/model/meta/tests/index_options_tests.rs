//! Descriptor options compatibility and preservation regressions.

use super::super::index_options::{decode, write};
use crate::kind::VectorQuantization;
use crate::kind::{IndexKind, VectorBackendRef, VectorConfig, VectorMetric};
use crate::state::IndexState;
use crate::IndexDescriptor;
use serde::{Deserialize, Serialize};
use shamir_storage::error::DbError;
use shamir_types::codecs::basic::postcard::{from_bytes, to_bytes};
use smallvec::SmallVec;

/// Decode ceiling for the descriptor-shape oracle; the fixture is smaller.
const MAX_BYTES: usize = 4096;

#[test]
fn empty_round_trip_and_unknown_version() {
    let mut bytes = Vec::new();
    assert_eq!(decode(&bytes).unwrap(), None);
    write(&mut bytes, None).unwrap();
    assert!(bytes.is_empty());
    write(&mut bytes, Some(VectorQuantization::Sq8)).unwrap();
    assert_eq!(decode(&bytes).unwrap(), Some(VectorQuantization::Sq8));
    let mut future = vec![2, 3, 4];
    assert_eq!(decode(&future).unwrap(), None);
    write(&mut future, Some(VectorQuantization::Sq8)).unwrap();
    assert_eq!(future, vec![2, 3, 4]);
}

#[test]
fn malformed_and_unknown_string() {
    assert!(matches!(decode(&[1, 0xc1]), Err(DbError::Codec(_))));
    let mut bytes = vec![1, 0x81, 0xb3];
    bytes.extend_from_slice(b"vector_quantization");
    bytes.extend_from_slice(&[0xa6, b'f', b'u', b't', b'u', b'r', b'e']);
    assert_eq!(decode(&bytes).unwrap(), None);
}

#[test]
fn unknown_fields_survive_setting_sq8() {
    let mut bytes = vec![1, 0x81, 0xa6];
    bytes.extend_from_slice(b"future");
    bytes.extend_from_slice(&[0x92, 1, 2]);
    write(&mut bytes, Some(VectorQuantization::Sq8)).unwrap();
    assert_eq!(decode(&bytes).unwrap(), Some(VectorQuantization::Sq8));
    assert!(bytes
        .windows(10)
        .any(|window| window == b"\xa6future\x92\x01\x02"));
    let saved = bytes.clone();
    write(&mut bytes, Some(VectorQuantization::Sq8)).unwrap();
    assert_eq!(bytes, saved);
}

// Mirrors the pre-carrier descriptor and vector shape, independently of the
// current skipped quantization field.
#[derive(Serialize, Deserialize)]
struct OldDescriptor {
    id: u32,
    name: String,
    name_interned: u64,
    paths: SmallVec<[Vec<u64>; 2]>,
    kind: OldKind,
    created_at_nanos: u64,
    options: Vec<u8>,
    state: IndexState,
}

#[derive(Serialize, Deserialize)]
enum OldKind {
    Btree {
        unique: bool,
    },
    Fts {
        tokenizer: crate::kind::TokenizerKind,
        language: Option<String>,
    },
    Functional(Box<crate::kind::FunctionalConfig>),
    Vector(Box<OldVector>),
}

#[derive(Serialize, Deserialize)]
struct OldVector {
    dim: u32,
    metric: VectorMetric,
    backend: VectorBackendRef,
}

#[test]
fn descriptor_serializes_exactly_as_the_pre_carrier_shape() {
    let mut options = Vec::new();
    write(&mut options, Some(VectorQuantization::Sq8)).unwrap();
    let descriptor = IndexDescriptor {
        id: 7,
        name: "x".into(),
        name_interned: 9,
        paths: SmallVec::new(),
        kind: IndexKind::Vector(Box::new(VectorConfig {
            dim: 3,
            metric: VectorMetric::L2,
            backend: VectorBackendRef::InProcessHnsw {
                ef_construct: 200,
                m: 16,
            },
            quantization: Some(VectorQuantization::Sq8),
        })),
        created_at_nanos: 11,
        options,
        state: IndexState::Ready,
    };
    // Expected bytes come from the real encoder applied to the pre-carrier
    // mirror shape: the current descriptor must serialize to EXACTLY those
    // bytes, which pins both the field order and `#[serde(skip)]` on
    // `VectorConfig.quantization` (the mode rides in the options blob).
    let old = OldDescriptor {
        id: 7,
        name: "x".into(),
        name_interned: 9,
        paths: SmallVec::new(),
        kind: OldKind::Vector(Box::new(OldVector {
            dim: 3,
            metric: VectorMetric::L2,
            backend: VectorBackendRef::InProcessHnsw {
                ef_construct: 200,
                m: 16,
            },
        })),
        created_at_nanos: 11,
        options: descriptor.options.clone(),
        state: IndexState::Ready,
    };
    let current_bytes = to_bytes(&descriptor).expect("current shape");
    assert_eq!(
        current_bytes,
        to_bytes(&old).expect("pre-carrier shape"),
        "the persisted descriptor bytes must equal the pre-carrier mirror shape"
    );

    let read_back: OldDescriptor = from_bytes(&current_bytes, MAX_BYTES).expect("mirror decode");
    assert_eq!(read_back.id, 7);
    assert_eq!(
        decode(&read_back.options).unwrap(),
        Some(VectorQuantization::Sq8)
    );
    assert_eq!(to_bytes(&read_back).expect("mirror encode"), current_bytes);
}
