//! Serialization BOUNDS of the validator binding types.
//!
//! The persisted bytes of these types live in `shamir-engine-table`
//! (`support/validator_bound/persistence.rs`), which owns the envelope and the
//! codec; this crate cannot express that format and deliberately carries no
//! codec dependency of its own. What it CAN pin — and what the persistence
//! depends on — is that both types keep `serde`'s encode and decode derives: a
//! dropped or narrowed derive breaks `save_validators_metadata` /
//! `load_validators_metadata` at compile time there, and this test fails first
//! with the type name.

use crate::validator::{PersistedValidators, ValidatorBinding, WriteOp};
use serde::de::DeserializeOwned;
use serde::Serialize;
use shamir_types::types::record_id::RecordId;
use smallvec::smallvec;

/// Fails to compile if `T` lost either half of its `serde` derive.
fn assert_persistable<T: Serialize + DeserializeOwned>() {}

#[test]
fn binding_types_keep_their_serde_bounds() {
    assert_persistable::<ValidatorBinding>();
    assert_persistable::<PersistedValidators>();
    assert_persistable::<WriteOp>();
}

#[test]
fn binding_model_keeps_the_order_and_priority_the_persisted_record_carries() {
    let binding = ValidatorBinding {
        validator_id: RecordId::system("test_val"),
        ops: smallvec![WriteOp::Insert, WriteOp::Update],
        priority: 1000,
    };

    assert_eq!(binding.validator_id, RecordId::system("test_val"));
    assert_eq!(binding.ops.as_slice(), &[WriteOp::Insert, WriteOp::Update]);
    assert_eq!(binding.priority, 1000);
}

#[test]
fn persisted_validators_keep_one_entry_per_binding_in_order() {
    let pv = PersistedValidators {
        bindings: vec![
            ValidatorBinding {
                validator_id: RecordId::system("val_a"),
                ops: smallvec![WriteOp::Insert],
                priority: 2000,
            },
            ValidatorBinding {
                validator_id: RecordId::system("val_b"),
                ops: smallvec![WriteOp::Update, WriteOp::Delete],
                priority: 3000,
            },
        ],
    };

    assert_eq!(pv.bindings.len(), 2);
    assert_eq!(pv.bindings[0].validator_id, RecordId::system("val_a"));
    assert_eq!(pv.bindings[0].priority, 2000);
    assert_eq!(
        pv.bindings[1].ops.as_slice(),
        &[WriteOp::Update, WriteOp::Delete]
    );
}

#[test]
fn persisted_validators_of_no_bindings_is_empty() {
    let pv = PersistedValidators {
        bindings: Vec::new(),
    };
    assert!(pv.bindings.is_empty());
}
