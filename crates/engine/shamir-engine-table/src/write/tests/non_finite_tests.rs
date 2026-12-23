//! The write path stores no `NaN` or infinity, whatever built the op: the
//! builders refuse one, so the ops here are altered after the build.

use crate::TableManager;
use async_trait::async_trait;
use shamir_engine_query::query::filter::eval_context::FilterContext;
use shamir_engine_query::query::write::{InsertOp, SetOp, UpdateOp};
use shamir_engine_validator::validator::{
    RecordFields, RecordValidator, TransformSpec, Validation, ValidatorBinding, ValidatorCtx,
    ValidatorRegistry, WriteOp,
};
use shamir_query_builder::write;
use shamir_query_builder::write::field_dictionary::{DictError, FieldResolver};
use shamir_query_types::filter::{FilterValue, FnCall};
use shamir_query_types::read::{FieldId, IdPath};
use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_types::write::DVal;
use shamir_storage::error::DbError;
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::Store;
use shamir_tx::{IsolationLevel, TxContext, TxId};
use shamir_types::access::Actor;
use shamir_types::core::interner::Interner;
use shamir_types::types::common::new_map;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::QueryValue;
use smallvec::smallvec;
use std::rc::Rc;
use std::sync::Arc;

const BAD: [f64; 3] = [f64::NAN, f64::INFINITY, f64::NEG_INFINITY];

struct Scope(Vec<(String, u64)>);

impl FieldResolver for Scope {
    fn field(&self, name: &str) -> Result<shamir_query_types::read::FieldId, DictError> {
        self.0
            .iter()
            .find(|(field, _)| field == name)
            .and_then(|(_, id)| shamir_query_types::read::FieldId::new(*id))
            .ok_or_else(|| DictError::UnknownField(name.to_owned()))
    }
}

fn scope_of(interner: &Interner) -> Rc<dyn FieldResolver> {
    let fields = ["id", "score"]
        .into_iter()
        .map(|name| {
            let id = interner.touch_ind(name).unwrap().into_key().id();
            (name.to_owned(), id)
        })
        .collect();
    Rc::new(Scope(fields))
}

/// The same document with every float replaced by `bad`.
fn spoil(value: &mut DVal, bad: f64) {
    match value {
        DVal::Float(float) => *float = bad,
        DVal::Array(items) => items.iter_mut().for_each(|item| spoil(item, bad)),
        DVal::Map(entries) => entries.values_mut().for_each(|item| spoil(item, bad)),
        _ => {}
    }
}

async fn table() -> TableManager {
    let data: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let info: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    TableManager::create("t".into(), data, info).await.unwrap()
}

fn tx(id: u64) -> TxContext {
    TxContext::new(TxId::new(id), 0, u64::MAX, IsolationLevel::Snapshot)
}

fn refused<T: std::fmt::Debug>(result: Result<T, DbError>) {
    assert!(
        matches!(result, Err(DbError::Validation(ref message)) if message.contains("non-finite")),
        "{result:?}"
    );
}

#[tokio::test]
async fn insert_update_and_set_refuse_a_non_finite_float() {
    let table = table().await;
    let interner = table.interner().get().await.unwrap();
    let scope = scope_of(interner);
    for (n, bad) in BAD.into_iter().enumerate() {
        let row = || {
            write::doc()
                .set("id", "a")
                .unwrap()
                .set("score", vec![1.5_f64])
                .unwrap()
        };

        let mut insert: InsertOp = write::insert("t").row(row()).build(scope.as_ref()).unwrap();
        let mut record: DVal = wire_decode(insert.records_idmsgpack[0].as_ref()).unwrap();
        spoil(&mut record, bad);
        insert.records_idmsgpack[0] = wire_encode(&record).unwrap().into();
        let mut staged = tx(3 * n as u64 + 1);
        refused(
            table
                .execute_insert_tx(&insert, &mut staged, true, None, &Actor::System, 0)
                .await,
        );
        assert!(!staged.write_set.contains_key(&table.table_token()));

        let mut set: SetOp = write::upsert("t")
            .key(write::doc().set("id", "a").unwrap())
            .value(row())
            .scoped(Rc::clone(&scope))
            .build()
            .unwrap();
        spoil(&mut set.value, bad);
        refused(
            table
                .execute_set_tx(&set, &mut tx(3 * n as u64 + 2), None, &Actor::System, 0)
                .await,
        );

        let mut update: UpdateOp = write::update("t")
            .set(row())
            .scoped(Rc::clone(&scope))
            .build()
            .unwrap();
        spoil(&mut update.set, bad);
        let refs = new_map();
        let context = FilterContext::new(interner, &refs);
        refused(
            table
                .execute_update_tx(
                    &update,
                    &context,
                    &mut tx(3 * n as u64 + 3),
                    None,
                    &Actor::System,
                    0,
                )
                .await,
        );
    }
}

