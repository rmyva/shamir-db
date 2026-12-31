//! A schema that was read can be set again: its rules hold field ids, and the
//! client declares the dictionary they belong to.

use shamir_query_builder::ddl;
use shamir_query_builder::dict::{DictError, FieldResolver};
use shamir_query_builder::filter;
use shamir_query_builder::response::BatchResponseExt;
use shamir_query_builder::val;
use shamir_query_types::admin::FieldRuleDto;
use shamir_query_types::batch::{BatchOp, BatchRequest};
use shamir_query_types::filter::FilterValue;
use shamir_query_types::read::receipts::{SchemaGetReceipt, SchemaReceiptDto};
use shamir_query_types::read::{QueryRecord, TypedReplyDto};
use shamir_query_types::wire::codec::wire_encode;

use super::server::{connect, rows, Fake, INC};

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
    client
        .execute_named("db", |batch, names| {
            let set = ddl::set_table_schema("users").rules(receipt.schema.clone());
            Ok(batch.set_table_schema_scoped("again", set, &names.repo("main")))
        })
        .await
        .expect("set again");

    let fake = fake.lock().expect("fake state");
    let [first, _, again] = fake.batches.as_slice() else {
        panic!("expected three batches: {:?}", fake.log);
    };
    let bytes = |batch: &BatchRequest| wire_encode(schema_of(batch)).expect("encode rules");
    assert_eq!(bytes(first), bytes(again));
    assert_eq!(again.scopes, first.scopes);
    assert_eq!(again.scopes[0].incarnation, INC.to_vec());
}
