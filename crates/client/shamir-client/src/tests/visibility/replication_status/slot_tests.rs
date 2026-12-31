//! The replication-status expected-slot reader (reply-record ID 8, reader
//! side): the typed numeric slot and every negative — a Direct numeric
//! substitute, a wrong typed reply id, missing/extra records, and
//! untouched mixed generic data in other aliases of the same batch.
//!
//! Queries are built with the query builder except the byte/serde oracles.

use shamir_collections::TMap;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl;
use shamir_query_types::admin::{
    SeedInstallationState, SeedRepositoryLiveStatus, SeedStatusRow, SeedSubscriptionLiveStatus,
};
use shamir_query_types::batch::BatchResponse;
use shamir_query_types::read::{OpSlot, QueryRecord, QueryResult, TypedReplyDto};
use shamir_query_types::wire::{DbRequest, DbResponse};

use crate::client::{decode_replication_status, replication_status_via};
use crate::error::ClientError;

const ALIAS: &str = "result";

fn ordinary_row() -> SeedRepositoryLiveStatus {
    SeedRepositoryLiveStatus {
        db: String::from("d"),
        repo: String::from("r"),
        name: String::from("s"),
        state: String::from("paused"),
        subscription_state: String::from("paused"),
        status_message: None,
        last_terminal_reason: None,
        recorded_identity: None,
        observed_identity: None,
        upstream_bookmark: Some(5),
        next_pull_version: Some(6),
        local_consistent_version: Some(4),
        certified_gap_first: None,
        certified_gap_through: None,
        artifact_digest: None,
        source_db: None,
        source_repo: None,
        source_lineage_id: None,
        source_history_epoch: None,
        seed_source_version: None,
        local_baseline_version: None,
        schema_digest: None,
        installation_state: SeedInstallationState::Ordinary,
    }
}

fn envelope(rows: Vec<SeedStatusRow>) -> SeedSubscriptionLiveStatus {
    SeedSubscriptionLiveStatus {
        subscriptions: rows,
    }
}

fn results(entries: Vec<(OpSlot, Vec<QueryRecord>)>) -> TMap<OpSlot, QueryResult> {
    let mut results = TMap::default();
    for (slot, records) in entries {
        results.insert(slot, QueryResult::default().with_records(records));
    }
    results
}

fn batch_response(entries: Vec<(OpSlot, Vec<QueryRecord>)>) -> BatchResponse {
    BatchResponse::default()
        .with_id(0)
        .with_results(results(entries))
        .with_execution_plan(Vec::new())
        .with_edge_provenance(TMap::default())
        .with_execution_time_us(0)
        .with_transaction(None)
        .with_interner_delta(TMap::default())
}

fn direct_payload(value: shamir_types::types::value::QueryValue) -> QueryRecord {
    QueryRecord::Direct(value)
}

#[test]
fn numeric_slot_requires_typed_reply_id_8() {
    let typed = batch_response(vec![(
        OpSlot(0),
        vec![QueryRecord::TypedReply(Box::new(
            TypedReplyDto::SeedRepositoryStatusLive(envelope(vec![SeedStatusRow::Repository(
                Box::new(ordinary_row()),
            )])),
        ))],
    )]);
    let decoded = decode_replication_status(&typed, OpSlot(0), ALIAS).expect("typed slot decodes");
    assert_eq!(decoded.subscriptions.len(), 1);
}

#[test]
fn numeric_slot_refuses_a_direct_substitute_and_other_typed_ids() {
    let substitute = batch_response(vec![(
        OpSlot(0),
        vec![direct_payload(shamir_types::types::value::QueryValue::Map(
            TMap::default(),
        ))],
    )]);
    let result = decode_replication_status(&substitute, OpSlot(0), ALIAS);
    assert!(
        matches!(
            result,
            Err(ClientError::Protocol(message))
                if message.contains("expected typed reply record")
        ),
        "a Direct numeric substitute is not this slot",
    );
    let wrong_id = batch_response(vec![(
        OpSlot(0),
        vec![QueryRecord::TypedReply(Box::new(
            TypedReplyDto::ChangesSinceResponse(shamir_query_types::admin::ChangesSinceResponse {
                changes_since: 41,
                events: Vec::new(),
                gap_at: None,
                visible_through: None,
                lineage_id: None,
                history_epoch: None,
            }),
        ))],
    )]);
    let result = decode_replication_status(&wrong_id, OpSlot(0), ALIAS);
    assert!(
        matches!(result, Err(ClientError::Protocol(message)) if message.contains("expected typed reply record")),
        "a wrong typed reply id is refused",
    );
}

