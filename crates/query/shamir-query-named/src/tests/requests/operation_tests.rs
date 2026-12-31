//! What a request tells of its operations: where they stand and what they do.

use shamir_query_types::batch::{BatchOp, BatchRequest, ForEachOp, SubBatchOp};
use shamir_query_types::wire::DbRequest;

use crate::tests::cases::{
    admin, batches, ddl, filters, migrations, reads, roots, streams, writes, Case,
};
use crate::{parse, parse_with_draft, NamedOperation};

/// Every operation under `batch` with its slots, containers included.
pub(super) fn walk<'b>(
    batch: &'b BatchRequest,
    outer: &[u64],
    found: &mut Vec<(Vec<u64>, &'b BatchOp)>,
) {
    for (slot, entry) in &batch.queries {
        let slots = [outer, &[slot.0]].concat();
        if let BatchOp::Batch(SubBatchOp { batch, .. })
        | BatchOp::ForEach(ForEachOp { batch, .. }) = &entry.op
        {
            walk(batch, &slots, found);
        }
        found.push((slots, &entry.op));
    }
}

/// The path is that of the text at every depth, but for a leading `@`, which is
/// no part of an alias.
#[test]
fn an_operation_is_found_by_its_slots() {
    let request = parse(
        br#"{
            "op": "execute",
            "query_version": 5,
            "db": "app",
            "batch": {
                "id": 1,
                "queries": {
                    "all": {"from": "users"},
                    "my loop": {
                        "over": [1],
                        "bind_row": "row",
                        "for_each": {
                            "id": 1,
                            "queries": {
                                "inner": {
                                    "batch": {
                                        "id": 1,
                                        "queries": {
                                            "one": {"from": "users"},
                                            "@gone": {"drop_table": "users", "repo": "main"}
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }"#,
    )
    .unwrap_or_else(|error| panic!("{error}"));
    let operation = |path: &str, op| {
        Some(NamedOperation {
            path: path.to_owned(),
            op,
        })
    };
    assert_eq!(
        request.operation(&[0]),
        operation("$.batch.queries.all", "from")
    );
    assert_eq!(
        request.operation(&[1]),
        operation(r#"$.batch.queries["my loop"]"#, "for_each")
    );
    assert_eq!(
        request.operation(&[1, 0, 1]),
        operation(
            r#"$.batch.queries["my loop"].for_each.queries.inner.batch.queries.gone"#,
            "drop_table"
        )
    );
    // No such slot, no body under a read, and no slot at all.
    for slots in [&[2][..], &[0, 0], &[1, 0, 2], &[]] {
        assert_eq!(request.operation(slots), None, "{slots:?}");
    }
    let ping = parse(br#"{"op": "ping"}"#).unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(ping.operation(&[0]), None);
}

/// Of a batch this is what the server calls a write, but for the operations
/// named here. A subscription is the caller's own, and done twice it is there
/// twice. The next two change what only this node keeps. A name that is
/// registered twice is registered once.
#[test]
fn what_a_request_changes() {
    const OTHERWISE: [&str; 5] = [
        "subscribe",
        "unsubscribe",
        "reset_shape_stats",
        "cancel_journal_hold",
        "interner_touch",
    ];
    const CHANGING_REQUESTS: [&str; 9] = [
        "tx_commit",
        "create_scram_user",
        "set_superuser",
        "set_replicator",
        "change_password_verify",
        "add_auth_key",
        "revoke_auth_key",
        "logout",
        "kick_sessions",
    ];
    let cases = [
        admin(),
        batches(),
        ddl(),
        filters(),
        migrations(),
        reads(),
        roots(),
        streams(),
        writes(),
    ];
    let mut met = Vec::new();
    for Case { name, named, .. } in cases.iter().flatten() {
        let parsed = parse_with_draft(named.as_bytes());
        let (request, draft) = parsed.unwrap_or_else(|error| panic!("{name}: {error}"));
        let changes = match &draft {
            DbRequest::Execute { batch, .. } | DbRequest::TxExecute { batch, .. } => {
                let mut operations = Vec::new();
                walk(batch, &[], &mut operations);
                let changing = operations.iter().filter(|(slots, op)| {
                    let found = request.operation(slots);
                    let found = found.unwrap_or_else(|| panic!("{name}: nothing at {slots:?}"));
                    match op {
                        BatchOp::Batch(_) => assert_eq!(found.op, "batch", "{name}"),
                        BatchOp::ForEach(_) => assert_eq!(found.op, "for_each", "{name}"),
                        op if OTHERWISE.contains(&found.op) => {
                            met.push(found.op);
                            return !op.is_write();
                        }
                        op => return op.is_write(),
                    }
                    false
                });
                changing.count() > 0
            }
            _ => {
                let op = CHANGING_REQUESTS.iter().find(|op| **op == request.op());
                met.extend(op);
                op.is_some()
            }
        };
        assert_eq!(request.changes(), changes, "{name}");
    }
    for op in OTHERWISE.iter().chain(&CHANGING_REQUESTS) {
        assert!(met.contains(op), "no case with {op}");
    }
}

/// Records wait for the commit of an open transaction. All else that changes
/// something is in effect at once.
#[test]
fn what_a_rollback_does_not_undo() {
    let administers = |operation: &str| {
        let text = format!(
            r#"{{
                "op": "tx_execute",
                "query_version": 5,
                "db": "app",
                "tx_handle": 1,
                "batch": {{
                    "id": 1,
                    "queries": {{"all": {{"from": "users"}}, "one": {operation}}}
                }}
            }}"#
        );
        let request = parse(text.as_bytes()).unwrap_or_else(|error| panic!("{error}: {text}"));
        request.administers()
    };
    for (operation, stays) in [
        (r#"{"from": "users"}"#, false),
        (r#"{"insert_into": "users", "values": [{"age": 1}]}"#, false),
        (r#"{"create_table": "notes", "repo": "main"}"#, true),
        (r#"{"cancel_journal_hold": "h1", "repo": "main"}"#, true),
        (
            r#"{
                "batch": {
                    "id": 1,
                    "queries": {"new": {"create_table": "notes", "repo": "main"}}
                }
            }"#,
            true,
        ),
    ] {
        assert_eq!(administers(operation), stays, "{operation}");
    }
}
