//! A schema that was read can be set again: its rules hold field ids, and the
//! client declares the dictionary they belong to.

use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl;
use shamir_query_builder::dict::{DictError, FieldResolver};
use shamir_query_builder::filter;
use shamir_query_builder::response::BatchResponseExt;
use shamir_query_builder::val;
use shamir_query_types::admin::FieldRuleDto;
use shamir_query_types::batch::{BatchOp, BatchRequest};
use shamir_query_types::filter::FilterValue;
use shamir_query_types::read::receipts::{SchemaGetReceipt, SchemaReceiptDto};
use shamir_query_types::read::{QueryRecord, ScopeTable, TypedReplyDto};
use shamir_query_types::wire::codec::{wire_decode, wire_encode};

use super::server::{connect, refusal, rows, Fake, INC, INC2};

/// An expression, a list, a nested field and a choice as defaults.
fn rules(scope: &dyn FieldResolver) -> Result<Vec<FieldRuleDto>, DictError> {
    let city = || val::col(scope, ["address", "city"]);
    let list = FilterValue::Array(vec![val::lit(1), val::lit(2.0), city()?]);
    let choice = val::cond(filter::eq(scope, "age", 18)?, city()?, val::null());
    Ok(vec![
        ddl::field(["age"])
            .int()
            .default(val::func("math/abs", [val::col(scope, "age")?]))
            .build(scope)?,
        ddl::field(["address"]).any().default(list).build(scope)?,
        ddl::field(["address", "city"])
            .string()
            .default(choice)
            .build(scope)?,
    ])
}

fn schema_of(batch: &BatchRequest) -> &Vec<FieldRuleDto> {
    let entry = batch.queries.values().next().expect("one op");
    let BatchOp::SetTableSchema(op) = &entry.op else {
        panic!("expected set_table_schema, got {:?}", entry.op);
    };
    &op.schema
}

