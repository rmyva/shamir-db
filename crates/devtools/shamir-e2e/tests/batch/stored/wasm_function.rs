//! WASM function lifecycle: create, call, check, export, replace, rename, drop.

use shamir_client::builder::ddl;
use shamir_client::builder::FilterValue;
use shamir_client::QueryValue;
use shamir_query_types::write::DVal;

use super::fixture::{module_returning, Fixture};

async fn call(fixture: &Fixture, name: &str) -> QueryValue {
    fixture
        .client
        .call(&fixture.db, "main", name, Vec::<FilterValue>::new())
        .await
        .expect("call")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn wasm_function_lifecycle_over_the_network() {
    let fixture = Fixture::boot("wasmfn").await;
    let one = module_returning(b"\xa3one");
    let two = module_returning(b"\xa3two");

    let checked = fixture
        .admin(
            ddl::check_function()
                .wasm(one.as_str())
                .build()
                .expect("check builder"),
        )
        .await;
    assert_eq!(checked[0], DVal::Bool(true));
    let hash = checked[4].clone();

    let created = fixture
        .admin(
            ddl::create_function("fn_one")
                .wasm(one.as_str())
                .build()
                .expect("create builder"),
        )
        .await;
    assert_eq!(created, vec![DVal::String("fn_one".into())]);
    assert_eq!(
        call(&fixture, "fn_one").await,
        QueryValue::Str("one".into())
    );

    let described = fixture
        .client
        .describe_function(&fixture.db, "fn_one")
        .await
        .expect("describe");
    assert_eq!(described.lang, "wasm");
    let exported = fixture.admin(ddl::export_function("fn_one")).await;
    assert_eq!(exported, vec![DVal::String(one.clone()), DVal::Null, hash]);

    let replace = |tag: String| {
        ddl::create_function("fn_one")
            .wasm(two.as_str())
            .replace()
            .hmac(tag)
            .build()
            .expect("replace builder")
    };
    let tag = fixture.sign(&replace(String::new()));
    fixture.admin(replace(tag)).await;
    assert_eq!(
        call(&fixture, "fn_one").await,
        QueryValue::Str("two".into())
    );

    fixture
        .admin(ddl::rename_function("fn_one", "fn_two"))
        .await;
    assert_eq!(
        call(&fixture, "fn_two").await,
        QueryValue::Str("two".into())
    );
    assert_eq!(
        fixture.admin(ddl::export_function("fn_two")).await[0],
        DVal::String(two.clone())
    );

    let drop_op = |tag: String| {
        ddl::drop_function("fn_two")
            .hmac(tag)
            .build()
            .expect("drop builder")
    };
    let tag = fixture.sign(&drop_op(String::new()));
    let dropped = fixture.admin(drop_op(tag)).await;
    assert_eq!(dropped[1], DVal::Bool(true));
    assert!(fixture
        .client
        .describe_function(&fixture.db, "fn_two")
        .await
        .is_err());

    fixture.shutdown().await;
}
