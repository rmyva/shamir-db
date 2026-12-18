use crate::security::perimeter::http_rest::AllowedOperation;
use shamir_collections::new_map;
use shamir_connect::server::token::{Endpoint, TokenMode};
use shamir_query_builder::batch::{Batch, IntoBatchOp, Subscribe};
use shamir_query_builder::ddl::list::list_tables;
use shamir_query_builder::ddl::{access_tree, describe_table, get_table_schema, list_databases};
use shamir_query_builder::dict::LocalFieldDictionary;
use shamir_query_builder::write::{delete, doc, insert, update, upsert};
use shamir_query_types::batch::{BatchOp, BatchRequest};
use shamir_query_types::read::{BindingSlot, FieldId, ReadQuery, ScopeTable};
use shamir_query_types::wire::DbRequest;
use shamir_query_types::write::DVal;

use super::super::scope::{classify_request, Decision};

fn batch_with(op: impl IntoBatchOp) -> BatchRequest {
    let mut batch = Batch::new();
    batch.op("q", op);
    batch.build()
}

fn execute(op: impl IntoBatchOp, db: &str) -> DbRequest {
    DbRequest::Execute {
        query_version: 1,
        db: db.into(),
        batch: batch_with(op),
    }
}

/// Dictionary scope lowering the single field spelling `x` used by the
/// write fixtures.
fn write_scope() -> LocalFieldDictionary {
    LocalFieldDictionary::from_pairs([("x", FieldId::new(1).expect("field id"))])
        .expect("write fixture dictionary")
}

#[test]
fn scoped_tokens_cannot_cancel_requests() {
    let cancel =
        shamir_query_builder::cancel_request(shamir_query_types::admin::activity::RequestExecId(1));
    let direct = execute(cancel.clone(), "db");
    let nested = execute(
        BatchOp::Batch(shamir_query_types::batch::SubBatchOp {
            batch: batch_with(cancel),
            bind: new_map(),
        }),
        "db",
    );
    let allow = [String::from("db")];
    for endpoint in [Endpoint::Rest, Endpoint::Ws] {
        for mode in [TokenMode::ReadOnly, TokenMode::ReadWrite] {
            for request in [&direct, &nested] {
                assert_eq!(
                    classify_request(request, mode, Some(&allow), endpoint),
                    Decision::Denied("token_request_denied")
                );
            }
        }
    }
}

