//! Production-site DB batch response codec contract tests.

#![cfg(feature = "query-builder")]

use crate::error::ErrorKind;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::shamir_query_types::read::ReadQuery;

#[test]
fn rv_sdk_6d2497ca_db_batch_validation_classifies_user_error() {
    // Numeric contract: `Batch::id` takes a u64 slot value; a duplicate op
    // registration defers a DuplicateAlias that `try_build` surfaces.
    let mut batch = Batch::new();
    batch.id(0);
    batch.query("dup", ReadQuery::new("first"));
    batch.query("dup", ReadQuery::new("second"));
    let error = crate::db::batch_request(&batch).expect_err("invalid batch");
    assert_eq!(error.kind(), ErrorKind::User);
}

#[test]
fn rv_sdk_6d2497ca_db_codec_and_host_categories_are_distinct() {
    assert_eq!(
        crate::Error::codec("batch encode/decode").kind(),
        ErrorKind::Codec
    );
    assert_eq!(
        crate::Error::host("empty host response").kind(),
        ErrorKind::Host
    );
}
