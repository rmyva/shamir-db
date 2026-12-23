//! Computed decimals travel as numbers in the rows of a live server.

use shamir_client::builder::response::BatchResponseExt;
use shamir_client::builder::select;
use shamir_client::builder::write::{doc, insert};
use shamir_client::builder::Query;
use shamir_client::{Client, QueryValue};
use shamir_query_types::filter::FilterValue;

use crate::common::{boot, create_db_and_items, options};

const DB: &str = "computed_numbers";

fn close_to(row: &QueryValue, field: &str, expected: f64) {
    match row.get(field) {
        Some(QueryValue::F64(value)) => {
            assert!((value - expected).abs() < 1e-9, "{field}: {value}")
        }
        other => panic!("{field}: expected a float, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn statistics_and_functions_answer_with_numbers() {
    let matrix = boot().await;
    let client = Client::connect(options(matrix.tcp))
        .await
        .expect("admin login");
    create_db_and_items(&client, DB).await;
    client
        .execute_named(DB, |batch, names| {
            let mut rows = Vec::new();
            for n in [2_i64, 4, 4, 4, 5, 5, 7, 9] {
                rows.push(doc().set("n", n)?);
            }
            Ok(batch.try_insert("add", insert("items").rows(rows), &names.repo("main"))?)
        })
        .await
        .expect("seed");

    let reply = client
        .execute_named(DB, |batch, names| {
            let main = names.repo("main");
            let fold = |name: &str| select::agg_fn(main.as_ref(), name, "n", 0);
            let stats = Query::from("items").with_scope(main.clone()).select([
                select::named("sd", fold("stddev")?),
                select::named("var", fold("variance")?),
                select::named("mean", fold("avg")?),
                select::named("total", fold("sum")?),
                select::named("spread", fold("range")?),
            ]);
            let stats = batch.try_query("stats", stats)?;
            let calls = Query::from("items").with_scope(main.clone()).select([
                select::named("root", select::func("math/sqrt", [FilterValue::Int(2)], 0)),
                select::named("whole", select::func("math/abs", [FilterValue::Int(-3)], 0)),
            ]);
            let calls = batch.try_query("calls", calls)?;
            Ok((stats, calls))
        })
        .await
        .expect("computed query");

    let (stats, calls) = &reply.handles;
    let rows: Vec<QueryValue> = reply.response.rows_as(stats).expect("statistics");
    close_to(&rows[0], "sd", 2.0);
    close_to(&rows[0], "var", 4.0);
    close_to(&rows[0], "mean", 5.0);
    assert_eq!(rows[0].get("total"), Some(&QueryValue::Int(40)));
    assert_eq!(rows[0].get("spread"), Some(&QueryValue::Int(7)));

    let rows: Vec<QueryValue> = reply.response.rows_as(calls).expect("functions");
    assert_eq!(rows.len(), 8);
    close_to(&rows[0], "root", std::f64::consts::SQRT_2);
    assert_eq!(rows[0].get("whole"), Some(&QueryValue::Int(3)));

    client.close().await;
    matrix.shutdown().await;
}
