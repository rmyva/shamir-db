//! `execute_insert_tx(return_result = true)` must return the STORED rows,
//! including fields stamped by schema defaults and transforms.

use crate::write::insert::execute::ROW_DECODES;
use crate::TableManager;
use async_trait::async_trait;
use shamir_engine_validator::validator::{
    RecordFields, RecordValidator, TransformSpec, Validation, ValidatorBinding, ValidatorCtx,
    ValidatorRegistry, WriteOp,
};
use shamir_query_builder::write;
use shamir_query_builder::write::field_dictionary::{DictError, FieldResolver};
use shamir_query_types::read::{FieldId, IdPath};
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::Store;
use shamir_tx::{IsolationLevel, TxContext, TxId};
use shamir_types::access::Actor;
use shamir_types::core::interner::Interner;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::QueryValue;
use smallvec::smallvec;
use std::sync::Arc;

/// Test scope: resolves builder spellings through the table's own interner
/// (lookup only — never interns).
struct TblScope<'a> {
    interner: &'a Interner,
}

impl FieldResolver for TblScope<'_> {
    fn field(&self, name: &str) -> Result<FieldId, DictError> {
        self.interner
            .get_ind(name)
            .and_then(|key| FieldId::new(key.id()))
            .ok_or_else(|| DictError::UnknownField(name.to_owned()))
    }
}

/// Stub validator declaring a literal default and an AutoNowAdd transform.
struct StampedFieldsValidator {
    status_path: IdPath,
    created_at_path: IdPath,
}

#[async_trait]
impl RecordValidator for StampedFieldsValidator {
    async fn validate(
        &self,
        _new: Option<&dyn RecordFields>,
        _old: Option<&dyn RecordFields>,
        _ctx: &ValidatorCtx<'_>,
    ) -> Validation {
        Validation::accept()
    }

    fn defaults(&self) -> Vec<(IdPath, QueryValue)> {
        vec![(self.status_path.clone(), QueryValue::Str("active".into()))]
    }

    fn transforms(&self) -> Vec<(IdPath, TransformSpec)> {
        vec![(self.created_at_path.clone(), TransformSpec::AutoNowAdd)]
    }
}

/// A table whose `status` and `created_at` are stamped by schema rules.
async fn stamped_table() -> TableManager {
    let data: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let info: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let mut tbl = TableManager::create("t".into(), data, info).await.unwrap();

    let (status_path, created_at_path) = {
        let interner = tbl.interner().get().await.unwrap();
        for name in ["name", "status", "created_at"] {
            interner.touch_ind(name).unwrap();
        }
        let path = |name: &str| {
            let fid = FieldId::new(interner.get_ind(name).unwrap().id())
                .expect("interned field id must be nonzero");
            IdPath::new(vec![fid]).expect("single-segment path is nonempty")
        };
        (path("status"), path("created_at"))
    };

    let validator_id = RecordId::system("stamped_fields");
    let reg = Arc::new(ValidatorRegistry::new());
    reg.register(
        validator_id,
        "stamped_fields",
        Arc::new(StampedFieldsValidator {
            status_path,
            created_at_path,
        }) as Arc<dyn RecordValidator>,
    )
    .unwrap();
    tbl.set_validator_registry(reg);
    tbl.add_validator_binding(ValidatorBinding {
        validator_id,
        ops: smallvec![WriteOp::Insert],
        priority: 1000,
    })
    .await
    .unwrap();
    tbl
}

#[tokio::test]
async fn insert_returning_returns_stamped_default_and_transform_fields() {
    let tbl = stamped_table().await;

    let op = {
        let interner = tbl.interner().get().await.unwrap();
        let scope = TblScope { interner };
        write::insert("t")
            .row(write::doc().set("name", "a").unwrap())
            .build(&scope)
            .unwrap()
    };

    let mut tx = TxContext::new(TxId::new(1), 0, u64::MAX, IsolationLevel::Snapshot);
    let result = tbl
        .execute_insert_tx(&op, &mut tx, true, None, &Actor::System, 0)
        .await
        .unwrap();

    assert_eq!(result.affected, 1);
    assert_eq!(result.records.len(), 1);
    let map = match &result.records[0].fields {
        QueryValue::Map(map) => map,
        other => panic!("returned fields must be a map, got {other:?}"),
    };
    assert_eq!(
        map.get("status").cloned(),
        Some(QueryValue::Str("active".into())),
        "defaulted field must be present in the returned row"
    );
    assert!(
        matches!(map.get("created_at"), Some(QueryValue::Int(_))),
        "AutoNowAdd-stamped field must be present as an integer, got {:?}",
        map.get("created_at")
    );
    assert_eq!(
        map.get("name").cloned(),
        Some(QueryValue::Str("a".into())),
        "caller-supplied field must still be returned"
    );
}

/// An insert decodes each row once, with and without schema rules to stamp.
#[tokio::test]
async fn insert_decodes_each_row_once() {
    let data: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let info: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let plain = TableManager::create("t".into(), data, info).await.unwrap();
    plain
        .interner()
        .get()
        .await
        .unwrap()
        .touch_ind("name")
        .unwrap();

    for tbl in [plain, stamped_table().await] {
        let op = {
            let interner = tbl.interner().get().await.unwrap();
            let scope = TblScope { interner };
            write::insert("t")
                .row(write::doc().set("name", "a").unwrap())
                .row(write::doc().set("name", "b").unwrap())
                .row(write::doc().set("name", "c").unwrap())
                .build(&scope)
                .unwrap()
        };
        let mut tx = TxContext::new(TxId::new(1), 0, u64::MAX, IsolationLevel::Snapshot);
        ROW_DECODES.with(|count| count.set(0));
        let result = tbl
            .execute_insert_tx(&op, &mut tx, true, None, &Actor::System, 0)
            .await
            .unwrap();
        assert_eq!(result.affected, 3);
        assert_eq!(ROW_DECODES.with(|count| count.get()), 3);
    }
}
