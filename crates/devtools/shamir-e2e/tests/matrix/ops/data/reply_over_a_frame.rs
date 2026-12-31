//! A reply over the 16 MiB of one frame, from a live server: its request is
//! refused, and the connection goes on serving the others.

use shamir_client::builder::response::BatchResponseExt;
use shamir_client::builder::write::{doc, Insert};
use shamir_client::builder::Query;
use shamir_client::{Client, ClientError, LostOutcome, QueryValue};
use shamir_query_types::batch::BatchLimits;

use crate::common::{boot, create_db_and_items, options};

const DB: &str = "over_a_frame";
const ROW_BYTES: usize = 1024 * 1024;
/// Together more than a frame, and less than the request and the server allow.
const ROWS: u64 = 18;

async fn seed(client: &Client) {
    create_db_and_items(client, DB).await;
    for n in 0..ROWS {
        client
            .execute_named(DB, |batch, names| {
                let row = doc()
                    .set("n", n as i64)?
                    .set("blob", "x".repeat(ROW_BYTES))?;
                let insert = Insert::with_repo("main", "items").row(row);
                Ok(batch.try_insert("w", insert, &names.repo("main"))?)
            })
            .await
            .expect("insert");
    }
}

/// How many of the first `rows` came back.
async fn read(client: &Client, rows: u64) -> Result<usize, ClientError> {
    let reply = client
        .execute_named(DB, |batch, names| {
            batch.limits(BatchLimits {
                max_result_size: 64 * 1024 * 1024,
                ..BatchLimits::default()
            });
            let items = Query::from("items").with_scope(names.repo("main"));
            Ok(batch.try_query("items", items.limit(rows))?)
        })
        .await?;
    let rows: Vec<QueryValue> = reply.response.rows_as(&reply.handles).expect("rows");
    Ok(rows.len())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_reply_over_a_frame_costs_only_its_own_request() {
    let matrix = boot().await;
    let tcp = Client::connect(options(matrix.tcp)).await.expect("tcp");
    seed(&tcp).await;
    let ws = Client::connect_ws(options(matrix.ws)).await.expect("ws");
    let quic = Client::connect_quic(options(matrix.quic))
        .await
        .expect("quic");

    for (transport, client) in [("tcp", &tcp), ("ws", &ws), ("quic", &quic)] {
        let (long, beside) = tokio::join!(read(client, ROWS), read(client, 1));
        match long {
            Err(ClientError::Db { code, outcome, .. }) => {
                assert_eq!(code, "result_too_large", "{transport}");
                assert_eq!(outcome, LostOutcome::NothingApplied, "{transport}");
            }
            other => panic!("{transport}: expected a refusal, got {other:?}"),
        }
        assert_eq!(beside.expect(transport), 1);
        assert_eq!(read(client, 2).await.expect(transport), 2);
    }

    tcp.close().await;
    ws.close().await;
    quic.close().await;
    matrix.shutdown().await;
}
