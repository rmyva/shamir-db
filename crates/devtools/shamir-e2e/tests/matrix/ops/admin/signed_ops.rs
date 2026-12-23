//! Every HMAC-gated batch operation against a live server: refused with a
//! wrong tag, past the gate once `Client::sign_op` tagged it.

use shamir_client::builder::batch::Batch;
use shamir_client::builder::ddl::{self, GroupRef, ResourceRef, Retention};
use shamir_client::{BatchOp, Client, ClientError};
use shamir_query_types::admin::PurgeScope;

use crate::common::{boot, create_db_and_items, options};

const DB: &str = "signed_ops";
const WRONG: &str = "0000000000000000000000000000000000000000000000000000000000000000";
const GATE_REFUSALS: [&str; 3] = ["access_denied", "hmac_required", "hmac_mismatch"];

/// Every gated operation, each carrying a wrong tag. Most targets do not
/// exist: the gate is checked before execution.
fn wrongly_tagged() -> Vec<BatchOp> {
    let ghost = || GroupRef::Name {
        name: "ghost".into(),
    };
    let items = || ResourceRef::Table {
        table: [DB.into(), "main".into(), "items".into()],
    };
    let retention = Retention {
        max_age_secs: None,
        max_count: Some(3),
        min_count: None,
    };
    let purge = PurgeScope::OlderThanAge { age_secs: 86_400 };
    let mut nested = Batch::new();
    nested
        .try_drop_table("d", ddl::drop_table("ghost").if_exists().hmac(WRONG))
        .expect("nested op");
    let mut outer = Batch::new();
    outer.sub_batch_no_bind("s", nested.build());
    let sub_batch = outer
        .build()
        .queries
        .values()
        .next()
        .expect("sub-batch entry")
        .op
        .clone();

    let built = [
        ddl::drop_db("ghost").if_exists().hmac(WRONG).build(),
        ddl::drop_repo("ghost").if_exists().hmac(WRONG).build(),
        ddl::drop_table("ghost").if_exists().hmac(WRONG).build(),
        ddl::drop_index("ghost", "items")
            .if_exists()
            .hmac(WRONG)
            .build(),
        ddl::drop_user("ghost").if_exists().hmac(WRONG).build(),
        ddl::start_migration("ghost", "ghost_repo", "fjall")
            .hmac(WRONG)
            .build(),
        ddl::commit_migration("ghost").hmac(WRONG).build(),
        ddl::rollback_migration("ghost").hmac(WRONG).build(),
        ddl::grant_role("reader", "ghost").hmac(WRONG).build(),
        ddl::revoke_role("reader", "ghost").hmac(WRONG).build(),
        ddl::chmod(items(), 0o640).hmac(WRONG).build(),
        ddl::chown(items(), 1).hmac(WRONG).build(),
        ddl::chgrp(items(), None).hmac(WRONG).build(),
        ddl::create_user("signed_user", "a long enough password")
            .hmac(WRONG)
            .build(),
        ddl::set_retention("ghost", retention).hmac(WRONG).build(),
        ddl::purge_history("ghost", purge).hmac(WRONG).build(),
        ddl::create_group("signed_group").hmac(WRONG).build(),
        ddl::drop_group(ghost()).if_exists().hmac(WRONG).build(),
        ddl::rename_group(ghost(), "ghost2").hmac(WRONG).build(),
        ddl::add_group_member(ghost(), 1).hmac(WRONG).build(),
        ddl::remove_group_member(ghost(), 1).hmac(WRONG).build(),
        ddl::create_function("signed_fn")
            .wasm("AAAA")
            .replace()
            .hmac(WRONG)
            .build(),
        ddl::create_validator("signed_validator")
            .wasm("AAAA")
            .replace()
            .hmac(WRONG)
            .build(),
        ddl::drop_function("ghost").if_exists().hmac(WRONG).build(),
        ddl::drop_validator("ghost").if_exists().hmac(WRONG).build(),
        ddl::drop_replication_profile("ghost").hmac(WRONG).build(),
        ddl::drop_publication("ghost").hmac(WRONG).build(),
        ddl::drop_subscription("ghost").hmac(WRONG).build(),
    ];
    built
        .into_iter()
        .map(|op| op.expect("builder"))
        .chain([sub_batch])
        .collect()
}

async fn send(client: &Client, op: BatchOp) -> Result<(), ClientError> {
    let mut batch = Batch::new();
    batch.id(12);
    batch.op("op", op);
    let request = batch.try_build().expect("batch builds");
    client.execute(DB, request).await.map(|_| ())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn every_signed_operation_passes_the_gate_and_a_wrong_tag_does_not() {
    let matrix = boot().await;
    let client = Client::connect(options(matrix.tcp)).await.expect("connect");
    create_db_and_items(&client, DB).await;

    let ops = wrongly_tagged();
    assert_eq!(ops.len(), 29, "28 gated operations and a sub-batch");
    for op in ops {
        let refused = send(&client, op.clone()).await;
        assert!(
            matches!(&refused, Err(ClientError::Db { code, .. }) if code == "hmac_mismatch"),
            "wrong tag on {op:?}: {refused:?}"
        );

        let signed = client.sign_op(DB, op.clone()).expect("sign");
        let outcome = send(&client, signed).await;
        match &outcome {
            Ok(()) => {}
            Err(ClientError::Db { code, .. }) if !GATE_REFUSALS.contains(&code.as_str()) => {}
            Err(error) => panic!("signed {op:?} did not pass the gate: {error}"),
        }
    }

    client.close().await;
    matrix.shutdown().await;
}