#[test]
fn shape_statistics_are_denied_for_every_token_mode_channel_and_scope() {
    // R4b-4: the shape-statistics surface is a SCRAM-session surface only.
    // A scoped database allowlist must never admit the listing, and no
    // token may wipe the registry, on either endpoint.
    let ops = [
        shamir_query_builder::wire::admin::list_shape_stats(
            shamir_query_types::admin::shape_stats::ListShapeStatsReq {
                repo: "main".into(),
                limit: None,
            },
        ),
        shamir_query_builder::wire::admin::reset_shape_stats(
            shamir_query_types::admin::shape_stats::ResetShapeStatsReq {
                repo: "main".into(),
            },
        ),
    ];
    let allow = [String::from("db")];
    for op in ops {
        let direct = execute(op.clone(), "db");
        let nested = execute(
            BatchOp::Batch(shamir_query_types::batch::SubBatchOp {
                batch: batch_with(op),
                bind: new_map(),
            }),
            "db",
        );
        for endpoint in [Endpoint::Rest, Endpoint::Ws] {
            for mode in [TokenMode::ReadOnly, TokenMode::ReadWrite] {
                for databases in [None, Some(allow.as_slice())] {
                    for request in [&direct, &nested] {
                        assert_eq!(
                            classify_request(request, mode, databases, endpoint),
                            Decision::Denied("token_request_denied")
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn rest_request_allowlist_and_rest_only_transaction_class_are_distinct() {
    for request in [
        DbRequest::Ping,
        DbRequest::WaitForVisibility {
            query_version: 1,
            db: "db".into(),
            repo: "main".into(),
            version: 1,
            visibility_wait: shamir_query_types::batch::VisibilityWait::Strict,
        },
        DbRequest::GetDdlOpStatus {
            db: "db".into(),
            repo: "main".into(),
            table: "t".into(),
            op_id: "ddl".into(),
        },
        execute(
            shamir_query_builder::query::Query::from("t")
                .build()
                .expect("query builder"),
            "db",
        ),
    ] {
        assert!(matches!(
            classify_request(&request, TokenMode::ReadOnly, None, Endpoint::Rest),
            Decision::Allowed(_)
        ));
    }
    let tx_outside_scope = DbRequest::TxBegin {
        query_version: 1,
        db: "outside".into(),
        repo: "main".into(),
        isolation: None,
    };
    assert_eq!(
        classify_request(
            &tx_outside_scope,
            TokenMode::ReadOnly,
            Some(&["inside".into()]),
            Endpoint::Rest
        ),
        Decision::NotSupported("not_supported_over_rest")
    );
}

#[test]
fn readonly_denies_each_data_write_class_and_readwrite_admits_it() {
    let scope = write_scope();
    let value = doc().set_dval("x", DVal::Int(1));
    let insert_op = insert("t")
        .row(value.clone())
        .build(&scope)
        .expect("insert builder");
    let writes = [
        execute(insert_op, "db"),
        execute(
            update("t")
                .set(value.clone())
                .where_(shamir_query_types::filter::Filter::And {
                    filters: Vec::new(),
                })
                .scoped(std::rc::Rc::new(write_scope()))
                .build()
                .expect("update builder"),
            "db",
        ),
        execute(
            upsert("t")
                .key(value.clone())
                .value(value.clone())
                .scoped(std::rc::Rc::new(write_scope()))
                .build()
                .expect("set builder"),
            "db",
        ),
        execute(
            delete("t")
                .where_(shamir_query_types::filter::Filter::And {
                    filters: Vec::new(),
                })
                .build()
                .expect("delete builder"),
            "db",
        ),
        {
            let mut batch = Batch::new();
            batch.call(
                "q",
                "f",
                Vec::<shamir_query_types::filter::FilterValue>::new(),
            );
            DbRequest::Execute {
                query_version: 1,
                db: "db".into(),
                batch: batch.build(),
            }
        },
    ];
    for write in &writes {
        assert_eq!(
            classify_request(write, TokenMode::ReadOnly, None, Endpoint::Rest),
            Decision::Denied("token_read_only")
        );
        assert_eq!(
            classify_request(write, TokenMode::ReadWrite, None, Endpoint::Rest),
            Decision::Allowed(AllowedOperation::Execute)
        );
    }
}

#[test]
fn nested_write_in_zero_iteration_for_each_is_read_only_denied() {
    let write = batch_with(
        insert("t")
            .row(doc())
            .build(&write_scope())
            .expect("insert builder"),
    );
    let for_each = batch_with(BatchOp::ForEach(shamir_query_types::batch::ForEachOp {
        over: shamir_query_types::filter::FilterValue::Array(Vec::new()),
        bind_row: BindingSlot(0),
        batch: write,
    }));
    let nested = batch_with(BatchOp::Batch(shamir_query_types::batch::SubBatchOp {
        batch: for_each,
        bind: new_map(),
    }));
    let request = DbRequest::Execute {
        query_version: 1,
        db: "db".into(),
        batch: nested,
    };
    assert_eq!(
        classify_request(&request, TokenMode::ReadOnly, None, Endpoint::Rest),
        Decision::Denied("token_read_only")
    );
    assert_eq!(
        classify_request(&request, TokenMode::ReadWrite, None, Endpoint::Rest),
        Decision::Allowed(AllowedOperation::Execute)
    );
}

#[test]
fn database_allowlist_applies_to_requests_and_access_tree() {
    let allowed = ["one".to_owned()];
    let outside = DbRequest::WaitForVisibility {
        query_version: 1,
        db: "two".into(),
        repo: "main".into(),
        version: 1,
        visibility_wait: shamir_query_types::batch::VisibilityWait::Strict,
    };
    let inside = DbRequest::WaitForVisibility {
        query_version: 1,
        db: "one".into(),
        repo: "main".into(),
        version: 1,
        visibility_wait: shamir_query_types::batch::VisibilityWait::Strict,
    };
    assert_eq!(
        classify_request(
            &outside,
            TokenMode::ReadOnly,
            Some(&allowed),
            Endpoint::Rest
        ),
        Decision::Denied("token_database_denied")
    );
    assert_eq!(
        classify_request(&inside, TokenMode::ReadOnly, Some(&allowed), Endpoint::Rest),
        Decision::Allowed(AllowedOperation::WaitForVisibility)
    );
    for db in [Some("one".to_owned()), Some("two".to_owned()), None] {
        let access_op = match db.as_ref() {
            Some(db) => access_tree().db(db),
            None => access_tree(),
        };
        let access = execute(access_op, "one");
        let expected = if db.as_deref() == Some("one") {
            Decision::Allowed(AllowedOperation::Execute)
        } else {
            Decision::Denied("token_database_denied")
        };
        assert_eq!(
            classify_request(&access, TokenMode::ReadOnly, Some(&allowed), Endpoint::Rest),
            expected
        );
    }
    let list = execute(list_databases(), "one");
    assert_eq!(
        classify_request(&list, TokenMode::ReadOnly, Some(&allowed), Endpoint::Rest),
        Decision::Denied("token_database_denied")
    );
}

#[test]
fn top_level_introspection_is_allowed_and_nested_introspection_denied() {
    let introspection = [
        list_tables().into_batch_op(),
        access_tree().into_batch_op(),
        describe_table("t").into_batch_op(),
        get_table_schema("t").into_batch_op(),
    ];
    for op in introspection {
        let batch = batch_with(op);
        let request = DbRequest::Execute {
            query_version: 1,
            db: "db".into(),
            batch: batch.clone(),
        };
        assert_eq!(
            classify_request(&request, TokenMode::ReadOnly, None, Endpoint::Rest),
            Decision::Allowed(AllowedOperation::Execute)
        );
        let nested = batch_with(BatchOp::Batch(shamir_query_types::batch::SubBatchOp {
            batch,
            bind: new_map(),
        }));
        let request = DbRequest::Execute {
            query_version: 1,
            db: "db".into(),
            batch: nested,
        };
        assert_eq!(
            classify_request(&request, TokenMode::ReadOnly, None, Endpoint::Rest),
            Decision::Denied("token_request_denied")
        );
    }
    let nested_for_each = batch_with(BatchOp::ForEach(shamir_query_types::batch::ForEachOp {
        over: shamir_query_types::filter::FilterValue::Array(Vec::new()),
        bind_row: BindingSlot(0),
        batch: batch_with(list_tables()),
    }));
    let request = DbRequest::Execute {
        query_version: 1,
        db: "db".into(),
        batch: nested_for_each,
    };
    assert_eq!(
        classify_request(&request, TokenMode::ReadWrite, None, Endpoint::Rest),
        Decision::Denied("token_request_denied")
    );
}

#[test]
fn ddl_representative_is_denied_for_both_token_modes() {
    let ddl = execute(shamir_query_builder::ddl::create_db("x").build(), "db");
    assert_eq!(
        classify_request(&ddl, TokenMode::ReadOnly, None, Endpoint::Rest),
        Decision::Denied("token_read_only")
    );
    assert_eq!(
        classify_request(&ddl, TokenMode::ReadWrite, None, Endpoint::Rest),
        Decision::Denied("token_request_denied")
    );
}

#[test]
fn top_level_admin_requests_are_denied_using_typed_variants() {
    let requests = [
        DbRequest::SetSuperuser {
            user: "u".into(),
            on: true,
            hmac: None,
        },
        DbRequest::SetReplicator {
            user: "u".into(),
            on: true,
            hmac: None,
        },
        DbRequest::CreateScramUser {
            name: "u".into(),
            password: "p".into(),
            roles: Vec::new(),
            hmac: None,
        },
        DbRequest::ChangePasswordChallenge {
            client_nonce_cp: vec![1],
        },
        DbRequest::ChangePasswordVerify(shamir_query_types::wire::ChangePasswordSecrets {
            client_proof_old: vec![1],
            new_salt: vec![2],
            new_stored_key: vec![3],
            new_server_key: vec![4],
        }),
        DbRequest::Repl(shamir_query_types::wire::ReplRequest::Hello {
            proto_ver: 1,
            node_id: "n".into(),
            capabilities: None,
        }),
        DbRequest::CreateApiToken {
            label: "t".into(),
            ttl_secs: None,
            mode: None,
            channels: None,
            databases: None,
            for_user: None,
            hmac: None,
        },
        DbRequest::ListApiTokens {
            for_user: None,
            hmac: None,
        },
        DbRequest::RevokeApiToken {
            id: "t".into(),
            hmac: None,
        },
        DbRequest::RevokeUserTokens {
            user: None,
            hmac: None,
        },
        shamir_query_builder::wire::admin::status(),
        shamir_query_builder::wire::admin::get_record(
            "db",
            "main",
            "t",
            shamir_types::types::record_id::RecordId::new(),
            [0u8; 16],
        ),
    ];
    for request in requests {
        assert_eq!(
            classify_request(&request, TokenMode::ReadOnly, None, Endpoint::Rest),
            Decision::Denied("token_request_denied")
        );
    }
}

#[test]
fn subscribe_and_unsubscribe_are_not_supported_over_rest() {
    let requests = [
        execute(BatchOp::Subscribe(Subscribe::table("t").build()), "db"),
        {
            let mut batch = Batch::new();
            batch.unsubscribe("q", 1);
            DbRequest::Execute {
                query_version: 1,
                db: "db".into(),
                batch: batch.build(),
            }
        },
    ];
    for request in requests {
        assert_eq!(
            classify_request(&request, TokenMode::ReadWrite, None, Endpoint::Rest),
            Decision::NotSupported("not_supported_over_rest")
        );
    }
}

#[test]
fn unsupported_transaction_and_cursor_requests_precede_database_denial() {
    let requests = [
        DbRequest::TxBegin {
            query_version: 1,
            db: "outside".into(),
            repo: "main".into(),
            isolation: None,
        },
        DbRequest::TxExecute {
            query_version: 1,
            db: "outside".into(),
            tx_handle: 1,
            batch: batch_with(
                shamir_query_builder::query::Query::from("t")
                    .build()
                    .expect("read query"),
            ),
        },
        DbRequest::TxCommit {
            query_version: 1,
            visibility_wait: None,
            db: "outside".into(),
            tx_handle: 1,
        },
        DbRequest::TxRollback {
            db: "outside".into(),
            tx_handle: 1,
        },
        DbRequest::CreateCursor {
            db: "outside".into(),
            query_version: 1,
            query: ReadQuery::new("t"),
            page_size: 10,
            scopes: vec![ScopeTable {
                repo: "main".into(),
                incarnation: vec![0u8; 16],
            }],
        },
        DbRequest::FetchNext {
            cursor_id: shamir_query_types::wire::CursorId(1),
            page_size: None,
        },
        DbRequest::CancelCursor {
            cursor_id: shamir_query_types::wire::CursorId(1),
        },
    ];
    for request in requests {
        assert_eq!(
            classify_request(
                &request,
                TokenMode::ReadOnly,
                Some(&["inside".into()]),
                Endpoint::Rest
            ),
            Decision::NotSupported("not_supported_over_rest")
        );
    }
}

#[test]
fn backup_status_is_denied_for_every_token_mode_channel_and_scope() {
    let request = execute(shamir_query_builder::ddl::backup_status(), "db");
    let allow = ["db".to_owned()];
    for endpoint in [Endpoint::Rest, Endpoint::Ws] {
        for mode in [TokenMode::ReadOnly, TokenMode::ReadWrite] {
            for databases in [None, Some(allow.as_slice())] {
                assert_eq!(
                    classify_request(&request, mode, databases, endpoint),
                    Decision::Denied("token_request_denied")
                );
            }
        }
    }
}

#[test]
fn operator_status_and_point_read_are_denied_for_every_token_mode_channel_and_scope() {
    // Admin-shell R5 PR3 (release design §3.3): the two new top-level
    // variants are NOT in the token read-only subset. A scoped database
    // allowlist must not override the refusal, whatever the payload's
    // db is — inside or outside the allowlist.
    let requests = [
        shamir_query_builder::wire::admin::status(),
        shamir_query_builder::wire::admin::get_record(
            "db",
            "main",
            "t",
            shamir_types::types::record_id::RecordId::new(),
            [0u8; 16],
        ),
        shamir_query_builder::wire::admin::get_record(
            "outside",
            "main",
            "t",
            shamir_types::types::record_id::RecordId::new(),
            [0u8; 16],
        ),
    ];
    let allow = ["db".to_owned()];
    let other = ["other".to_owned()];
    for endpoint in [Endpoint::Rest, Endpoint::Ws] {
        for mode in [TokenMode::ReadOnly, TokenMode::ReadWrite] {
            for databases in [None, Some(allow.as_slice()), Some(other.as_slice())] {
                for request in &requests {
                    assert_eq!(
                        classify_request(request, mode, databases, endpoint),
                        Decision::Denied("token_request_denied")
                    );
                }
            }
        }
    }
}
