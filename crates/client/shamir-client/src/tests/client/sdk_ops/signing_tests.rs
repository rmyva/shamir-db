//! `Client::sign_op`: every gated builder gets the tag of this session over
//! the canonical bytes the server checks. The shared vectors pin those bytes
//! and the signer itself in `shamir-query-types`.

use std::mem::discriminant;

use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl::{self, GroupRef, ResourceRef, Retention};
use shamir_query_types::admin::PurgeScope;
use shamir_query_types::hmac::{
    canonical_batch_op, compute_tag_hex, derive_session_hmac_key, supplied_hmac,
};

use crate::client::{LifecycleHooks, TEST_INTERNAL_IDENTITY};
use crate::{BatchOp, Client};

const DB: &str = "signing";

fn client() -> Client {
    let (_server, client_side) = tokio::io::duplex(64);
    let (reader, writer) = tokio::io::split(client_side);
    Client::for_test(reader, writer, LifecycleHooks::default())
}

fn expected_tag(op: &BatchOp) -> String {
    let key = derive_session_hmac_key(&TEST_INTERNAL_IDENTITY);
    let canonical = canonical_batch_op(DB, op).expect("canonical");
    compute_tag_hex(&key, &canonical)
}

fn group() -> GroupRef {
    GroupRef::Name { name: "g".into() }
}

fn table() -> ResourceRef {
    ResourceRef::Table {
        table: [DB.into(), "main".into(), "t".into()],
    }
}

#[tokio::test]
async fn every_gated_builder_is_signed_for_the_session() {
    let c = client();
    let retention = Retention {
        max_age_secs: None,
        max_count: Some(3),
        min_count: None,
    };
    let signed = [
        c.sign_op(DB, ddl::drop_db("d")),
        c.sign_op(DB, ddl::drop_repo("r")),
        c.sign_op(DB, ddl::drop_table("t").cascade()),
        c.sign_op(DB, ddl::drop_index("i", "t")),
        c.sign_op(DB, ddl::drop_user("u")),
        c.sign_op(DB, ddl::start_migration("t", "r2", "fjall")),
        c.sign_op(DB, ddl::commit_migration("m")),
        c.sign_op(DB, ddl::rollback_migration("m")),
        c.sign_op(DB, ddl::grant_role("role", "u")),
        c.sign_op(DB, ddl::revoke_role("role", "u")),
        c.sign_op(DB, ddl::chmod(table(), 0o640)),
        c.sign_op(DB, ddl::chown(table(), 7)),
        c.sign_op(DB, ddl::chgrp(table(), Some(7))),
        c.sign_op(DB, ddl::create_user("u", "a long enough password")),
        c.sign_op(DB, ddl::set_retention("t", retention)),
        c.sign_op(
            DB,
            ddl::purge_history("t", PurgeScope::OlderThanAge { age_secs: 60 }),
        ),
        c.sign_op(DB, ddl::create_group("g")),
        c.sign_op(DB, ddl::drop_group(group())),
        c.sign_op(DB, ddl::rename_group(group(), "g2")),
        c.sign_op(DB, ddl::add_group_member(group(), 7)),
        c.sign_op(DB, ddl::remove_group_member(group(), 7)),
        c.sign_op(DB, ddl::create_function("f").wasm("AAAA").replace()),
        c.sign_op(DB, ddl::create_validator("v").wasm("AAAA").replace()),
        c.sign_op(DB, ddl::drop_function("f")),
        c.sign_op(DB, ddl::drop_validator("v")),
        c.sign_op(DB, ddl::drop_replication_profile("p")),
        c.sign_op(DB, ddl::drop_publication("p")),
        c.sign_op(DB, ddl::drop_subscription("s")),
    ];
    let mut kinds = Vec::new();
    for result in signed {
        let op = result.expect("sign");
        assert_eq!(
            supplied_hmac(&op),
            Some(expected_tag(&op).as_str()),
            "{op:?}"
        );
        let kind = discriminant(&op);
        assert!(!kinds.contains(&kind), "duplicate operation {op:?}");
        kinds.push(kind);
    }
}

#[tokio::test]
async fn signing_replaces_a_tag_and_reaches_into_a_sub_batch() {
    let c = client();
    let mut inner = Batch::new();
    inner
        .try_drop_table("d", ddl::drop_table("t").hmac("stale"))
        .expect("inner op");
    let mut outer = Batch::new();
    outer.sub_batch_no_bind("s", inner.build());
    let request = outer.build();
    let container = request.queries.values().next().expect("entry").op.clone();

    let BatchOp::Batch(sub) = c.sign_op(DB, container).expect("sign") else {
        panic!("expected the sub-batch");
    };
    let nested = &sub.batch.queries.values().next().expect("nested").op;
    assert_eq!(supplied_hmac(nested), Some(expected_tag(nested).as_str()));
}
