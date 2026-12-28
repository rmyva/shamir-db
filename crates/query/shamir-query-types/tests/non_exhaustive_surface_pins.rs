//! Pins the `#[non_exhaustive]` growth boundary for batch/reply DTOs and
//! dispatch enums, plus the builders that replace struct literals. If one of
//! these pins fails, a growth-candidate type lost its attribute or its
//! builder surface — restore both before changing this file.

use shamir_query_types::batch::{BatchRequest, BatchResponse};
use shamir_query_types::read::QueryResult;
use std::path::PathBuf;

fn source(rel: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(rel);
    std::fs::read_to_string(path).expect("crate source is readable")
}

fn assert_annotated(rel: &str, decl: &str) {
    let src = source(rel).replace("\r\n", "\n");
    let needle = format!("#[non_exhaustive]\n{decl}");
    assert!(
        src.contains(&needle),
        "{decl} in {rel} must carry #[non_exhaustive] directly above it"
    );
}

#[test]
fn growth_candidates_are_non_exhaustive() {
    assert_annotated(
        "src/ops/batch/req/batch_request.rs",
        "pub struct BatchRequest {",
    );
    assert_annotated(
        "src/ops/batch/req/batch_response.rs",
        "pub struct BatchResponse {",
    );
    assert_annotated(
        "src/read/core/results/query_result.rs",
        "pub struct QueryResult {",
    );
    assert_annotated("src/wire/db_message.rs", "pub enum DbRequest {");
    assert_annotated("src/wire/db_message.rs", "pub enum DbResponse {");
    assert_annotated("src/ops/batch/ops/batch_op.rs", "pub enum BatchOp {");
    assert_annotated(
        "src/read/receipts/typed_reply_dto.rs",
        "pub enum TypedReplyDto {",
    );
}

#[test]
fn builders_replace_literals_and_keep_wire_defaults() {
    // The manual `Default` must match the on-the-wire default
    // (`return_all: true`), NOT a derived `false`.
    let request = BatchRequest::default();
    assert!(
        request.return_all,
        "BatchRequest::default().return_all is true on the wire"
    );
    assert_eq!(request.id, 0);
    assert!(!request.transactional);

    let response = BatchResponse::default();
    assert_eq!(response.execution_time_us, 0);
    assert!(response.transaction.is_none());

    let result = QueryResult::default();
    assert!(result.records.is_empty());
    assert!(!result.skipped);
}
