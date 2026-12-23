//! Dictionary seeding helper for the shell harness: pulls the live repo
//! dictionary through the client's public op-60/op-61 API so seed batches
//! lower textual field spellings against real interned ids and carry the
//! server-issued dictionary incarnation fence.

use shamir_client::Client;
use shamir_query_builder::dict::LocalFieldDictionary;
use shamir_query_types::batch::BatchRequest;
use shamir_query_types::read::receipts::{SchemaReceiptDto, TypedReplyDto};
use shamir_query_types::read::{FieldId, QueryRecord, QueryResult, ScopeTable};
use shamir_query_types::write::DVal;

/// Live dictionary snapshot for one repo: the resolver the write builders
/// lower spellings through, plus the B.6 scope table carrying the
/// server-issued incarnation fence. Both halves are `Send`, so the snapshot
/// can cross the shell-test runtime boundary (`RepoDictionaryScope` carries
/// an `Rc` touch hook and cannot).
pub(crate) struct SeedScope {
    pub(crate) dict: LocalFieldDictionary,
    pub(crate) tables: Vec<ScopeTable>,
}

/// Dump the repo dictionary, touch `fields`, and build the live dictionary
/// snapshot and B.6 scope table from the delivered dictionary cache.
pub(crate) async fn dictionary_scope(
    client: &Client,
    db: &str,
    repo: &str,
    fields: &[&str],
) -> SeedScope {
    client
        .dump_repo(db, repo)
        .await
        .expect("seed: dictionary dump");
    client
        .touch_fields(db, repo, fields)
        .await
        .expect("seed: dictionary touch");
    let (incarnation, map) = client
        .repo_dictionary(db, repo)
        .expect("seed: repository dictionary snapshot");
    let mut dict = LocalFieldDictionary::new();
    for (id, name) in map.entries() {
        let field_id = FieldId::new(id).expect("dictionary field id is nonzero");
        dict.touch(name.as_str(), field_id)
            .expect("seed: dictionary touch");
    }
    SeedScope {
        dict,
        tables: vec![ScopeTable {
            repo: repo.to_string(),
            incarnation: incarnation.to_vec(),
        }],
    }
}

/// One bounded seed round-trip: execute `batch` on `db`, then require the
/// registered result to be exactly one numeric `DVal::Array` echo of
/// `expected` in declaration order.
pub(crate) async fn seed_expect(
    client: &Client,
    db: &str,
    _alias: &str,
    batch: BatchRequest,
    expected: &[DVal],
) {
    let response = client
        .execute(db, batch)
        .await
        .expect("seed batch executes");
    let result = response
        .results
        .get(&shamir_query_types::read::OpSlot(0))
        .expect("seed response carries the registered alias");
    assert_eq!(
        result.records.len(),
        1,
        "seed op must return exactly one record echoing the created item",
    );
    let QueryRecord::Result(DVal::Array(values), None) = &result.records[0] else {
        panic!(
            "seed op must return exactly one numeric array record, got {:?}",
            result.records[0]
        );
    };
    assert_eq!(
        values.as_slice(),
        expected,
        "seed op must return exactly one record echoing the created item",
    );
}

/// Require the typed `SetTableSchema` receipt 52 for `table` in `repo`.
pub(crate) fn assert_schema_mutation(
    result: &QueryResult,
    table: &str,
    repo: &str,
    schema_version: u64,
) {
    assert_eq!(
        result.records.len(),
        1,
        "set_table_schema returns one record"
    );
    let QueryRecord::TypedReply(reply) = &result.records[0] else {
        panic!(
            "set_table_schema must return its typed receipt, got {:?}",
            result.records[0]
        );
    };
    let TypedReplyDto::SchemaReceipt(SchemaReceiptDto::Mutation {
        operation_tag,
        receipt,
    }) = reply.as_ref()
    else {
        panic!("set_table_schema must return a schema mutation receipt");
    };
    assert_eq!(*operation_tag, 52);
    assert_eq!(receipt.table, Some(Some(table.to_string())));
    assert_eq!(receipt.repo, Some(Some(repo.to_string())));
    assert_eq!(receipt.ok, Some(Some(true)));
    assert_eq!(receipt.schema_version, schema_version);
    assert_eq!(receipt.removed, None);
}