// Red before: the rules ask for no name, so their ids went without a dictionary
// and the client refused the batch.
#[tokio::test]
async fn a_schema_that_was_read_is_set_again_with_the_same_bytes() {
    let server = Fake::new(&["age", "address", "city"]).on_batch(|fake, batch| {
        if batch
            .scopes
            .iter()
            .any(|scope| scope.incarnation.as_slice() != fake.incarnation)
        {
            return refusal(shamir_query_types::wire::WireFaultCode::DictionaryMismatch);
        }
        let asked = batch.queries.values().next().expect("one op");
        if !matches!(asked.op, BatchOp::GetTableSchema(_)) {
            return rows(Vec::new());
        }
        let receipt = SchemaReceiptDto::Get(SchemaGetReceipt {
            table: "users".to_owned(),
            repo: "main".to_owned(),
            schema: schema_of(&fake.batches[0]).clone(),
            schema_version: 1,
        });
        let record = QueryRecord::TypedReply(Box::new(TypedReplyDto::SchemaReceipt(receipt)));
        rows(vec![(0, vec![record])])
    });
    let (client, fake) = connect(server);
    client
        .execute_named("db", |batch, names| {
            let main = names.repo("main");
            let set = ddl::set_table_schema("users").rules(rules(main.as_ref())?);
            Ok(batch.set_table_schema_scoped("set", set, &main))
        })
        .await
        .expect("set");

    let reply = client
        .execute_named("db", |batch, _| {
            Ok(batch.get_table_schema("get", ddl::get_table_schema("users")))
        })
        .await
        .expect("read");
    let [QueryRecord::TypedReply(record)] = reply.response.rows(&reply.handles) else {
        panic!("expected one typed record");
    };
    let TypedReplyDto::SchemaReceipt(SchemaReceiptDto::Get(receipt)) = record.as_ref() else {
        panic!("expected a schema, got {record:?}");
    };
    let origin = receipt.schema[0]
        .path
        .dictionary_origin()
        .expect("schema rules retain their dictionary origin");
    assert_eq!(origin.database, "db");
    assert_eq!(origin.repo, "main");
    assert_eq!(origin.incarnation, INC);
    let typed_bytes = wire_encode(&receipt.schema).expect("encode receipt rules");
    let plain: Vec<FieldRuleDto> = wire_decode(&typed_bytes).expect("decode receipt rules");
    assert!(plain[0].path.dictionary_origin().is_none());
    client
        .execute_named("db", |batch, names| {
            let set = ddl::set_table_schema("users").rules(receipt.schema.clone());
            Ok(batch.set_table_schema_scoped("again", set, &names.repo("main")))
        })
        .await
        .expect("set again");

    // The ordinary `execute` holds the rules to their dictionary as well:
    // another repository, and a newer incarnation of the same one.
    let batches_before_ordinary = fake.lock().expect("fake state").batches.len();
    for (repo, incarnation) in [("other", INC), ("main", INC2)] {
        let mut batch = Batch::new();
        let set = ddl::set_table_schema("users")
            .repo(repo)
            .rules(receipt.schema.clone());
        batch.set_table_schema("ordinary", set);
        let mut request = batch.try_into_request().expect("batch");
        request.scopes.push(ScopeTable {
            repo: repo.to_owned(),
            incarnation: incarnation.to_vec(),
        });
        let error = client
            .execute("db", request)
            .await
            .expect_err("typed rule ids belong to another dictionary");
        assert!(
            matches!(&error, crate::error::ClientError::NotSent(message)
                if message.contains("read the schema again")),
            "{repo}: {error}"
        );
    }
    assert_eq!(
        fake.lock().expect("fake state").batches.len(),
        batches_before_ordinary,
        "nothing of it must be sent"
    );

    fake.lock().expect("fake state").incarnation = INC2;
    let batches_before_cross_repo = fake.lock().expect("fake state").batches.len();
    let error = client
        .execute_named("db", |batch, names| {
            let set = ddl::set_table_schema("users")
                .repo("other")
                .rules(receipt.schema.clone());
            Ok(batch.set_table_schema_scoped("wrong_repo", set, &names.repo("other")))
        })
        .await
        .expect_err("typed rule ids belong to main");
    assert!(
        matches!(&error, crate::error::ClientError::NotSent(message)
            if message.contains("repo \"main\"") && message.contains("read the schema again")),
        "{error}"
    );
    assert_eq!(
        fake.lock().expect("fake state").batches.len(),
        batches_before_cross_repo,
        "cross-repository typed rules must be refused before sending"
    );
    fake.lock().expect("fake state").incarnation = INC2;

    let error = client
        .execute_named("db", |batch, names| {
            let set = ddl::set_table_schema("users").rules(receipt.schema.clone());
            Ok(batch.set_table_schema_scoped("stale", set, &names.repo("main")))
        })
        .await
        .expect_err("the old typed ids must not be retried after replacement");
    assert!(
        matches!(&error, crate::error::ClientError::Db { code, .. }
            if code == "dictionary_mismatch"),
        "{error}"
    );

    let fake = fake.lock().expect("fake state");
    assert_eq!(fake.batches.len(), batches_before_cross_repo + 1);
    assert_eq!(
        fake.batches.last().expect("one stale request").scopes[0].incarnation,
        INC.to_vec()
    );
    let [first, _, again, stale] = fake.batches.as_slice() else {
        panic!("expected four batches: {:?}", fake.log);
    };
    let bytes = |batch: &BatchRequest| wire_encode(schema_of(batch)).expect("encode rules");
    assert_eq!(bytes(first), bytes(again));
    assert_eq!(bytes(again), bytes(stale));
    assert_eq!(again.scopes, first.scopes);
    assert_eq!(again.scopes[0].incarnation, INC.to_vec());
    assert_eq!(stale.scopes[0].incarnation, INC.to_vec());
}
