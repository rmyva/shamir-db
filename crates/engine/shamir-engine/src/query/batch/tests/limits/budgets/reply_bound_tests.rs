//! A transaction whose results are longer than one reply is refused before its
//! commit; what the reply does not show is not counted.

use std::rc::Rc;

use shamir_query_builder::batch::Batch;
use shamir_query_builder::dict::{FieldResolver, LocalFieldDictionary};
use shamir_query_builder::write::{doc, insert};
use shamir_query_builder::Query;
use shamir_query_types::batch::{BatchLimits, BatchRequest, BatchResponse, ExecPolicy, LimitKind};
use shamir_query_types::read::FieldId;
use shamir_query_types::wire::codec::{wire_encode, wire_encoded_len};
use shamir_storage::error::DbResult;
use shamir_types::access::Actor;

use crate::query::batch::tests::executor::common::test_repo_scope;
use crate::query::batch::{
    execute_batch, Authorized, BatchError, BatchResolver, ExecScope, TableResolver,
};
use crate::query::TableRef;
use crate::repo::repo_types::BoxRepoFactory;
use crate::repo::RepoInstance;
use crate::table::{TableConfig, TableManager};
use crate::tx::RepoCore;

/// The one stored row; every estimate and every encoding of it is longer.
const ROW: usize = 10 * 1024;
/// A bound the row passes.
const NARROW: usize = 8 * 1024;
/// A bound it does not reach, by the estimate neither.
const WIDE: usize = 64 * 1024;

struct Resolver(RepoInstance);

#[async_trait::async_trait]
impl TableResolver for Resolver {
    async fn resolve(&self, table: &TableRef) -> DbResult<TableManager> {
        self.0.get_table(&table.table).await
    }
}

#[async_trait::async_trait]
impl BatchResolver for Resolver {
    async fn resolve_repo(&self, _: &str) -> DbResult<RepoCore> {
        Ok(self.0.core.clone())
    }
}

async fn field_scope(resolver: &Resolver) -> Rc<dyn FieldResolver> {
    let table = resolver.0.get_table("rows").await.unwrap();
    let interner = table.interner().get().await.unwrap();
    let key = interner.touch_ind("pad").unwrap().into_key();
    let id = FieldId::new(key.id()).unwrap();
    table.interner().persist().await.unwrap();
    Rc::new(LocalFieldDictionary::from_pairs([("pad", id)]).unwrap())
}

async fn setup() -> Resolver {
    let resolver = Resolver(
        RepoInstance::from_factory(
            "main".into(),
            BoxRepoFactory::in_memory(),
            vec![TableConfig::new("rows")],
        )
        .await
        .unwrap(),
    );
    let fields = field_scope(&resolver).await;
    let mut seed = Batch::new();
    seed.try_insert(
        "seed",
        insert("rows").row(doc().set("pad", "x".repeat(ROW)).unwrap()),
        fields.as_ref(),
    )
    .unwrap();
    seed.scopes([test_repo_scope(&resolver.0, "main").await]);
    run(&resolver, &seed.build(), None).await.unwrap();
    resolver
}

/// Read the row, shown or not, and insert a short one, in one transaction.
async fn read_and_insert(resolver: &Resolver, shown: bool) -> BatchRequest {
    let fields = field_scope(resolver).await;
    let mut batch = Batch::new();
    batch.transactional().return_flagged();
    let read = Query::from("rows").with_scope(Rc::clone(&fields)).limit(1);
    if shown {
        batch.try_query("read", read).unwrap();
    } else {
        batch.try_query_silent("read", read).unwrap();
    }
    batch
        .try_insert(
            "write",
            insert("rows").row(doc().set("pad", "y").unwrap()),
            fields.as_ref(),
        )
        .unwrap();
    batch.scopes([test_repo_scope(&resolver.0, "main").await]);
    batch.build()
}

async fn run(
    resolver: &Resolver,
    request: &BatchRequest,
    max_reply_bytes: Option<usize>,
) -> Result<BatchResponse, BatchError> {
    let policy = ExecPolicy {
        enforce_result_size: true,
        max_reply_bytes,
        ..ExecPolicy::EMBEDDED
    };
    let auth = Authorized::unchecked(request, Actor::System, "test").with_policy(policy);
    execute_batch(auth, resolver, None, None).await
}

#[test]
fn reply_bound_in_doubt_starts_at_seven_eighths_and_uses_wide_arithmetic() {
    let limits = BatchLimits {
        max_result_size: usize::MAX,
        ..BatchLimits::default()
    };
    let scope = ExecScope::root_with_result_size(&limits, true).with_max_reply_bytes(Some(800));

    scope.charge_bytes(699).unwrap();
    assert_eq!(scope.reply_bound_in_doubt(), None);
    scope.charge_bytes(1).unwrap();
    assert_eq!(scope.reply_bound_in_doubt(), Some(800));

    let huge =
        ExecScope::root_with_result_size(&limits, true).with_max_reply_bytes(Some(usize::MAX));
    huge.charge_bytes(usize::MAX as u64).unwrap();
    assert_eq!(huge.reply_bound_in_doubt(), Some(usize::MAX));
}

#[tokio::test]
async fn a_transaction_with_a_reply_that_is_too_long_is_not_committed() {
    let resolver = setup().await;
    let request = read_and_insert(&resolver, true).await;
    let before = resolver.0.current_commit_version().await.unwrap();

    let error = run(&resolver, &request, Some(NARROW)).await.unwrap_err();
    let BatchError::LimitExceeded { kind, actual, max } = error else {
        panic!("expected the refusal of the size, got {error:?}");
    };
    assert_eq!((kind, max), (LimitKind::ResultBytes, NARROW as u64));
    assert!(actual > ROW as u64, "measured {actual}");
    let after = resolver.0.current_commit_version().await.unwrap();
    assert_eq!(after, before, "nothing of the transaction is in effect");
}

#[tokio::test]
async fn a_transaction_whose_reply_has_room_is_committed() {
    let resolver = setup().await;
    // Passed by the work alone, not reached at all, not set.
    for (shown, bound) in [(false, Some(NARROW)), (true, Some(WIDE)), (true, None)] {
        let request = read_and_insert(&resolver, shown).await;
        let before = resolver.0.current_commit_version().await.unwrap();
        let response = run(&resolver, &request, bound).await.unwrap();
        let committed = response.transaction.as_ref().unwrap().is_committed();
        assert!(committed, "shown: {shown}, bound: {bound:?}");
        assert!(resolver.0.current_commit_version().await.unwrap() > before);
        // The measure is the encoding.
        for result in response.results.values() {
            let bytes = wire_encode(result).unwrap();
            assert_eq!(wire_encoded_len(result).unwrap(), bytes.len());
        }
    }
}
