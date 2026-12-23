//! Refused writes over a live server: each schema rule has its own code and the
//! field path, several refusals travel nested, and DDL that an index resolves
//! says so.

use shamir_client::builder::batch::Batch;
use shamir_client::builder::ddl;
use shamir_client::builder::dict::FieldResolver;
use shamir_client::builder::filter;
use shamir_client::builder::write::{delete, doc, insert};
use shamir_client::{Client, ClientError};
use shamir_query_types::admin::FieldRuleDto;
use shamir_query_types::batch::BatchOp;
use shamir_query_types::filter::FilterValue;
use shamir_query_types::hmac::{canonical_batch_op, compute_tag_hex, derive_session_hmac_key};
use shamir_query_types::wire::{WireFault, WireFaultCode};

use crate::common::{boot, create_db_and_items, options, repo_field_dict};

const DB: &str = "write_refusals";

async fn write(
    client: &Client,
    table: &'static str,
    row: &[(&'static str, FilterValue)],
    transactional: bool,
) -> Result<Option<WireFault>, ClientError> {
    let reply = client
        .execute_named(DB, |batch, names| {
            let mut fields = doc();
            for (name, value) in row {
                fields = fields.set(*name, value.clone())?;
            }
            if transactional {
                batch.transactional();
            }
            Ok(batch.try_insert("w", insert(table).row(fields), &names.repo("main"))?)
        })
        .await?;
    Ok(reply.response.transaction.and_then(|info| info.reason))
}

async fn run(client: &Client, op: impl Into<BatchOp>) -> Result<(), ClientError> {
    let mut batch = Batch::new();
    batch.id(30);
    batch.op("op", op.into());
    client.execute(DB, batch.build()).await.map(|_| ())
}

/// Replace the rules of `table`; `scope` is what they were lowered through.
async fn set_rules(
    client: &Client,
    table: &str,
    rules: impl IntoIterator<Item = FieldRuleDto>,
    scope: &dyn FieldResolver,
) -> Result<(), ClientError> {
    let mut batch = Batch::new();
    batch.id(31);
    batch.set_table_schema_scoped("op", ddl::set_table_schema(table).rules(rules), scope);
    client.execute(DB, batch.build()).await.map(|_| ())
}

fn refused<T: std::fmt::Debug>(result: Result<T, ClientError>) -> (String, ClientError) {
    let error = result.expect_err("expected a refusal");
    let ClientError::Db { code, .. } = &error else {
        panic!("expected a database refusal, got {error:?}");
    };
    let code = code.clone();
    (code, error)
}

/// Codes and field ids, in the order of the reply.
fn faults(faults: &[WireFault]) -> Vec<(WireFaultCode, Vec<u64>)> {
    faults
        .iter()
        .map(|fault| {
            let path = fault.path.as_ref().expect("a field path");
            (
                fault.code,
                path.segments().iter().map(|id| id.get()).collect(),
            )
        })
        .collect()
}

async fn setup(client: &Client) {
    create_db_and_items(client, DB).await;
    let mut tables = Batch::new();
    tables.id(2);
    tables.create_table("p", ddl::create_table("parents").repo("main"));
    tables.create_table("k", ddl::create_table("kids").repo("main"));
    client
        .execute(DB, tables.build())
        .await
        .expect("create tables");
    let dict = repo_field_dict(
        client,
        DB,
        "main",
        &["name", "age", "email", "code", "id", "parent"],
    )
    .await;
    let scope = dict.as_ref();

    let mut indexes = Batch::new();
    indexes.id(3);
    indexes
        .try_create_index(
            "parents_id",
            ddl::create_index("parents_id", "parents").field("id"),
            scope,
        )
        .expect("index builds");
    indexes
        .try_create_index(
            "items_code",
            ddl::create_index("items_code", "items").field("code"),
            scope,
        )
        .expect("index builds");
    client
        .execute(DB, indexes.build())
        .await
        .expect("create indexes");

    let rules = [
        ddl::field(["name"]).string().max_len(5).required(),
        ddl::field(["age"]).int().min(0).max(10),
        ddl::field(["email"]).string().format("email"),
        ddl::field(["code"]).int().unique(),
    ]
    .map(|rule| rule.build(scope).expect("rule builds"));
    set_rules(client, "items", rules, scope)
        .await
        .expect("schema of items");
    let parent = ddl::field(["parent"])
        .int()
        .foreign_key("parents", "id")
        .build(scope)
        .expect("rule builds");
    set_rules(client, "kids", [parent], scope)
        .await
        .expect("schema of kids");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn refusals_name_the_rule_and_the_field() {
    let matrix = boot().await;
    let client = Client::connect(options(matrix.tcp))
        .await
        .expect("admin login");
    setup(&client).await;
    let id = |name: &str| {
        client
            .resolve_field(DB, "main", name)
            .expect("registered field")
    };
    let text = |value: &str| FilterValue::String(value.to_string());

    // One refusal is the fault itself.
    let (code, error) = refused(write(&client, "items", &[("name", text("abcdefg"))], false).await);
    assert_eq!(code, "too_long", "{error}");
    assert_eq!(
        faults(error.field_faults()),
        [(WireFaultCode::TooLong, vec![id("name")])]
    );
    assert!(!error.is_retryable());
    assert!(error.to_string().contains("fields=[name]"), "{error}");

    // Several travel nested, each with its path.
    let row = [("age", FilterValue::Int(20)), ("email", text("x"))];
    let (code, error) = refused(write(&client, "items", &row, false).await);
    assert_eq!(code, "validation", "{error}");
    let mut got = faults(error.field_faults());
    got.sort_by_key(|(code, _)| *code as u64);
    assert_eq!(
        got,
        [
            (WireFaultCode::MissingRequired, vec![id("name")]),
            (WireFaultCode::OutOfRange, vec![id("age")]),
            (WireFaultCode::BadFormat, vec![id("email")]),
        ]
    );

    // An aborted transaction carries the same fault as its reason.
    let row = [("name", FilterValue::Int(5))];
    let reason = write(&client, "items", &row, true)
        .await
        .expect("an abort is a reply")
        .expect("abort reason");
    assert_eq!(reason.code, WireFaultCode::TypeMismatch);
    let path = reason.path.expect("path");
    assert_eq!(path.segments()[0].get(), id("name"));

    // The declared dictionary names the path of the abort reason.
    let aborted = client
        .execute_named(DB, |batch, names| {
            batch.transactional();
            let row = doc().set("name", FilterValue::Int(5))?;
            Ok(batch.try_insert("w", insert("items").row(row), &names.repo("main"))?)
        })
        .await
        .expect("an abort is a reply");
    let reason = aborted
        .response
        .transaction
        .as_ref()
        .and_then(|info| info.reason.as_ref())
        .expect("abort reason");
    assert_eq!(
        client.refused_field_names(&aborted, reason).await,
        Some(vec!["name".to_owned()])
    );

    // Schema `unique` and `foreign_key` arrive under their existing codes.
    let row = [("name", text("a")), ("code", FilterValue::Int(1))];
    write(&client, "items", &row, false)
        .await
        .expect("first row");
    let (code, error) = refused(write(&client, "items", &row, false).await);
    assert_eq!(code, "unique_violation", "{error}");
    let (code, error) =
        refused(write(&client, "kids", &[("parent", FilterValue::Int(7))], false).await);
    assert_eq!(code, "fk_violation", "{error}");
    assert_eq!(
        faults(error.field_faults()),
        [(WireFaultCode::FkViolation, vec![id("parent")])]
    );

    // DDL refusals with their own remedy.
    let dict = repo_field_dict(&client, DB, "main", &["name", "age", "parent"]).await;
    let unique = ddl::field(["name"])
        .string()
        .unique()
        .build(dict.as_ref())
        .expect("rule builds");
    let (code, error) = refused(set_rules(&client, "parents", [unique], dict.as_ref()).await);
    assert_eq!(code, "unique_requires_index", "{error}");
    let unindexed = ddl::field(["parent"])
        .int()
        .foreign_key("items", "age")
        .build(dict.as_ref())
        .expect("rule builds");
    let (code, error) = refused(set_rules(&client, "parents", [unindexed], dict.as_ref()).await);
    assert_eq!(code, "fk_requires_index", "{error}");

    // A referenced table cannot be dropped.
    let drop_parents = |tag: String| {
        ddl::drop_table("parents")
            .hmac(tag)
            .build()
            .expect("tag attached")
    };
    let canonical = canonical_batch_op(DB, &drop_parents(String::new())).expect("canonical");
    let key = derive_session_hmac_key(&client.session_id());
    let tag = compute_tag_hex(&key, &canonical);
    let (code, error) = refused(run(&client, drop_parents(tag)).await);
    assert_eq!(code, "still_referenced", "{error}");

    client.close().await;
    matrix.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_filter_that_lost_its_scope_is_refused_before_the_send() {
    let matrix = boot().await;
    let client = Client::connect(options(matrix.tcp))
        .await
        .expect("admin login");
    create_db_and_items(&client, DB).await;
    let scope = repo_field_dict(&client, DB, "main", &["name"]).await;
    let filter = filter::eq(scope.as_ref(), "name", "x").expect("lowers");

    let mut lost = Batch::new();
    lost.try_delete("d", delete("items").where_(filter.clone()))
        .expect("registers");
    let (code, error) = refused(client.execute(DB, lost.build()).await);
    assert_eq!(code, "unknown_repo_scope", "{error}");
    assert!(error.to_string().contains("not sent"), "{error}");
    assert!(!error.is_outcome_unknown());

    let mut declared = Batch::new();
    declared
        .try_delete("d", delete("items").where_(filter).scoped(scope))
        .expect("registers");
    client
        .execute(DB, declared.build())
        .await
        .expect("a declared filter is sent");

    client.close().await;
    matrix.shutdown().await;
}
