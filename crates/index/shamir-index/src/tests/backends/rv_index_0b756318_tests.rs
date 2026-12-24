use crate::backends::backend::IndexBackend;
use crate::base_index::infra::index_record_key::IndexRecordKey;
use crate::descriptor::IndexDescriptor;
use crate::expr::IndexExpr;
use crate::fts_backend::FtsBackend;
use crate::fts_ranked_backend::FtsRankedBackend;
use crate::functional_backend::FunctionalBackend;
use crate::kind::{FunctionalConfig, IndexKind, TokenizerKind};
use crate::persistence::sweep_index2_postings_by_id;
use crate::posting_layout::{build_posting_key, type_tag};
use crate::tests::backends::remove_fail_store::RemoveFailStore;
use bytes::Bytes;
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::Store;
use shamir_types::core::interner::{Interner, TouchInd};
use shamir_types::types::record_id::RecordId;
use smallvec::SmallVec;
use std::sync::Arc;

#[tokio::test]
async fn rv_index_0b756318_functional_drop_propagates_remove_failure() {
    let inner: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    // Seed at least one key under the drop prefix (id 919, functional tag)
    // so `scan_prefix_stream` actually yields work and the injected remove
    // failure genuinely fires instead of trivially passing on an empty scan.
    let id: u32 = 919;
    let mut seed_key = id.to_le_bytes().to_vec();
    seed_key.push(type_tag::FUNCTIONAL_V2);
    inner
        .set(Bytes::from(seed_key).into(), Bytes::from_static(b"junk"))
        .await
        .unwrap();
    let store = Arc::new(RemoveFailStore::new(inner));
    let i = Interner::new();
    let name = match i.touch_ind("f").unwrap() {
        TouchInd::Exists(k) | TouchInd::New(k) => k.id(),
    };
    let desc = IndexDescriptor::new(
        919,
        "f",
        name,
        SmallVec::new(),
        IndexKind::Functional(Box::new(FunctionalConfig {
            expr: IndexExpr::Field(vec![name]),
        })),
    );
    let backend = FunctionalBackend::new(desc, IndexExpr::Field(vec![name]), store);
    let result = backend.drop_all().await;
    assert!(result.is_err(), "remove failure must not be swallowed");
}

/// An index2 id whose first byte is a base index namespace (`2`, `3`) shares
/// its four bytes with the keys of the base index with name id `n`.
#[tokio::test]
async fn sweeps_leave_the_entries_of_base_indexes() {
    const NAME: u64 = 1;
    let fts_kind = || IndexKind::Fts {
        tokenizer: TokenizerKind::Whitespace,
        language: None,
    };
    let functional_kind = || {
        IndexKind::Functional(Box::new(FunctionalConfig {
            expr: IndexExpr::Field(vec![7]),
        }))
    };
    let rid = RecordId::try_from_bytes(&[9; 16]).unwrap();
    let base = [
        IndexRecordKey::new(false, NAME)
            .with_identity(vec![6, b'a'])
            .to_bytes(),
        IndexRecordKey::new(true, NAME)
            .with_identity(vec![6, b'a'])
            .to_bytes(),
    ];
    for namespace in [2u32, 3] {
        let id = namespace + 256 * NAME as u32;
        for sweep in 0..4 {
            let store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
            for key in &base {
                store
                    .set(key.clone().into(), Bytes::from_static(b"row"))
                    .await
                    .unwrap();
            }
            let own: Vec<Bytes> = type_tag::POSTINGS
                .iter()
                .map(|&tag| build_posting_key(id, tag, &[6, b'a'], &rid).into())
                .collect();
            for key in &own {
                store
                    .set(key.clone().into(), Bytes::from_static(b"p"))
                    .await
                    .unwrap();
            }
            let desc = |kind| IndexDescriptor::new(id, "i", 50, SmallVec::new(), kind);
            match sweep {
                0 => FtsBackend::new(desc(fts_kind()), vec![7], Arc::clone(&store))
                    .drop_all()
                    .await
                    .unwrap(),
                1 => FtsRankedBackend::new(desc(fts_kind()), vec![7], Arc::clone(&store))
                    .drop_all()
                    .await
                    .unwrap(),
                2 => FunctionalBackend::new(
                    desc(functional_kind()),
                    IndexExpr::Field(vec![7]),
                    Arc::clone(&store),
                )
                .drop_all()
                .await
                .unwrap(),
                _ => sweep_index2_postings_by_id(id, &store).await.unwrap(),
            }
            for key in &base {
                assert!(
                    store.get(key.clone().into()).await.is_ok(),
                    "sweep {sweep} of id {id} removed a base index entry"
                );
            }
            for key in &own {
                assert!(
                    store.get(key.clone().into()).await.is_err(),
                    "sweep {sweep} of id {id} left its own posting"
                );
            }
        }
    }
}