#[test]
fn slot_requires_exactly_one_record() {
    for records in [
        Vec::<QueryRecord>::new(),
        vec![
            direct_payload(shamir_types::types::value::QueryValue::Map(TMap::default())),
            direct_payload(shamir_types::types::value::QueryValue::Map(TMap::default())),
        ],
    ] {
        let response = batch_response(vec![(OpSlot(0), records)]);
        let result = decode_replication_status(&response, OpSlot(0), ALIAS);
        assert!(
            matches!(result, Err(ClientError::Protocol(message))
                if message.contains("exactly one payload record")),
            "0 or 2+ records are protocol errors",
        );
    }
}

#[test]
fn mixed_generic_data_in_other_aliases_is_untouched() {
    let user_data = shamir_types::types::value::QueryValue::Map({
        let mut map = TMap::default();
        map.insert(
            String::from("id"),
            shamir_types::types::value::QueryValue::Int(1),
        );
        map
    });
    let response = batch_response(vec![
        (
            OpSlot(0),
            vec![QueryRecord::TypedReply(Box::new(
                TypedReplyDto::SeedRepositoryStatusLive(envelope(Vec::new())),
            ))],
        ),
        (OpSlot(1), vec![direct_payload(user_data.clone())]),
    ]);
    let decoded = decode_replication_status(&response, OpSlot(0), ALIAS).expect("typed slot");
    assert!(decoded.subscriptions.is_empty());
    // The other alias is untouched: the reader never consumes it.
    let QueryRecord::Direct(row) = &response.results.get(&OpSlot(1)).unwrap().records[0] else {
        panic!("generic data stays a direct record");
    };
    assert_eq!(row, &user_data);
}

#[tokio::test]
async fn via_builds_the_builder_op_and_correlates_the_alias() {
    let mut batch = Batch::new();
    batch.op(ALIAS, ddl::replication_status());
    let request = batch.try_build().unwrap();
    assert_eq!(request.queries.len(), 1);
    assert!(matches!(
        request.queries.get(&OpSlot(0)).unwrap().op,
        shamir_query_types::batch::BatchOp::ReplicationStatus(_)
    ));

    let typed = envelope(vec![SeedStatusRow::Repository(Box::new(ordinary_row()))]);
    let response = batch_response(vec![(
        OpSlot(0),
        vec![QueryRecord::TypedReply(Box::new(
            TypedReplyDto::SeedRepositoryStatusLive(typed.clone()),
        ))],
    )]);
    let (observed_request, decoded) = {
        let observed = std::sync::Arc::new(std::sync::Mutex::new(None));
        let observed_for_send = observed.clone();
        let outcome = replication_status_via(
            |request: DbRequest| {
                let observed = observed_for_send.clone();
                async move {
                    let DbRequest::Execute { db, ref batch, .. } = &request else {
                        panic!("expected Execute");
                    };
                    assert_eq!(db, "app");
                    assert_eq!(batch.queries.len(), 1);
                    *observed.lock().unwrap() = Some(batch.clone());
                    Ok(DbResponse::Batch {
                        response: response.clone(),
                    })
                }
            },
            5,
            "app",
            ALIAS,
        )
        .await
        .expect("slot decodes");
        let sent = observed.lock().unwrap().take().expect("request observed");
        (sent, outcome)
    };
    assert!(observed_request.queries.contains_key(&OpSlot(0)));
    assert_eq!(decoded, typed);
}
