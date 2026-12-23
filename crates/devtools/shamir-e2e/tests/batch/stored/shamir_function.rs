//! A `lang = "shamir"` function: the source travels, the server compiles it.

use shamir_client::builder::ddl;
use shamir_client::builder::FilterValue;
use shamir_client::QueryValue;
use shamir_query_types::write::DVal;

use super::fixture::Fixture;

const V1: &str = "@entry procedure answer() -> i64 { return 41; }";
const V2: &str = "@entry procedure answer() -> i64 { return 42; }";

async fn call(fixture: &Fixture) -> QueryValue {
    fixture
        .client
        .call(&fixture.db, "main", "answer", Vec::<FilterValue>::new())
        .await
        .expect("call")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn shamir_function_is_checked_created_called_replaced_and_exported() {
    let fixture = Fixture::boot("shamirfn").await;

    let checked = fixture
        .admin(
            ddl::check_function()
                .lang("shamir")
                .source(V1)
                .build()
                .expect("check builder"),
        )
        .await;
    assert_eq!(checked[0], DVal::Bool(true));

    fixture
        .admin(
            ddl::create_function("answer")
                .lang("shamir")
                .source(V1)
                .build()
                .expect("create builder"),
        )
        .await;
    assert_eq!(call(&fixture).await, QueryValue::Int(41));

    let replace = |tag: String| {
        ddl::create_function("answer")
            .lang("shamir")
            .source(V2)
            .replace()
            .hmac(tag)
            .build()
            .expect("replace builder")
    };
    let tag = fixture.sign(&replace(String::new()));
    fixture.admin(replace(tag)).await;
    assert_eq!(call(&fixture).await, QueryValue::Int(42));

    let exported = fixture.admin(ddl::export_function("answer")).await;
    assert_eq!(exported[1], DVal::String(V2.into()));

    fixture.shutdown().await;
}
