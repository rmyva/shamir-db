//! `QueryResult` is `#[non_exhaustive]`, so the engine's byte accounting
//! (`shamir-engine` `query/batch/runner/result_size.rs`) cannot list its fields
//! exhaustively. This crate can: a new field stops this test from compiling
//! until it is listed here AND charged there.

use crate::read::QueryResult;

#[test]
fn every_query_result_field_is_accounted_for() {
    let QueryResult {
        receipt: _,
        records: _,
        stats: _,
        pagination: _,
        value: _,
        explain: _,
        skipped: _,
        versions: _,
        corrupt_records: _,
        op_id: _,
        ddl_status: _,
    } = QueryResult::default();
}
