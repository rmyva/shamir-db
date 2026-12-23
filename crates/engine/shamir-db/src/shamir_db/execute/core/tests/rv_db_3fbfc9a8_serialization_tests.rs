use shamir_engine::meta::repo_identity::RepoIdentity;
use shamir_engine::repo::SeedReceipt;
use shamir_query_types::admin::{ReplDirection, ReplMode, ReplScope, ReplStream};
use shamir_types::codecs::basic::from_query_value;

use crate::query::batch::BatchError;
use crate::shamir_db::execute::helpers::to_qv;
use crate::types::value::QueryValue;

/// A value whose serialization always fails.
struct UnsupportedValue;

impl serde::Serialize for UnsupportedValue {
    fn serialize<S: serde::Serializer>(&self, _: S) -> Result<S::Ok, S::Error> {
        Err(serde::ser::Error::custom("unsupported value"))
    }
}

#[test]
fn rv_db_3fbfc9a8_serialization_failure_is_an_error() {
    let error =
        to_qv(&UnsupportedValue).expect_err("unsupported MessagePack integer must not become Null");
    assert!(
        matches!(error, BatchError::QueryError { code: Some(code), .. } if code == "internal_error")
    );
}

/// The replaced path: the stored bytes of the value, decoded as a tree.
fn round_trip<T: serde::Serialize>(value: &T) -> QueryValue {
    let bytes = rmp_serde::to_vec_named(value).expect("encode");
    rmp_serde::from_slice(&bytes).expect("decode")
}

/// Map equality ignores order, so compare the encoded bytes.
fn bytes(value: &QueryValue) -> Vec<u8> {
    rmp_serde::to_vec_named(value).expect("encode tree")
}

/// The values stored in the replication catalogue keep their bytes, and the
/// direct read returns what was written.
#[test]
fn catalogue_values_keep_their_bytes_and_read_back() {
    let scopes = vec![
        ReplScope {
            db: "app".into(),
            repo: Some("main".into()),
            table: None,
        },
        ReplScope {
            db: "system".into(),
            repo: None,
            table: None,
        },
    ];
    let streams = vec![ReplStream {
        scope: scopes[0].clone(),
        direction: ReplDirection::Pull,
        mode: ReplMode::ReadOnly,
    }];
    let receipt = SeedReceipt {
        artifact_digest: "a".repeat(64),
        source_db: "app".into(),
        source_repo: "main".into(),
        source_identity: RepoIdentity {
            lineage_id: [9; 16],
            history_epoch: 3,
        },
        schema_digest: "b".repeat(64),
        source_version: 5,
        local_baseline: 1,
    };

    let stored_scopes = to_qv(&scopes).expect("scopes");
    let stored_streams = to_qv(&streams).expect("streams");
    let stored_receipt = to_qv(&receipt).expect("receipt");
    assert_eq!(bytes(&stored_scopes), bytes(&round_trip(&scopes)));
    assert_eq!(bytes(&stored_streams), bytes(&round_trip(&streams)));
    assert_eq!(bytes(&stored_receipt), bytes(&round_trip(&receipt)));

    assert_eq!(
        from_query_value::<Vec<ReplScope>>(&stored_scopes).expect("scopes"),
        scopes
    );
    assert_eq!(
        from_query_value::<Vec<ReplStream>>(&stored_streams).expect("streams"),
        streams
    );
    assert_eq!(
        from_query_value::<SeedReceipt>(&stored_receipt).expect("receipt"),
        receipt
    );
}