/// A schema whose default or computed default of `score` is not finite.
struct NonFiniteDefault {
    score: IdPath,
    computed: bool,
    bad: f64,
}

#[async_trait]
impl RecordValidator for NonFiniteDefault {
    async fn validate(
        &self,
        _new: Option<&dyn RecordFields>,
        _old: Option<&dyn RecordFields>,
        _ctx: &ValidatorCtx<'_>,
    ) -> Validation {
        Validation::accept()
    }

    fn defaults(&self) -> Vec<(IdPath, QueryValue)> {
        if self.computed {
            return Vec::new();
        }
        vec![(self.score.clone(), QueryValue::F64(self.bad))]
    }

    fn transforms(&self) -> Vec<(IdPath, TransformSpec)> {
        if !self.computed {
            return Vec::new();
        }
        let expr = FilterValue::Float(self.bad);
        vec![(self.score.clone(), TransformSpec::ComputedDefault(expr))]
    }
}

#[tokio::test]
async fn a_default_or_computed_default_that_is_not_finite_is_refused() {
    for (n, computed) in [false, true].into_iter().enumerate() {
        let mut table = table().await;
        let score = {
            let interner = table.interner().get().await.unwrap();
            scope_of(interner);
            let id = FieldId::new(interner.get_ind("score").unwrap().id()).unwrap();
            IdPath::new(vec![id]).unwrap()
        };
        let validator_id = RecordId::system("non_finite_default");
        let registry = Arc::new(ValidatorRegistry::new());
        registry
            .register(
                validator_id,
                "non_finite_default",
                Arc::new(NonFiniteDefault {
                    score,
                    computed,
                    bad: f64::INFINITY,
                }) as Arc<dyn RecordValidator>,
            )
            .unwrap();
        table.set_validator_registry(registry);
        table
            .add_validator_binding(ValidatorBinding {
                validator_id,
                ops: smallvec![WriteOp::Insert],
                priority: 1000,
            })
            .await
            .unwrap();
        let scope = scope_of(table.interner().get().await.unwrap());
        let insert = write::insert("t")
            .row(write::doc().set("id", "a").unwrap())
            .build(scope.as_ref())
            .unwrap();
        refused(
            table
                .execute_insert_tx(
                    &insert,
                    &mut tx(n as u64 + 1),
                    true,
                    None,
                    &Actor::System,
                    0,
                )
                .await,
        );
    }
}

#[tokio::test]
async fn a_computed_value_that_is_not_finite_is_refused() {
    let table = table().await;
    let interner = table.interner().get().await.unwrap();
    let scope = scope_of(interner);
    let mut update: UpdateOp = write::update("t")
        .set(write::doc().set("score", 1.5).unwrap())
        .scoped(scope)
        .build()
        .unwrap();
    if let DVal::Map(set) = &mut update.set {
        for value in set.values_mut() {
            *value = DVal::Executable(FilterValue::FnCall {
                call: FnCall::complex("null/coalesce", vec![FilterValue::Float(f64::NAN)]),
            });
        }
    }
    let refs = new_map();
    let context = FilterContext::new(interner, &refs);
    refused(
        table
            .execute_update_tx(&update, &context, &mut tx(1), None, &Actor::System, 0)
            .await,
    );
}

#[tokio::test]
async fn on_conflict_insert_refuses_a_non_finite_float() {
    let table = table().await;
    let interner = table.interner().get().await.unwrap();
    let scope = scope_of(interner);
    table.create_unique_index("by_id", &["id"]).await.unwrap();
    let mut insert: InsertOp = write::insert("t")
        .row(
            write::doc()
                .set("id", "a")
                .unwrap()
                .set("score", 1.5)
                .unwrap(),
        )
        .on_conflict_select(scope.as_ref(), ["id"])
        .unwrap()
        .build(scope.as_ref())
        .unwrap();
    let mut record: DVal = wire_decode(insert.records_idmsgpack[0].as_ref()).unwrap();
    spoil(&mut record, f64::NAN);
    insert.records_idmsgpack[0] = wire_encode(&record).unwrap().into();
    let mut staged = tx(1);
    refused(
        table
            .execute_insert_tx(&insert, &mut staged, true, None, &Actor::System, 0)
            .await,
    );
    assert!(!staged.write_set.contains_key(&table.table_token()));
}
