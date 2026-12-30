//! Generated from wire-dictionary.json; do not hand-edit.

#[derive(Clone, Copy, Debug)]
pub struct Field {
    pub name: &'static str,
    pub ty: &'static str,
    pub index: u16,
}
#[derive(Clone, Copy, Debug)]
pub struct Variant {
    pub name: &'static str,
    pub id: u16,
    pub shape: &'static str,
    pub fields: &'static [Field],
}
#[derive(Clone, Copy, Debug)]
pub struct Type {
    pub name: &'static str,
    pub kind: &'static str,
    pub fields: &'static [Field],
    pub variants: &'static [Variant],
}

pub static TYPES: &[Type] = &[
    Type {
        name: "DbRequest",
        kind: "enum",
        fields: &[],
        variants: &[
            Variant {
                name: "ping",
                id: 0,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "wait_for_visibility",
                id: 1,
                shape: "struct",
                fields: &[
                    Field {
                        name: "query_version",
                        ty: "u32",
                        index: 0,
                    },
                    Field {
                        name: "db",
                        ty: "String",
                        index: 1,
                    },
                    Field {
                        name: "repo",
                        ty: "String",
                        index: 2,
                    },
                    Field {
                        name: "version",
                        ty: "u64",
                        index: 3,
                    },
                    Field {
                        name: "visibility_wait",
                        ty: "VisibilityWait",
                        index: 4,
                    },
                ],
            },
            Variant {
                name: "execute",
                id: 2,
                shape: "struct",
                fields: &[
                    Field {
                        name: "query_version",
                        ty: "u32",
                        index: 0,
                    },
                    Field {
                        name: "db",
                        ty: "String",
                        index: 1,
                    },
                    Field {
                        name: "batch",
                        ty: "BatchRequest",
                        index: 2,
                    },
                ],
            },
            Variant {
                name: "create_scram_user",
                id: 3,
                shape: "struct",
                fields: &[
                    Field {
                        name: "name",
                        ty: "String",
                        index: 0,
                    },
                    Field {
                        name: "password",
                        ty: "crate::auth::SecretString",
                        index: 1,
                    },
                    Field {
                        name: "roles",
                        ty: "Vec<String>",
                        index: 2,
                    },
                    Field {
                        name: "hmac",
                        ty: "Option<String>",
                        index: 3,
                    },
                ],
            },
            Variant {
                name: "tx_begin",
                id: 4,
                shape: "struct",
                fields: &[
                    Field {
                        name: "query_version",
                        ty: "u32",
                        index: 0,
                    },
                    Field {
                        name: "db",
                        ty: "String",
                        index: 1,
                    },
                    Field {
                        name: "repo",
                        ty: "String",
                        index: 2,
                    },
                    Field {
                        name: "isolation",
                        ty: "Option<IsolationLevel>",
                        index: 3,
                    },
                ],
            },
            Variant {
                name: "tx_execute",
                id: 5,
                shape: "struct",
                fields: &[
                    Field {
                        name: "query_version",
                        ty: "u32",
                        index: 0,
                    },
                    Field {
                        name: "db",
                        ty: "String",
                        index: 1,
                    },
                    Field {
                        name: "tx_handle",
                        ty: "u64",
                        index: 2,
                    },
                    Field {
                        name: "batch",
                        ty: "BatchRequest",
                        index: 3,
                    },
                ],
            },
            Variant {
                name: "tx_commit",
                id: 6,
                shape: "struct",
                fields: &[
                    Field {
                        name: "query_version",
                        ty: "u32",
                        index: 0,
                    },
                    Field {
                        name: "visibility_wait",
                        ty: "Option<VisibilityWait>",
                        index: 1,
                    },
                    Field {
                        name: "db",
                        ty: "String",
                        index: 2,
                    },
                    Field {
                        name: "tx_handle",
                        ty: "u64",
                        index: 3,
                    },
                ],
            },
            Variant {
                name: "tx_rollback",
                id: 7,
                shape: "struct",
                fields: &[
                    Field {
                        name: "db",
                        ty: "String",
                        index: 0,
                    },
                    Field {
                        name: "tx_handle",
                        ty: "u64",
                        index: 1,
                    },
                ],
            },
            Variant {
                name: "repl",
                id: 8,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "ReplRequest",
                    index: 0,
                }],
            },
            Variant {
                name: "change_password_challenge",
                id: 9,
                shape: "struct",
                fields: &[Field {
                    name: "client_nonce_cp",
                    ty: "Vec<u8>",
                    index: 0,
                }],
            },
            Variant {
                name: "change_password_verify",
                id: 10,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "ChangePasswordSecrets",
                    index: 0,
                }],
            },
            Variant {
                name: "set_superuser",
                id: 11,
                shape: "struct",
                fields: &[
                    Field {
                        name: "user",
                        ty: "String",
                        index: 0,
                    },
                    Field {
                        name: "on",
                        ty: "bool",
                        index: 1,
                    },
                    Field {
                        name: "hmac",
                        ty: "Option<String>",
                        index: 2,
                    },
                ],
            },
            Variant {
                name: "set_replicator",
                id: 12,
                shape: "struct",
                fields: &[
                    Field {
                        name: "user",
                        ty: "String",
                        index: 0,
                    },
                    Field {
                        name: "on",
                        ty: "bool",
                        index: 1,
                    },
                    Field {
                        name: "hmac",
                        ty: "Option<String>",
                        index: 2,
                    },
                ],
            },
            Variant {
                name: "create_cursor",
                id: 17,
                shape: "struct",
                fields: &[
                    Field {
                        name: "query_version",
                        ty: "u32",
                        index: 0,
                    },
                    Field {
                        name: "db",
                        ty: "String",
                        index: 1,
                    },
                    Field {
                        name: "query",
                        ty: "ReadQuery",
                        index: 2,
                    },
                    Field {
                        name: "page_size",
                        ty: "u32",
                        index: 3,
                    },
                ],
            },
            Variant {
                name: "fetch_next",
                id: 18,
                shape: "struct",
                fields: &[
                    Field {
                        name: "cursor_id",
                        ty: "CursorId",
                        index: 0,
                    },
                    Field {
                        name: "page_size",
                        ty: "Option<u32>",
                        index: 1,
                    },
                ],
            },
            Variant {
                name: "cancel_cursor",
                id: 19,
                shape: "struct",
                fields: &[Field {
                    name: "cursor_id",
                    ty: "CursorId",
                    index: 0,
                }],
            },
            Variant {
                name: "get_ddl_op_status",
                id: 20,
                shape: "struct",
                fields: &[
                    Field {
                        name: "db",
                        ty: "String",
                        index: 0,
                    },
                    Field {
                        name: "repo",
                        ty: "String",
                        index: 1,
                    },
                    Field {
                        name: "table",
                        ty: "String",
                        index: 2,
                    },
                    Field {
                        name: "op_id",
                        ty: "String",
                        index: 3,
                    },
                ],
            },
            Variant {
                name: "status",
                id: 21,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "get_record",
                id: 22,
                shape: "struct",
                fields: &[
                    Field {
                        name: "db",
                        ty: "String",
                        index: 0,
                    },
                    Field {
                        name: "repo",
                        ty: "String",
                        index: 1,
                    },
                    Field {
                        name: "table",
                        ty: "String",
                        index: 2,
                    },
                    Field {
                        name: "key",
                        ty: "RecordId",
                        index: 3,
                    },
                ],
            },
            Variant {
                name: "list_auth_keys",
                id: 28,
                shape: "struct",
                fields: &[Field {
                    name: "for_user",
                    ty: "Option<String>",
                    index: 0,
                }],
            },
            Variant {
                name: "begin_auth_key_enrollment",
                id: 29,
                shape: "struct",
                fields: &[
                    Field {
                        name: "for_user",
                        ty: "Option<String>",
                        index: 0,
                    },
                    Field {
                        name: "algorithm",
                        ty: "AuthKeyAlgorithm",
                        index: 1,
                    },
                    Field {
                        name: "public_key",
                        ty: "Vec<u8>",
                        index: 2,
                    },
                    Field {
                        name: "label",
                        ty: "String",
                        index: 3,
                    },
                ],
            },
            Variant {
                name: "add_auth_key",
                id: 30,
                shape: "struct",
                fields: &[
                    Field {
                        name: "for_user",
                        ty: "Option<String>",
                        index: 0,
                    },
                    Field {
                        name: "challenge_id",
                        ty: "String",
                        index: 1,
                    },
                    Field {
                        name: "public_key",
                        ty: "Vec<u8>",
                        index: 2,
                    },
                    Field {
                        name: "signature",
                        ty: "Vec<u8>",
                        index: 3,
                    },
                ],
            },
            Variant {
                name: "revoke_auth_key",
                id: 31,
                shape: "struct",
                fields: &[
                    Field {
                        name: "for_user",
                        ty: "Option<String>",
                        index: 0,
                    },
                    Field {
                        name: "kid",
                        ty: "String",
                        index: 1,
                    },
                ],
            },
            Variant {
                name: "logout",
                id: 32,
                shape: "struct",
                fields: &[Field {
                    name: "other_sessions",
                    ty: "bool",
                    index: 0,
                }],
            },
            Variant {
                name: "kick_sessions",
                id: 33,
                shape: "struct",
                fields: &[
                    Field {
                        name: "user",
                        ty: "String",
                        index: 0,
                    },
                    Field {
                        name: "session",
                        ty: "Option<u64>",
                        index: 1,
                    },
                    Field {
                        name: "hmac",
                        ty: "Option<String>",
                        index: 2,
                    },
                ],
            },
            Variant {
                name: "open_rest_session",
                id: 34,
                shape: "struct",
                fields: &[Field {
                    name: "authority",
                    ty: "String",
                    index: 0,
                }],
            },
            Variant {
                name: "issue_rest_nonces",
                id: 35,
                shape: "struct",
                fields: &[Field {
                    name: "count",
                    ty: "u32",
                    index: 0,
                }],
            },
        ],
    },
    Type {
        name: "DbResponse",
        kind: "enum",
        fields: &[],
        variants: &[
            Variant {
                name: "pong",
                id: 0,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "visibility_observed",
                id: 1,
                shape: "struct",
                fields: &[
                    Field {
                        name: "version",
                        ty: "u64",
                        index: 0,
                    },
                    Field {
                        name: "visibility",
                        ty: "VisibilityState",
                        index: 1,
                    },
                ],
            },
            Variant {
                name: "as_of_visibility_timeout",
                id: 2,
                shape: "struct",
                fields: &[
                    Field {
                        name: "code",
                        ty: "String",
                        index: 0,
                    },
                    Field {
                        name: "message",
                        ty: "String",
                        index: 1,
                    },
                    Field {
                        name: "requested",
                        ty: "u64",
                        index: 2,
                    },
                    Field {
                        name: "visible_through",
                        ty: "u64",
                        index: 3,
                    },
                    Field {
                        name: "blocking_version",
                        ty: "u64",
                        index: 4,
                    },
                ],
            },
            Variant {
                name: "batch",
                id: 3,
                shape: "struct",
                fields: &[Field {
                    name: "response",
                    ty: "BatchResponse",
                    index: 0,
                }],
            },
            Variant {
                name: "user_created",
                id: 4,
                shape: "struct",
                fields: &[
                    Field {
                        name: "name",
                        ty: "String",
                        index: 0,
                    },
                    Field {
                        name: "user_id",
                        ty: "Vec<u8>",
                        index: 1,
                    },
                ],
            },
            Variant {
                name: "superuser_set",
                id: 5,
                shape: "struct",
                fields: &[
                    Field {
                        name: "user",
                        ty: "String",
                        index: 0,
                    },
                    Field {
                        name: "on",
                        ty: "bool",
                        index: 1,
                    },
                ],
            },
            Variant {
                name: "replicator_set",
                id: 6,
                shape: "struct",
                fields: &[
                    Field {
                        name: "user",
                        ty: "String",
                        index: 0,
                    },
                    Field {
                        name: "on",
                        ty: "bool",
                        index: 1,
                    },
                ],
            },
            Variant {
                name: "activity_page",
                id: 11,
                shape: "struct",
                fields: &[Field {
                    name: "page",
                    ty: "ActivityPage",
                    index: 0,
                }],
            },
            Variant {
                name: "shape_stats_page",
                id: 12,
                shape: "struct",
                fields: &[Field {
                    name: "page",
                    ty: "ShapeStatsPage",
                    index: 0,
                }],
            },
            Variant {
                name: "shape_stats_reset",
                id: 13,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "error",
                id: 14,
                shape: "struct",
                fields: &[
                    Field {
                        name: "code",
                        ty: "String",
                        index: 0,
                    },
                    Field {
                        name: "message",
                        ty: "String",
                        index: 1,
                    },
                ],
            },
            Variant {
                name: "tx_opened",
                id: 15,
                shape: "struct",
                fields: &[
                    Field {
                        name: "tx_handle",
                        ty: "u64",
                        index: 0,
                    },
                    Field {
                        name: "snapshot_version",
                        ty: "u64",
                        index: 1,
                    },
                    Field {
                        name: "isolation",
                        ty: "String",
                        index: 2,
                    },
                ],
            },
            Variant {
                name: "tx_batch",
                id: 16,
                shape: "struct",
                fields: &[Field {
                    name: "response",
                    ty: "BatchResponse",
                    index: 0,
                }],
            },
            Variant {
                name: "tx_committed",
                id: 17,
                shape: "struct",
                fields: &[Field {
                    name: "transaction",
                    ty: "TransactionInfo",
                    index: 0,
                }],
            },
            Variant {
                name: "tx_rolled_back",
                id: 18,
                shape: "struct",
                fields: &[Field {
                    name: "tx_handle",
                    ty: "u64",
                    index: 0,
                }],
            },
            Variant {
                name: "repl",
                id: 19,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "ReplResponse",
                    index: 0,
                }],
            },
            Variant {
                name: "change_password_challenge",
                id: 20,
                shape: "struct",
                fields: &[
                    Field {
                        name: "server_nonce_cp",
                        ty: "Vec<u8>",
                        index: 0,
                    },
                    Field {
                        name: "salt",
                        ty: "Vec<u8>",
                        index: 1,
                    },
                    Field {
                        name: "kdf_memory_kb",
                        ty: "u32",
                        index: 2,
                    },
                    Field {
                        name: "kdf_time",
                        ty: "u32",
                        index: 3,
                    },
                    Field {
                        name: "kdf_parallelism",
                        ty: "u32",
                        index: 4,
                    },
                    Field {
                        name: "kdf_argon2_version",
                        ty: "u8",
                        index: 5,
                    },
                ],
            },
            Variant {
                name: "change_password_ok",
                id: 21,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "cursor_page",
                id: 22,
                shape: "struct",
                fields: &[
                    Field {
                        name: "cursor_id",
                        ty: "CursorId",
                        index: 0,
                    },
                    Field {
                        name: "page",
                        ty: "QueryResult",
                        index: 1,
                    },
                    Field {
                        name: "has_more",
                        ty: "bool",
                        index: 2,
                    },
                ],
            },
            Variant {
                name: "cursor_closed",
                id: 23,
                shape: "struct",
                fields: &[Field {
                    name: "cursor_id",
                    ty: "CursorId",
                    index: 0,
                }],
            },
            Variant {
                name: "ddl_op_status",
                id: 24,
                shape: "struct",
                fields: &[Field {
                    name: "status",
                    ty: "Option<crate::read::DdlOpStatus>",
                    index: 0,
                }],
            },
            Variant {
                name: "cancel_outcome",
                id: 25,
                shape: "struct",
                fields: &[Field {
                    name: "outcome",
                    ty: "CancelOutcome",
                    index: 0,
                }],
            },
            Variant {
                name: "status",
                id: 26,
                shape: "struct",
                fields: &[Field {
                    name: "status",
                    ty: "OperatorStatus",
                    index: 0,
                }],
            },
            Variant {
                name: "record",
                id: 27,
                shape: "struct",
                fields: &[Field {
                    name: "record",
                    ty: "QueryRecord",
                    index: 0,
                }],
            },
            Variant {
                name: "auth_keys_listed",
                id: 28,
                shape: "struct",
                fields: &[Field {
                    name: "keys",
                    ty: "Vec<AuthKeyView>",
                    index: 0,
                }],
            },
            Variant {
                name: "auth_key_enrollment_challenge",
                id: 29,
                shape: "struct",
                fields: &[
                    Field {
                        name: "challenge_id",
                        ty: "String",
                        index: 0,
                    },
                    Field {
                        name: "nonce",
                        ty: "Vec<u8>",
                        index: 1,
                    },
                    Field {
                        name: "expires_at_ns",
                        ty: "u64",
                        index: 2,
                    },
                ],
            },
            Variant {
                name: "auth_key_added",
                id: 30,
                shape: "struct",
                fields: &[Field {
                    name: "key",
                    ty: "AuthKeyView",
                    index: 0,
                }],
            },
            Variant {
                name: "auth_key_revoked",
                id: 31,
                shape: "struct",
                fields: &[Field {
                    name: "kid",
                    ty: "String",
                    index: 0,
                }],
            },
            Variant {
                name: "sessions_ended",
                id: 32,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "SessionsEnded",
                    index: 0,
                }],
            },
            Variant {
                name: "rest_session_opened",
                id: 33,
                shape: "struct",
                fields: &[
                    Field {
                        name: "handle",
                        ty: "Vec<u8>",
                        index: 0,
                    },
                    Field {
                        name: "generation",
                        ty: "u64",
                        index: 1,
                    },
                    Field {
                        name: "generation_nonce",
                        ty: "Vec<u8>",
                        index: 2,
                    },
                    Field {
                        name: "certificate_sha256",
                        ty: "Vec<u8>",
                        index: 3,
                    },
                    Field {
                        name: "expires_at_ns",
                        ty: "u64",
                        index: 4,
                    },
                    Field {
                        name: "query_version_min",
                        ty: "Option<u8>",
                        index: 5,
                    },
                    Field {
                        name: "query_version_max",
                        ty: "Option<u8>",
                        index: 6,
                    },
                ],
            },
            Variant {
                name: "rest_nonces_issued",
                id: 34,
                shape: "struct",
                fields: &[
                    Field {
                        name: "nonces",
                        ty: "Vec<u8>",
                        index: 0,
                    },
                    Field {
                        name: "ttl_ms",
                        ty: "u32",
                        index: 1,
                    },
                ],
            },
        ],
    },
    Type {
        name: "StatusStampOutcome",
        kind: "enum",
        fields: &[],
        variants: &[
            Variant {
                name: "created",
                id: 0,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "adopted",
                id: 1,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "unchanged",
                id: 2,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "version_updated",
                id: 3,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "inspected_stampless",
                id: 4,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "inspected_older",
                id: 5,
                shape: "unit",
                fields: &[],
            },
        ],
    },
    Type {
        name: "StatusRole",
        kind: "enum",
        fields: &[],
        variants: &[
            Variant {
                name: "follower",
                id: 0,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "unknown",
                id: 1,
                shape: "unit",
                fields: &[],
            },
        ],
    },
    Type {
        name: "StatusReplication",
        kind: "struct",
        fields: &[
            Field {
                name: "db",
                ty: "String",
                index: 0,
            },
            Field {
                name: "repo",
                ty: "String",
                index: 1,
            },
            Field {
                name: "gap_versions_merged",
                ty: "u64",
                index: 2,
            },
            Field {
                name: "age",
                ty: "Option<u64>",
                index: 3,
            },
            Field {
                name: "receipt_age_ns",
                ty: "Option<u64>",
                index: 4,
            },
        ],
        variants: &[],
    },
    Type {
        name: "StatusWal",
        kind: "struct",
        fields: &[
            Field {
                name: "backend_mem",
                ty: "bool",
                index: 0,
            },
            Field {
                name: "watermark_w",
                ty: "u64",
                index: 1,
            },
            Field {
                name: "recoverable_through",
                ty: "u64",
                index: 2,
            },
            Field {
                name: "pending_versions",
                ty: "u64",
                index: 3,
            },
            Field {
                name: "first_pending_version",
                ty: "Option<u64>",
                index: 4,
            },
            Field {
                name: "first_pending_age_ns",
                ty: "Option<u64>",
                index: 5,
            },
            Field {
                name: "sync_now_calls",
                ty: "u64",
                index: 6,
            },
            Field {
                name: "sync_rounds",
                ty: "u64",
                index: 7,
            },
            Field {
                name: "sync_coalesced",
                ty: "u64",
                index: 8,
            },
            Field {
                name: "sync_errors",
                ty: "u64",
                index: 9,
            },
            Field {
                name: "sync_duration_ns",
                ty: "u64",
                index: 10,
            },
        ],
        variants: &[],
    },
    Type {
        name: "StatusRepository",
        kind: "struct",
        fields: &[
            Field {
                name: "db",
                ty: "String",
                index: 0,
            },
            Field {
                name: "repo",
                ty: "String",
                index: 1,
            },
            Field {
                name: "effective",
                ty: "DurabilityOverride",
                index: 2,
            },
            Field {
                name: "stored",
                ty: "Option<DurabilityOverride>",
                index: 3,
            },
            Field {
                name: "wal",
                ty: "StatusWal",
                index: 4,
            },
        ],
        variants: &[],
    },
    Type {
        name: "OperatorStatus",
        kind: "struct",
        fields: &[
            Field {
                name: "server_version",
                ty: "String",
                index: 0,
            },
            Field {
                name: "format_epoch",
                ty: "u64",
                index: 1,
            },
            Field {
                name: "stamp_outcome",
                ty: "StatusStampOutcome",
                index: 2,
            },
            Field {
                name: "uptime_ms",
                ty: "u64",
                index: 3,
            },
            Field {
                name: "role",
                ty: "StatusRole",
                index: 4,
            },
            Field {
                name: "node_id",
                ty: "Option<String>",
                index: 5,
            },
            Field {
                name: "replication",
                ty: "Vec<StatusReplication>",
                index: 6,
            },
            Field {
                name: "repositories",
                ty: "Vec<StatusRepository>",
                index: 7,
            },
        ],
        variants: &[],
    },
    Type {
        name: "SessionsEnded",
        kind: "struct",
        fields: &[Field {
            name: "count",
            ty: "u32",
            index: 0,
        }],
        variants: &[],
    },
    Type {
        name: "ChangePasswordSecrets",
        kind: "struct",
        fields: &[
            Field {
                name: "client_proof_old",
                ty: "Vec<u8>",
                index: 0,
            },
            Field {
                name: "new_salt",
                ty: "Vec<u8>",
                index: 1,
            },
            Field {
                name: "new_stored_key",
                ty: "Vec<u8>",
                index: 2,
            },
            Field {
                name: "new_server_key",
                ty: "Vec<u8>",
                index: 3,
            },
            Field {
                name: "active_keys",
                ty: "ActiveKeysChoice",
                index: 4,
            },
        ],
        variants: &[],
    },
    Type {
        name: "CursorId",
        kind: "newtype",
        fields: &[Field {
            name: "0",
            ty: "u64",
            index: 0,
        }],
        variants: &[],
    },
    Type {
        name: "ReplRequest",
        kind: "enum",
        fields: &[],
        variants: &[
            Variant {
                name: "hello",
                id: 0,
                shape: "struct",
                fields: &[
                    Field {
                        name: "proto_ver",
                        ty: "u32",
                        index: 0,
                    },
                    Field {
                        name: "node_id",
                        ty: "String",
                        index: 1,
                    },
                    Field {
                        name: "capabilities",
                        ty: "Option<Vec<String>>",
                        index: 2,
                    },
                ],
            },
            Variant {
                name: "pull",
                id: 1,
                shape: "struct",
                fields: &[
                    Field {
                        name: "db",
                        ty: "String",
                        index: 0,
                    },
                    Field {
                        name: "repo",
                        ty: "String",
                        index: 1,
                    },
                    Field {
                        name: "from_version",
                        ty: "u64",
                        index: 2,
                    },
                    Field {
                        name: "limit",
                        ty: "u32",
                        index: 3,
                    },
                    Field {
                        name: "wait_ms",
                        ty: "Option<u32>",
                        index: 4,
                    },
                    Field {
                        name: "capabilities",
                        ty: "Option<Vec<String>>",
                        index: 5,
                    },
                ],
            },
        ],
    },
    Type {
        name: "ReplTableInfo",
        kind: "struct",
        fields: &[
            Field {
                name: "table",
                ty: "String",
                index: 0,
            },
            Field {
                name: "incarnation",
                ty: "[u8; 16]",
                index: 1,
            },
        ],
        variants: &[],
    },
    Type {
        name: "ReplRepoInfo",
        kind: "struct",
        fields: &[
            Field {
                name: "db",
                ty: "String",
                index: 0,
            },
            Field {
                name: "repo",
                ty: "String",
                index: 1,
            },
            Field {
                name: "current_version",
                ty: "u64",
                index: 2,
            },
            Field {
                name: "journal_floor",
                ty: "u64",
                index: 3,
            },
            Field {
                name: "repo_lineage_id",
                ty: "Option<[u8; 16]>",
                index: 4,
            },
            Field {
                name: "history_epoch",
                ty: "Option<u64>",
                index: 5,
            },
            Field {
                name: "gap_first",
                ty: "Option<u64>",
                index: 6,
            },
            Field {
                name: "gap_through",
                ty: "Option<u64>",
                index: 7,
            },
            Field {
                name: "schema_digest",
                ty: "Option<String>",
                index: 8,
            },
            Field {
                name: "settled_version",
                ty: "Option<u64>",
                index: 9,
            },
            Field {
                name: "publications",
                ty: "Vec<crate::admin::CreatePublicationOp>",
                index: 10,
            },
            Field {
                name: "tables",
                ty: "Vec<ReplTableInfo>",
                index: 11,
            },
        ],
        variants: &[],
    },
    Type {
        name: "ReplResponse",
        kind: "enum",
        fields: &[],
        variants: &[
            Variant {
                name: "hello",
                id: 0,
                shape: "struct",
                fields: &[
                    Field {
                        name: "leader_epoch",
                        ty: "u64",
                        index: 0,
                    },
                    Field {
                        name: "repos",
                        ty: "Vec<ReplRepoInfo>",
                        index: 1,
                    },
                ],
            },
            Variant {
                name: "pull",
                id: 1,
                shape: "struct",
                fields: &[
                    Field {
                        name: "leader_epoch",
                        ty: "u64",
                        index: 0,
                    },
                    Field {
                        name: "events",
                        ty: "Vec<u8>",
                        index: 1,
                    },
                    Field {
                        name: "gap_at",
                        ty: "Option<u64>",
                        index: 2,
                    },
                    Field {
                        name: "current_version",
                        ty: "u64",
                        index: 3,
                    },
                    Field {
                        name: "repo_lineage_id",
                        ty: "Option<[u8; 16]>",
                        index: 4,
                    },
                    Field {
                        name: "history_epoch",
                        ty: "Option<u64>",
                        index: 5,
                    },
                    Field {
                        name: "gap_first",
                        ty: "Option<u64>",
                        index: 6,
                    },
                    Field {
                        name: "gap_through",
                        ty: "Option<u64>",
                        index: 7,
                    },
                    Field {
                        name: "schema_digest",
                        ty: "Option<String>",
                        index: 8,
                    },
                ],
            },
            Variant {
                name: "error",
                id: 2,
                shape: "struct",
                fields: &[
                    Field {
                        name: "leader_epoch",
                        ty: "u64",
                        index: 0,
                    },
                    Field {
                        name: "fault_code",
                        ty: "crate::wire::WireFaultCode",
                        index: 1,
                    },
                ],
            },
        ],
    },
    Type {
        name: "ActivityPage",
        kind: "struct",
        fields: &[
            Field {
                name: "rows",
                ty: "Vec<ActivityRow>",
                index: 0,
            },
            Field {
                name: "continuation",
                ty: "Option<String>",
                index: 1,
            },
        ],
        variants: &[],
    },
    Type {
        name: "ActivityRow",
        kind: "enum",
        fields: &[],
        variants: &[
            Variant {
                name: "session",
                id: 0,
                shape: "struct",
                fields: &[
                    Field {
                        name: "session_handle",
                        ty: "u64",
                        index: 0,
                    },
                    Field {
                        name: "user",
                        ty: "String",
                        index: 1,
                    },
                    Field {
                        name: "transport",
                        ty: "String",
                        index: 2,
                    },
                    Field {
                        name: "created_at_ns",
                        ty: "u64",
                        index: 3,
                    },
                    Field {
                        name: "idle_ns",
                        ty: "u64",
                        index: 4,
                    },
                    Field {
                        name: "open_transactions",
                        ty: "usize",
                        index: 5,
                    },
                    Field {
                        name: "open_cursors",
                        ty: "usize",
                        index: 6,
                    },
                ],
            },
            Variant {
                name: "request",
                id: 1,
                shape: "struct",
                fields: &[
                    Field {
                        name: "request_exec_id",
                        ty: "RequestExecId",
                        index: 0,
                    },
                    Field {
                        name: "session_handle",
                        ty: "Option<u64>",
                        index: 1,
                    },
                    Field {
                        name: "user",
                        ty: "String",
                        index: 2,
                    },
                    Field {
                        name: "db",
                        ty: "String",
                        index: 3,
                    },
                    Field {
                        name: "op_kind",
                        ty: "String",
                        index: 4,
                    },
                    Field {
                        name: "state",
                        ty: "ActivityRequestState",
                        index: 5,
                    },
                    Field {
                        name: "elapsed_ns",
                        ty: "u64",
                        index: 6,
                    },
                ],
            },
            Variant {
                name: "transaction",
                id: 2,
                shape: "struct",
                fields: &[
                    Field {
                        name: "tx_handle",
                        ty: "u64",
                        index: 0,
                    },
                    Field {
                        name: "session_handle",
                        ty: "u64",
                        index: 1,
                    },
                    Field {
                        name: "user",
                        ty: "String",
                        index: 2,
                    },
                    Field {
                        name: "state",
                        ty: "ActivityTxState",
                        index: 3,
                    },
                    Field {
                        name: "idle_ns",
                        ty: "u64",
                        index: 4,
                    },
                ],
            },
            Variant {
                name: "cursor",
                id: 3,
                shape: "struct",
                fields: &[
                    Field {
                        name: "cursor_id",
                        ty: "u64",
                        index: 0,
                    },
                    Field {
                        name: "session_handle",
                        ty: "u64",
                        index: 1,
                    },
                    Field {
                        name: "user",
                        ty: "String",
                        index: 2,
                    },
                    Field {
                        name: "table",
                        ty: "String",
                        index: 3,
                    },
                    Field {
                        name: "pinned_version",
                        ty: "u64",
                        index: 4,
                    },
                    Field {
                        name: "open_ns",
                        ty: "u64",
                        index: 5,
                    },
                ],
            },
        ],
    },
    Type {
        name: "ActivityRequestState",
        kind: "enum",
        fields: &[],
        variants: &[
            Variant {
                name: "running",
                id: 0,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "done",
                id: 1,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "committing",
                id: 2,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "cancelled",
                id: 3,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "waiting_lock",
                id: 4,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "waiting_visibility",
                id: 5,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "waiting_budget",
                id: 6,
                shape: "unit",
                fields: &[],
            },
        ],
    },
    Type {
        name: "ActivityTxState",
        kind: "enum",
        fields: &[],
        variants: &[
            Variant {
                name: "active",
                id: 0,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "awaiting_commit",
                id: 1,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "expired_pending_reap",
                id: 2,
                shape: "unit",
                fields: &[],
            },
        ],
    },
    Type {
        name: "RequestExecId",
        kind: "newtype",
        fields: &[Field {
            name: "0",
            ty: "u64",
            index: 0,
        }],
        variants: &[],
    },
    Type {
        name: "CancelOutcome",
        kind: "enum",
        fields: &[],
        variants: &[
            Variant {
                name: "cancelled",
                id: 0,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "already_finished",
                id: 1,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "already_committing",
                id: 2,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "not_cancellable",
                id: 3,
                shape: "unit",
                fields: &[],
            },
        ],
    },
    Type {
        name: "ListActivityReq",
        kind: "struct",
        fields: &[
            Field {
                name: "scope",
                ty: "ActivityScope",
                index: 0,
            },
            Field {
                name: "kind",
                ty: "ActivityKind",
                index: 1,
            },
            Field {
                name: "limit",
                ty: "Option<u32>",
                index: 2,
            },
            Field {
                name: "continuation",
                ty: "Option<String>",
                index: 3,
            },
        ],
        variants: &[],
    },
    Type {
        name: "ActivityScope",
        kind: "enum",
        fields: &[],
        variants: &[
            Variant {
                name: "all",
                id: 0,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "own",
                id: 1,
                shape: "unit",
                fields: &[],
            },
        ],
    },
    Type {
        name: "ActivityKind",
        kind: "enum",
        fields: &[],
        variants: &[
            Variant {
                name: "sessions",
                id: 0,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "requests",
                id: 1,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "transactions",
                id: 2,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "cursors",
                id: 3,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "all",
                id: 4,
                shape: "unit",
                fields: &[],
            },
        ],
    },
    Type {
        name: "ShapeStatsPage",
        kind: "struct",
        fields: &[
            Field {
                name: "rows",
                ty: "Vec<ShapeStatsRow>",
                index: 0,
            },
            Field {
                name: "other",
                ty: "ShapeStatsTotals",
                index: 1,
            },
            Field {
                name: "tracked",
                ty: "u32",
                index: 2,
            },
            Field {
                name: "truncated",
                ty: "bool",
                index: 3,
            },
        ],
        variants: &[],
    },
    Type {
        name: "ShapeStatsRow",
        kind: "struct",
        fields: &[
            Field {
                name: "shape_hex",
                ty: "String",
                index: 0,
            },
            Field {
                name: "executions",
                ty: "u64",
                index: 1,
            },
            Field {
                name: "total_nanos",
                ty: "u64",
                index: 2,
            },
            Field {
                name: "errors",
                ty: "u64",
                index: 3,
            },
        ],
        variants: &[],
    },
    Type {
        name: "ShapeStatsTotals",
        kind: "struct",
        fields: &[
            Field {
                name: "executions",
                ty: "u64",
                index: 0,
            },
            Field {
                name: "total_nanos",
                ty: "u64",
                index: 1,
            },
            Field {
                name: "errors",
                ty: "u64",
                index: 2,
            },
        ],
        variants: &[],
    },
    Type {
        name: "ListShapeStatsReq",
        kind: "struct",
        fields: &[
            Field {
                name: "repo",
                ty: "String",
                index: 0,
            },
            Field {
                name: "limit",
                ty: "Option<u32>",
                index: 1,
            },
        ],
        variants: &[],
    },
    Type {
        name: "ResetShapeStatsReq",
        kind: "struct",
        fields: &[Field {
            name: "repo",
            ty: "String",
            index: 0,
        }],
        variants: &[],
    },
    Type {
        name: "ResourceRef",
        kind: "enum",
        fields: &[],
        variants: &[
            Variant {
                name: "Database",
                id: 0,
                shape: "struct",
                fields: &[Field {
                    name: "database",
                    ty: "String",
                    index: 0,
                }],
            },
            Variant {
                name: "Store",
                id: 1,
                shape: "struct",
                fields: &[Field {
                    name: "store",
                    ty: "[String; 2]",
                    index: 0,
                }],
            },
            Variant {
                name: "Table",
                id: 2,
                shape: "struct",
                fields: &[Field {
                    name: "table",
                    ty: "[String; 3]",
                    index: 0,
                }],
            },
            Variant {
                name: "Function",
                id: 3,
                shape: "struct",
                fields: &[Field {
                    name: "function",
                    ty: "String",
                    index: 0,
                }],
            },
            Variant {
                name: "FunctionFolder",
                id: 4,
                shape: "struct",
                fields: &[Field {
                    name: "function_folder",
                    ty: "Vec<String>",
                    index: 0,
                }],
            },
            Variant {
                name: "FunctionNamespace",
                id: 5,
                shape: "struct",
                fields: &[Field {
                    name: "function_namespace",
                    ty: "bool",
                    index: 0,
                }],
            },
            Variant {
                name: "Compiler",
                id: 6,
                shape: "struct",
                fields: &[Field {
                    name: "compiler",
                    ty: "bool",
                    index: 0,
                }],
            },
        ],
    },
    Type {
        name: "GroupRef",
        kind: "enum",
        fields: &[],
        variants: &[
            Variant {
                name: "Name",
                id: 0,
                shape: "struct",
                fields: &[Field {
                    name: "name",
                    ty: "String",
                    index: 0,
                }],
            },
            Variant {
                name: "Id",
                id: 1,
                shape: "struct",
                fields: &[Field {
                    name: "id",
                    ty: "u64",
                    index: 0,
                }],
            },
        ],
    },
    Type {
        name: "ChmodOp",
        kind: "struct",
        fields: &[
            Field {
                name: "chmod",
                ty: "ResourceRef",
                index: 0,
            },
            Field {
                name: "mode",
                ty: "u16",
                index: 1,
            },
            Field {
                name: "hmac",
                ty: "Option<String>",
                index: 2,
            },
        ],
        variants: &[],
    },
    Type {
        name: "ChownOp",
        kind: "struct",
        fields: &[
            Field {
                name: "chown",
                ty: "ResourceRef",
                index: 0,
            },
            Field {
                name: "owner",
                ty: "u64",
                index: 1,
            },
            Field {
                name: "hmac",
                ty: "Option<String>",
                index: 2,
            },
        ],
        variants: &[],
    },
    Type {
        name: "ChgrpOp",
        kind: "struct",
        fields: &[
            Field {
                name: "chgrp",
                ty: "ResourceRef",
                index: 0,
            },
            Field {
                name: "group",
                ty: "Option<u64>",
                index: 1,
            },
            Field {
                name: "hmac",
                ty: "Option<String>",
                index: 2,
            },
        ],
        variants: &[],
    },
    Type {
        name: "CreateGroupOp",
        kind: "struct",
        fields: &[
            Field {
                name: "create_group",
                ty: "String",
                index: 0,
            },
            Field {
                name: "hmac",
                ty: "Option<String>",
                index: 1,
            },
        ],
        variants: &[],
    },
    Type {
        name: "DropGroupOp",
        kind: "struct",
        fields: &[
            Field {
                name: "drop_group",
                ty: "GroupRef",
                index: 0,
            },
            Field {
                name: "if_exists",
                ty: "bool",
                index: 1,
            },
            Field {
                name: "hmac",
                ty: "Option<String>",
                index: 2,
            },
        ],
        variants: &[],
    },
    Type {
        name: "RenameGroupOp",
        kind: "struct",
        fields: &[
            Field {
                name: "rename_group",
                ty: "GroupRef",
                index: 0,
            },
            Field {
                name: "to",
                ty: "String",
                index: 1,
            },
            Field {
                name: "hmac",
                ty: "Option<String>",
                index: 2,
            },
        ],
        variants: &[],
    },
    Type {
        name: "AddGroupMemberOp",
        kind: "struct",
        fields: &[
            Field {
                name: "add_group_member",
                ty: "GroupRef",
                index: 0,
            },
            Field {
                name: "user",
                ty: "u64",
                index: 1,
            },
            Field {
                name: "hmac",
                ty: "Option<String>",
                index: 2,
            },
        ],
        variants: &[],
    },
    Type {
        name: "RemoveGroupMemberOp",
        kind: "struct",
        fields: &[
            Field {
                name: "remove_group_member",
                ty: "GroupRef",
                index: 0,
            },
            Field {
                name: "user",
                ty: "u64",
                index: 1,
            },
            Field {
                name: "hmac",
                ty: "Option<String>",
                index: 2,
            },
        ],
        variants: &[],
    },
    Type {
        name: "AccessTreeOp",
        kind: "struct",
        fields: &[
            Field {
                name: "access_tree",
                ty: "bool",
                index: 0,
            },
            Field {
                name: "depth",
                ty: "Option<u32>",
                index: 1,
            },
            Field {
                name: "db",
                ty: "Option<String>",
                index: 2,
            },
        ],
        variants: &[],
    },
    Type {
        name: "DurabilityOverride",
        kind: "struct",
        fields: &[
            Field {
                name: "wal_commit",
                ty: "Option<WalCommitTier>",
                index: 0,
            },
            Field {
                name: "wal_retention_max_bytes",
                ty: "Option<NonZeroU64>",
                index: 1,
            },
            Field {
                name: "on_wal_retention_exceeded",
                ty: "Option<RetentionOverflow>",
                index: 2,
            },
            Field {
                name: "replication_serve",
                ty: "Option<ReplicationServe>",
                index: 3,
            },
            Field {
                name: "changelog_retention_max_age_secs",
                ty: "Option<NonZeroU64>",
                index: 4,
            },
            Field {
                name: "changelog_retention_max_bytes",
                ty: "Option<NonZeroU64>",
                index: 5,
            },
        ],
        variants: &[],
    },
    Type {
        name: "WalCommitTier",
        kind: "enum",
        fields: &[],
        variants: &[
            Variant {
                name: "buffered",
                id: 0,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "synced",
                id: 1,
                shape: "unit",
                fields: &[],
            },
        ],
    },
    Type {
        name: "RetentionOverflow",
        kind: "enum",
        fields: &[],
        variants: &[
            Variant {
                name: "refuse_writes",
                id: 0,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "declare_gap",
                id: 1,
                shape: "unit",
                fields: &[],
            },
        ],
    },
    Type {
        name: "ReplicationServe",
        kind: "enum",
        fields: &[],
        variants: &[
            Variant {
                name: "durable",
                id: 0,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "completed_reseed",
                id: 1,
                shape: "unit",
                fields: &[],
            },
        ],
    },
    Type {
        name: "TableRef",
        kind: "struct",
        fields: &[
            Field {
                name: "repo",
                ty: "String",
                index: 0,
            },
            Field {
                name: "table",
                ty: "String",
                index: 1,
            },
        ],
        variants: &[],
    },
    Type {
        name: "InternerDelta",
        kind: "struct",
        fields: &[
            Field {
                name: "epoch",
                ty: "u64",
                index: 0,
            },
            Field {
                name: "entries",
                ty: "Vec<(u64, String)>",
                index: 1,
            },
        ],
        variants: &[],
    },
    // #2832: explicit numeric variant ids; 22..25 reserved tombstones
    Type {
        name: "BatchOp",
        kind: "enum",
        fields: &[],
        variants: &[
            Variant {
                name: "from",
                id: 0,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "ReadQuery",
                    index: 0,
                }],
            },
            Variant {
                name: "insert_into",
                id: 1,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "InsertOp",
                    index: 0,
                }],
            },
            Variant {
                name: "update",
                id: 2,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "UpdateOp",
                    index: 0,
                }],
            },
            Variant {
                name: "set",
                id: 3,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "SetOp",
                    index: 0,
                }],
            },
            Variant {
                name: "delete_from",
                id: 4,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "DeleteOp",
                    index: 0,
                }],
            },
            Variant {
                name: "create_db",
                id: 5,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "CreateDbOp",
                    index: 0,
                }],
            },
            Variant {
                name: "drop_db",
                id: 6,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "DropDbOp",
                    index: 0,
                }],
            },
            Variant {
                name: "create_repo",
                id: 7,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "CreateRepoOp",
                    index: 0,
                }],
            },
            Variant {
                name: "drop_repo",
                id: 8,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "DropRepoOp",
                    index: 0,
                }],
            },
            Variant {
                name: "rename_repo",
                id: 9,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "RenameRepoOp",
                    index: 0,
                }],
            },
            Variant {
                name: "alter_repo",
                id: 10,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "AlterRepoOp",
                    index: 0,
                }],
            },
            Variant {
                name: "rename_db",
                id: 11,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "RenameDbOp",
                    index: 0,
                }],
            },
            Variant {
                name: "create_table",
                id: 12,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "CreateTableOp",
                    index: 0,
                }],
            },
            Variant {
                name: "drop_table",
                id: 13,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "DropTableOp",
                    index: 0,
                }],
            },
            Variant {
                name: "rename_table",
                id: 14,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "RenameTableOp",
                    index: 0,
                }],
            },
            Variant {
                name: "create_index",
                id: 15,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "CreateIndexOp",
                    index: 0,
                }],
            },
            Variant {
                name: "drop_index",
                id: 16,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "DropIndexOp",
                    index: 0,
                }],
            },
            Variant {
                name: "rename_index",
                id: 17,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "RenameIndexOp",
                    index: 0,
                }],
            },
            Variant {
                name: "set_buffer_config",
                id: 18,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "SetBufferConfigOp",
                    index: 0,
                }],
            },
            Variant {
                name: "get_buffer_config",
                id: 19,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "GetBufferConfigOp",
                    index: 0,
                }],
            },
            Variant {
                name: "alter_buffer_config",
                id: 20,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "AlterBufferConfigOp",
                    index: 0,
                }],
            },
            Variant {
                name: "list",
                id: 21,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "ListOp",
                    index: 0,
                }],
            },
            Variant {
                name: "create_user",
                id: 26,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "CreateUserOp",
                    index: 0,
                }],
            },
            Variant {
                name: "drop_user",
                id: 27,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "DropUserOp",
                    index: 0,
                }],
            },
            Variant {
                name: "grant_role",
                id: 28,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "GrantRoleOp",
                    index: 0,
                }],
            },
            Variant {
                name: "revoke_role",
                id: 29,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "RevokeRoleOp",
                    index: 0,
                }],
            },
            Variant {
                name: "chmod",
                id: 30,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "ChmodOp",
                    index: 0,
                }],
            },
            Variant {
                name: "chown",
                id: 31,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "ChownOp",
                    index: 0,
                }],
            },
            Variant {
                name: "chgrp",
                id: 32,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "ChgrpOp",
                    index: 0,
                }],
            },
            Variant {
                name: "create_group",
                id: 33,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "CreateGroupOp",
                    index: 0,
                }],
            },
            Variant {
                name: "drop_group",
                id: 34,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "DropGroupOp",
                    index: 0,
                }],
            },
            Variant {
                name: "rename_group",
                id: 35,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "RenameGroupOp",
                    index: 0,
                }],
            },
            Variant {
                name: "add_group_member",
                id: 36,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "AddGroupMemberOp",
                    index: 0,
                }],
            },
            Variant {
                name: "remove_group_member",
                id: 37,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "RemoveGroupMemberOp",
                    index: 0,
                }],
            },
            Variant {
                name: "access_tree",
                id: 38,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "AccessTreeOp",
                    index: 0,
                }],
            },
            Variant {
                name: "create_function",
                id: 39,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "CreateFunctionOp",
                    index: 0,
                }],
            },
            Variant {
                name: "drop_function",
                id: 40,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "DropFunctionOp",
                    index: 0,
                }],
            },
            Variant {
                name: "rename_function",
                id: 41,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "RenameFunctionOp",
                    index: 0,
                }],
            },
            Variant {
                name: "describe_function",
                id: 42,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "DescribeFunctionOp",
                    index: 0,
                }],
            },
            Variant {
                name: "export_function",
                id: 43,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "ExportFunctionOp",
                    index: 0,
                }],
            },
            Variant {
                name: "check_function",
                id: 44,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "CheckFunctionOp",
                    index: 0,
                }],
            },
            Variant {
                name: "alter_function",
                id: 45,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "AlterFunctionOp",
                    index: 0,
                }],
            },
            Variant {
                name: "create_validator",
                id: 46,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "CreateValidatorOp",
                    index: 0,
                }],
            },
            Variant {
                name: "drop_validator",
                id: 47,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "DropValidatorOp",
                    index: 0,
                }],
            },
            Variant {
                name: "rename_validator",
                id: 48,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "RenameValidatorOp",
                    index: 0,
                }],
            },
            Variant {
                name: "bind_validator",
                id: 49,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "BindValidatorOp",
                    index: 0,
                }],
            },
            Variant {
                name: "unbind_validator",
                id: 50,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "UnbindValidatorOp",
                    index: 0,
                }],
            },
            Variant {
                name: "list_validators",
                id: 51,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "ListValidatorsOp",
                    index: 0,
                }],
            },
            Variant {
                name: "set_table_schema",
                id: 52,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "SetTableSchemaOp",
                    index: 0,
                }],
            },
            Variant {
                name: "add_schema_rule",
                id: 53,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "AddSchemaRuleOp",
                    index: 0,
                }],
            },
            Variant {
                name: "remove_schema_rule",
                id: 54,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "RemoveSchemaRuleOp",
                    index: 0,
                }],
            },
            Variant {
                name: "get_table_schema",
                id: 55,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "GetTableSchemaOp",
                    index: 0,
                }],
            },
            Variant {
                name: "describe_table",
                id: 56,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "DescribeTableOp",
                    index: 0,
                }],
            },
            Variant {
                name: "describe_repo",
                id: 57,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "DescribeRepoOp",
                    index: 0,
                }],
            },
            Variant {
                name: "create_function_folder",
                id: 58,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "CreateFunctionFolderOp",
                    index: 0,
                }],
            },
            Variant {
                name: "rename_function_folder",
                id: 59,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "RenameFunctionFolderOp",
                    index: 0,
                }],
            },
            Variant {
                name: "interner_dump",
                id: 60,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "InternerDumpOp",
                    index: 0,
                }],
            },
            Variant {
                name: "interner_touch",
                id: 61,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "InternerTouchOp",
                    index: 0,
                }],
            },
            Variant {
                name: "purge_history",
                id: 62,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "PurgeHistoryOp",
                    index: 0,
                }],
            },
            Variant {
                name: "set_retention",
                id: 63,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "SetRetentionOp",
                    index: 0,
                }],
            },
            Variant {
                name: "changes_since",
                id: 64,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "ChangesSinceOp",
                    index: 0,
                }],
            },
            Variant {
                name: "call",
                id: 65,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "CallOp",
                    index: 0,
                }],
            },
            Variant {
                name: "batch",
                id: 66,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "SubBatchOp",
                    index: 0,
                }],
            },
            Variant {
                name: "for_each",
                id: 67,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "ForEachOp",
                    index: 0,
                }],
            },
            Variant {
                name: "subscribe",
                id: 68,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "SubscribeOp",
                    index: 0,
                }],
            },
            Variant {
                name: "unsubscribe",
                id: 69,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "UnsubscribeOp",
                    index: 0,
                }],
            },
            Variant {
                name: "create_replication_profile",
                id: 70,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "CreateReplicationProfileOp",
                    index: 0,
                }],
            },
            Variant {
                name: "drop_replication_profile",
                id: 71,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "DropReplicationProfileOp",
                    index: 0,
                }],
            },
            Variant {
                name: "create_publication",
                id: 72,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "CreatePublicationOp",
                    index: 0,
                }],
            },
            Variant {
                name: "drop_publication",
                id: 73,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "DropPublicationOp",
                    index: 0,
                }],
            },
            Variant {
                name: "create_subscription",
                id: 74,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "CreateSubscriptionOp",
                    index: 0,
                }],
            },
            Variant {
                name: "drop_subscription",
                id: 75,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "DropSubscriptionOp",
                    index: 0,
                }],
            },
            Variant {
                name: "alter_subscription",
                id: 76,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "AlterSubscriptionOp",
                    index: 0,
                }],
            },
            Variant {
                name: "list_publications",
                id: 77,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "ListPublicationsOp",
                    index: 0,
                }],
            },
            Variant {
                name: "list_subscriptions",
                id: 78,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "ListSubscriptionsOp",
                    index: 0,
                }],
            },
            Variant {
                name: "replication_status",
                id: 79,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "ReplicationStatusOp",
                    index: 0,
                }],
            },
            Variant {
                name: "application_schema",
                id: 80,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "SchemaMigrationAdminOp",
                    index: 0,
                }],
            },
            Variant {
                name: "start_backup",
                id: 81,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "StartBackupOp",
                    index: 0,
                }],
            },
            Variant {
                name: "backup_status",
                id: 82,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "BackupStatusOp",
                    index: 0,
                }],
            },
            Variant {
                name: "cancel_backup",
                id: 83,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "CancelBackupOp",
                    index: 0,
                }],
            },
            Variant {
                name: "list_activity",
                id: 84,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "ListActivityReq",
                    index: 0,
                }],
            },
            Variant {
                name: "start_export",
                id: 85,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "StartExportOp",
                    index: 0,
                }],
            },
            Variant {
                name: "export_status",
                id: 86,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "ExportStatusOp",
                    index: 0,
                }],
            },
            Variant {
                name: "cancel_export",
                id: 87,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "CancelExportOp",
                    index: 0,
                }],
            },
            Variant {
                name: "cancel_request",
                id: 88,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "RequestExecId",
                    index: 0,
                }],
            },
            Variant {
                name: "cancel_tx",
                id: 89,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "u64",
                    index: 0,
                }],
            },
            Variant {
                name: "cancel_cursor_admin",
                id: 90,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "CursorId",
                    index: 0,
                }],
            },
            Variant {
                name: "list_shape_stats",
                id: 91,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "ListShapeStatsReq",
                    index: 0,
                }],
            },
            Variant {
                name: "reset_shape_stats",
                id: 92,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "ResetShapeStatsReq",
                    index: 0,
                }],
            },
            Variant {
                name: "list_journal_holds",
                id: 93,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "ListJournalHoldsOp",
                    index: 0,
                }],
            },
            Variant {
                name: "cancel_journal_hold",
                id: 94,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "CancelJournalHoldOp",
                    index: 0,
                }],
            },
        ],
    },
    // #2832: explicit numeric members 0..4; public op is flattened
    Type {
        name: "QueryEntry",
        kind: "struct",
        fields: &[
            Field {
                name: "op",
                ty: "BatchOp",
                index: 0,
            },
            Field {
                name: "return_result",
                ty: "bool",
                index: 1,
            },
            Field {
                name: "after",
                ty: "Vec<String>",
                index: 2,
            },
            Field {
                name: "when",
                ty: "Option<Filter>",
                index: 3,
            },
            Field {
                name: "abort_on_skip",
                ty: "bool",
                index: 4,
            },
        ],
        variants: &[],
    },
    Type {
        name: "ForEachOp",
        kind: "struct",
        fields: &[
            Field {
                name: "over",
                ty: "FilterValue",
                index: 0,
            },
            Field {
                name: "bind_row",
                ty: "BindingSlot",
                index: 1,
            },
            Field {
                name: "for_each",
                ty: "BatchRequest",
                index: 2,
            },
        ],
        variants: &[],
    },
    Type {
        name: "SubBatchOp",
        kind: "struct",
        fields: &[
            Field {
                name: "batch",
                ty: "BatchRequest",
                index: 0,
            },
            Field {
                name: "bind",
                ty: "TMap<String, FilterValue>",
                index: 1,
            },
        ],
        variants: &[],
    },
    Type {
        name: "BatchLimits",
        kind: "struct",
        fields: &[
            Field {
                name: "max_queries",
                ty: "usize",
                index: 0,
            },
            Field {
                name: "max_dependency_depth",
                ty: "usize",
                index: 1,
            },
            Field {
                name: "max_execution_time_secs",
                ty: "u64",
                index: 2,
            },
            Field {
                name: "max_result_size",
                ty: "usize",
                index: 3,
            },
            Field {
                name: "max_nesting_depth",
                ty: "usize",
                index: 4,
            },
            Field {
                name: "max_iterations",
                ty: "usize",
                index: 5,
            },
            Field {
                name: "max_total_queries",
                ty: "usize",
                index: 6,
            },
            Field {
                name: "max_total_work",
                ty: "u64",
                index: 7,
            },
            Field {
                name: "max_page_size",
                ty: "u64",
                index: 8,
            },
            Field {
                name: "max_offset",
                ty: "u64",
                index: 9,
            },
        ],
        variants: &[],
    },
    // #2832: numeric member schedule 0,2-10,13; 1/11/12 tombstones
    Type {
        name: "BatchRequest",
        kind: "struct",
        fields: &[
            Field {
                name: "id",
                ty: "QueryValue",
                index: 0,
            },
            Field {
                name: "name",
                ty: "Option<String>",
                index: 1,
            },
            Field {
                name: "transactional",
                ty: "bool",
                index: 2,
            },
            Field {
                name: "isolation",
                ty: "Option<IsolationLevel>",
                index: 3,
            },
            Field {
                name: "durability",
                ty: "Option<RequestDurability>",
                index: 4,
            },
            Field {
                name: "index_visibility",
                ty: "Option<IndexVisibility>",
                index: 5,
            },
            Field {
                name: "visibility_wait",
                ty: "Option<super::super::VisibilityWait>",
                index: 6,
            },
            Field {
                name: "queries",
                ty: "TMap<String, QueryEntry>",
                index: 7,
            },
            Field {
                name: "return_all",
                ty: "bool",
                index: 8,
            },
            Field {
                name: "return_only",
                ty: "Option<Vec<String>>",
                index: 9,
            },
            Field {
                name: "limits",
                ty: "BatchLimits",
                index: 10,
            },
            Field {
                name: "interner_epochs",
                ty: "TMap<String, u64>",
                index: 11,
            },
            Field {
                name: "result_encoding",
                ty: "ResultEncoding",
                index: 12,
            },
        ],
        variants: &[],
    },
    Type {
        name: "BatchResponse",
        kind: "struct",
        fields: &[
            Field {
                name: "id",
                ty: "QueryValue",
                index: 0,
            },
            Field {
                name: "results",
                ty: "TMap<String, QueryResult>",
                index: 1,
            },
            Field {
                name: "execution_plan",
                ty: "Vec<Vec<String>>",
                index: 2,
            },
            Field {
                name: "edge_provenance",
                ty: "TMap<String, TMap<String, EdgeKind>>",
                index: 3,
            },
            Field {
                name: "execution_time_us",
                ty: "u64",
                index: 4,
            },
            Field {
                name: "transaction",
                ty: "Option<TransactionInfo>",
                index: 5,
            },
            Field {
                name: "interner_delta",
                ty: "TMap<String, InternerDelta>",
                index: 6,
            },
        ],
        variants: &[],
    },
    Type {
        name: "ResultEncoding",
        kind: "enum",
        fields: &[],
        variants: &[Variant {
            name: "id",
            id: 0,
            shape: "unit",
            fields: &[],
        }],
    },
    Type {
        name: "TransactionInfo",
        kind: "struct",
        fields: &[
            Field {
                name: "tx_id",
                ty: "u64",
                index: 0,
            },
            Field {
                name: "status",
                ty: "TransactionStatus",
                index: 1,
            },
            Field {
                name: "reason",
                ty: "Option<WireFault>",
                index: 2,
            },
            Field {
                name: "abort_code",
                ty: "Option<u64>",
                index: 3,
            },
            Field {
                name: "error",
                ty: "Option<WireFault>",
                index: 4,
            },
            Field {
                name: "snapshot_version",
                ty: "Option<u64>",
                index: 5,
            },
            Field {
                name: "commit_version",
                ty: "Option<u64>",
                index: 6,
            },
            Field {
                name: "materialized",
                ty: "bool",
                index: 7,
            },
            Field {
                name: "visibility",
                ty: "Option<VisibilityState>",
                index: 8,
            },
        ],
        variants: &[],
    },
    Type {
        name: "IndexVisibility",
        kind: "enum",
        fields: &[],
        variants: &[
            Variant {
                name: "sync",
                id: 0,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "async",
                id: 1,
                shape: "unit",
                fields: &[],
            },
        ],
    },
    Type {
        name: "IsolationLevel",
        kind: "enum",
        fields: &[],
        variants: &[
            Variant {
                name: "snapshot",
                id: 0,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "serializable",
                id: 1,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "pessimistic",
                id: 2,
                shape: "unit",
                fields: &[],
            },
        ],
    },
    Type {
        name: "RequestDurability",
        kind: "enum",
        fields: &[],
        variants: &[
            Variant {
                name: "buffered",
                id: 0,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "synced",
                id: 1,
                shape: "unit",
                fields: &[],
            },
        ],
    },
    Type {
        name: "VisibilityPendingReason",
        kind: "enum",
        fields: &[],
        variants: &[
            Variant {
                name: "timeout",
                id: 0,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "reopen_required",
                id: 1,
                shape: "unit",
                fields: &[],
            },
        ],
    },
    Type {
        name: "VisibilityState",
        kind: "enum",
        fields: &[],
        variants: &[
            Variant {
                name: "visible",
                id: 0,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "pending",
                id: 1,
                shape: "struct",
                fields: &[
                    Field {
                        name: "visible_through",
                        ty: "u64",
                        index: 0,
                    },
                    Field {
                        name: "blocking_version",
                        ty: "u64",
                        index: 1,
                    },
                    Field {
                        name: "reason",
                        ty: "VisibilityPendingReason",
                        index: 2,
                    },
                ],
            },
        ],
    },
    Type {
        name: "VisibilityWait",
        kind: "enum",
        fields: &[],
        variants: &[
            Variant {
                name: "strict",
                id: 0,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "bounded",
                id: 1,
                shape: "struct",
                fields: &[Field {
                    name: "timeout_ms",
                    ty: "u64",
                    index: 0,
                }],
            },
        ],
    },
    Type {
        name: "EdgeKind",
        kind: "enum",
        fields: &[],
        variants: &[
            Variant {
                name: "explicit",
                id: 0,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "data_flow",
                id: 1,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "both",
                id: 2,
                shape: "unit",
                fields: &[],
            },
        ],
    },
    Type {
        name: "InsertedRecord",
        kind: "struct",
        fields: &[
            Field {
                name: "id",
                ty: "Option<RecordId>",
                index: 0,
            },
            Field {
                name: "fields",
                ty: "QueryValue",
                index: 1,
            },
        ],
        variants: &[],
    },
    Type {
        name: "TypedReplyDto",
        kind: "enum",
        fields: &[],
        variants: &[
            Variant {
                name: "ExportStartReceipt",
                id: 0,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "ExportStartReceipt",
                    index: 0,
                }],
            },
            Variant {
                name: "ExportStatusReceipt",
                id: 1,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "ExportStatusReceipt",
                    index: 0,
                }],
            },
            Variant {
                name: "ExportCancelReceipt",
                id: 2,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "ExportCancelReceipt",
                    index: 0,
                }],
            },
            Variant {
                name: "ChangesSinceResponse",
                id: 3,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "ChangesSinceResponse",
                    index: 0,
                }],
            },
            Variant {
                name: "SchemaMigrationApplyResult",
                id: 4,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "SchemaMigrationApplyResult",
                    index: 0,
                }],
            },
            Variant {
                name: "SchemaMigrationPlanResult",
                id: 5,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "SchemaMigrationPlanResult",
                    index: 0,
                }],
            },
            Variant {
                name: "SchemaMigrationStatusResult",
                id: 6,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "SchemaMigrationStatusResult",
                    index: 0,
                }],
            },
            Variant {
                name: "SeedRepositoryStatusLive",
                id: 7,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "SeedSubscriptionLiveStatus",
                    index: 0,
                }],
            },
        ],
    },
    Type {
        name: "SchemaMutationReceipt",
        kind: "struct",
        fields: &[],
        variants: &[],
    },
    Type {
        name: "DescribeTableReceipt",
        kind: "struct",
        fields: &[],
        variants: &[],
    },
    Type {
        name: "ListIndexesReceipt",
        kind: "struct",
        fields: &[],
        variants: &[],
    },
    Type {
        name: "UpdateReturnMode",
        kind: "enum",
        fields: &[],
        variants: &[
            Variant {
                name: "all",
                id: 0,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "changed",
                id: 1,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "unchanged",
                id: 2,
                shape: "unit",
                fields: &[],
            },
        ],
    },
    Type {
        name: "UpdateSelect",
        kind: "struct",
        fields: &[
            Field {
                name: "return_mode",
                ty: "UpdateReturnMode",
                index: 0,
            },
            Field {
                name: "fields",
                ty: "Option<Vec<String>>",
                index: 1,
            },
        ],
        variants: &[],
    },
    Type {
        name: "DeleteSelect",
        kind: "struct",
        fields: &[Field {
            name: "fields",
            ty: "Option<Vec<String>>",
            index: 0,
        }],
        variants: &[],
    },
    Type {
        name: "InsertSelect",
        kind: "struct",
        fields: &[Field {
            name: "fields",
            ty: "Option<Vec<String>>",
            index: 0,
        }],
        variants: &[],
    },
    Type {
        name: "InsertOp",
        kind: "struct",
        fields: &[
            Field {
                name: "insert_into",
                ty: "TableRef",
                index: 0,
            },
            Field {
                name: "values",
                ty: "tombstone: Vec<QueryValue> (index retained only; not emitted or accepted)",
                index: 1,
            },
            Field {
                name: "records_idmsgpack",
                ty: "Vec<ByteBuf>",
                index: 2,
            },
            Field {
                name: "select",
                ty: "Option<InsertSelect>",
                index: 3,
            },
            Field {
                name: "on_conflict",
                ty: "Option<InsertConflict>",
                index: 4,
            },
        ],
        variants: &[],
    },
    Type {
        name: "UpdateOp",
        kind: "struct",
        fields: &[
            Field {
                name: "update",
                ty: "TableRef",
                index: 0,
            },
            Field {
                name: "where",
                ty: "Option<Filter>",
                index: 1,
            },
            Field {
                name: "set",
                ty: "crate::write::DVal",
                index: 2,
            },
            Field {
                name: "select",
                ty: "Option<UpdateSelect>",
                index: 3,
            },
            Field {
                name: "expected_version",
                ty: "Option<u64>",
                index: 4,
            },
        ],
        variants: &[],
    },
    Type {
        name: "SetOp",
        kind: "struct",
        fields: &[
            Field {
                name: "set",
                ty: "TableRef",
                index: 0,
            },
            Field {
                name: "key",
                ty: "crate::write::DVal",
                index: 1,
            },
            Field {
                name: "value",
                ty: "crate::write::DVal",
                index: 2,
            },
        ],
        variants: &[],
    },
    Type {
        name: "DeleteOp",
        kind: "struct",
        fields: &[
            Field {
                name: "delete_from",
                ty: "TableRef",
                index: 0,
            },
            Field {
                name: "where",
                ty: "Filter",
                index: 1,
            },
            Field {
                name: "select",
                ty: "Option<DeleteSelect>",
                index: 2,
            },
            Field {
                name: "expected_version",
                ty: "Option<u64>",
                index: 3,
            },
        ],
        variants: &[],
    },
    Type {
        name: "WriteResult",
        kind: "struct",
        fields: &[
            Field {
                name: "affected",
                ty: "u64",
                index: 0,
            },
            Field {
                name: "records",
                ty: "Vec<InsertedRecord>",
                index: 1,
            },
            Field {
                name: "execution_time_us",
                ty: "u64",
                index: 2,
            },
        ],
        variants: &[],
    },
    Type {
        name: "InsertConflict",
        kind: "struct",
        fields: &[
            Field {
                name: "target",
                ty: "Vec<IdPath>",
                index: 0,
            },
            Field {
                name: "action",
                ty: "ConflictAction",
                index: 1,
            },
        ],
        variants: &[],
    },
    Type {
        name: "ConflictAction",
        kind: "enum",
        fields: &[],
        variants: &[Variant {
            name: "select",
            id: 0,
            shape: "unit",
            fields: &[],
        }],
    },
    Type {
        name: "CallOp",
        kind: "struct",
        fields: &[
            Field {
                name: "call",
                ty: "String",
                index: 0,
            },
            Field {
                name: "params",
                ty: "Vec<FilterValue>",
                index: 1,
            },
            Field {
                name: "repo",
                ty: "String",
                index: 2,
            },
        ],
        variants: &[],
    },
    Type {
        name: "DeliverMode",
        kind: "enum",
        fields: &[],
        variants: &[
            Variant {
                name: "records",
                id: 0,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "keys",
                id: 1,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "batch",
                id: 2,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "SubBatchOp",
                    index: 0,
                }],
            },
            Variant {
                name: "call",
                id: 3,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "CallOp",
                    index: 0,
                }],
            },
        ],
    },
    Type {
        name: "EventMask",
        kind: "enum",
        fields: &[],
        variants: &[
            Variant {
                name: "all",
                id: 0,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "put",
                id: 1,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "delete",
                id: 2,
                shape: "unit",
                fields: &[],
            },
        ],
    },
    Type {
        name: "SubscriptionSource",
        kind: "struct",
        fields: &[
            Field {
                name: "table",
                ty: "TableRef",
                index: 0,
            },
            Field {
                name: "filter",
                ty: "Option<Filter>",
                index: 1,
            },
            Field {
                name: "events",
                ty: "EventMask",
                index: 2,
            },
        ],
        variants: &[],
    },
    Type {
        name: "SubscribeOp",
        kind: "struct",
        fields: &[
            Field {
                name: "subscribe",
                ty: "Vec<SubscriptionSource>",
                index: 0,
            },
            Field {
                name: "deliver",
                ty: "DeliverMode",
                index: 1,
            },
            Field {
                name: "initial",
                ty: "bool",
                index: 2,
            },
            Field {
                name: "from_version",
                ty: "Option<u64>",
                index: 3,
            },
            Field {
                name: "incarnations",
                ty: "bool",
                index: 4,
            },
        ],
        variants: &[],
    },
    Type {
        name: "UnsubscribeOp",
        kind: "struct",
        fields: &[Field {
            name: "unsubscribe",
            ty: "u64",
            index: 0,
        }],
        variants: &[],
    },
    Type {
        name: "ReadQuery",
        kind: "struct",
        fields: &[
            Field {
                name: "from",
                ty: "TableRef",
                index: 0,
            },
            Field {
                name: "select",
                ty: "Select",
                index: 1,
            },
            Field {
                name: "where",
                ty: "Option<Filter>",
                index: 2,
            },
            Field {
                name: "group_by",
                ty: "Option<GroupBy>",
                index: 3,
            },
            Field {
                name: "order_by",
                ty: "Option<OrderBy>",
                index: 4,
            },
            Field {
                name: "pagination",
                ty: "Pagination",
                index: 5,
            },
            Field {
                name: "count_total",
                ty: "bool",
                index: 6,
            },
            Field {
                name: "temporal",
                ty: "Temporal",
                index: 7,
            },
            Field {
                name: "with_version",
                ty: "bool",
                index: 8,
            },
            Field {
                name: "explain",
                ty: "bool",
                index: 9,
            },
        ],
        variants: &[],
    },
    Type {
        name: "Select",
        kind: "struct",
        fields: &[
            Field {
                name: "items",
                ty: "Vec<SelectItem>",
                index: 0,
            },
            Field {
                name: "distinct",
                ty: "bool",
                index: 1,
            },
        ],
        variants: &[],
    },
    // #2832: numeric enum uses bare unit id then one-entry payload map
    Type {
        name: "SelectItem",
        kind: "enum",
        fields: &[],
        variants: &[
            Variant {
                name: "all",
                id: 0,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "field",
                id: 1,
                shape: "struct",
                fields: &[
                    Field {
                        name: "path",
                        ty: "FieldPath",
                        index: 0,
                    },
                    Field {
                        name: "alias",
                        ty: "Option<String>",
                        index: 1,
                    },
                ],
            },
            Variant {
                name: "aggregate",
                id: 2,
                shape: "struct",
                fields: &[
                    Field {
                        name: "func",
                        ty: "AggFunc",
                        index: 0,
                    },
                    Field {
                        name: "field",
                        ty: "AggregateField",
                        index: 1,
                    },
                    Field {
                        name: "input",
                        ty: "Option<FilterValue>",
                        index: 2,
                    },
                    Field {
                        name: "alias",
                        ty: "Option<String>",
                        index: 3,
                    },
                    Field {
                        name: "distinct",
                        ty: "bool",
                        index: 4,
                    },
                ],
            },
            Variant {
                name: "count_all",
                id: 3,
                shape: "struct",
                fields: &[Field {
                    name: "alias",
                    ty: "Option<String>",
                    index: 0,
                }],
            },
            Variant {
                name: "aggregate_fn",
                id: 4,
                shape: "struct",
                fields: &[
                    Field {
                        name: "name",
                        ty: "String",
                        index: 0,
                    },
                    Field {
                        name: "field",
                        ty: "AggregateField",
                        index: 1,
                    },
                    Field {
                        name: "input",
                        ty: "Option<FilterValue>",
                        index: 2,
                    },
                    Field {
                        name: "args",
                        ty: "Vec<FilterValue>",
                        index: 3,
                    },
                    Field {
                        name: "alias",
                        ty: "Option<String>",
                        index: 4,
                    },
                    Field {
                        name: "distinct",
                        ty: "bool",
                        index: 5,
                    },
                ],
            },
            Variant {
                name: "function",
                id: 5,
                shape: "struct",
                fields: &[
                    Field {
                        name: "name",
                        ty: "String",
                        index: 0,
                    },
                    Field {
                        name: "args",
                        ty: "Vec<FilterValue>",
                        index: 1,
                    },
                    Field {
                        name: "alias",
                        ty: "Option<String>",
                        index: 2,
                    },
                ],
            },
            Variant {
                name: "expr",
                id: 6,
                shape: "struct",
                fields: &[
                    Field {
                        name: "expr",
                        ty: "SelectExpr",
                        index: 0,
                    },
                    Field {
                        name: "alias",
                        ty: "Option<String>",
                        index: 1,
                    },
                ],
            },
        ],
    },
    Type {
        name: "SelectExpr",
        kind: "enum",
        fields: &[],
        variants: &[
            Variant {
                name: "add",
                id: 0,
                shape: "struct",
                fields: &[
                    Field {
                        name: "left",
                        ty: "Box<SelectExpr>",
                        index: 0,
                    },
                    Field {
                        name: "right",
                        ty: "Box<SelectExpr>",
                        index: 1,
                    },
                ],
            },
            Variant {
                name: "sub",
                id: 1,
                shape: "struct",
                fields: &[
                    Field {
                        name: "left",
                        ty: "Box<SelectExpr>",
                        index: 0,
                    },
                    Field {
                        name: "right",
                        ty: "Box<SelectExpr>",
                        index: 1,
                    },
                ],
            },
            Variant {
                name: "mul",
                id: 2,
                shape: "struct",
                fields: &[
                    Field {
                        name: "left",
                        ty: "Box<SelectExpr>",
                        index: 0,
                    },
                    Field {
                        name: "right",
                        ty: "Box<SelectExpr>",
                        index: 1,
                    },
                ],
            },
            Variant {
                name: "div",
                id: 3,
                shape: "struct",
                fields: &[
                    Field {
                        name: "left",
                        ty: "Box<SelectExpr>",
                        index: 0,
                    },
                    Field {
                        name: "right",
                        ty: "Box<SelectExpr>",
                        index: 1,
                    },
                ],
            },
            Variant {
                name: "field",
                id: 4,
                shape: "struct",
                fields: &[Field {
                    name: "path",
                    ty: "FieldPath",
                    index: 0,
                }],
            },
            Variant {
                name: "literal",
                id: 5,
                shape: "struct",
                fields: &[Field {
                    name: "value",
                    ty: "SelectExprValue",
                    index: 0,
                }],
            },
        ],
    },
    Type {
        name: "SelectExprValue",
        kind: "enum",
        fields: &[],
        variants: &[
            Variant {
                name: "Null",
                id: 0,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "Bool",
                id: 1,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "bool",
                    index: 0,
                }],
            },
            Variant {
                name: "Int",
                id: 2,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "i64",
                    index: 0,
                }],
            },
            Variant {
                name: "Float",
                id: 3,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "f64",
                    index: 0,
                }],
            },
            Variant {
                name: "String",
                id: 4,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "String",
                    index: 0,
                }],
            },
        ],
    },
    Type {
        name: "AggFunc",
        kind: "enum",
        fields: &[],
        variants: &[
            Variant {
                name: "count",
                id: 0,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "sum",
                id: 1,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "avg",
                id: 2,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "min",
                id: 3,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "max",
                id: 4,
                shape: "unit",
                fields: &[],
            },
        ],
    },
    Type {
        name: "AggregateField",
        kind: "enum",
        fields: &[],
        variants: &[
            Variant {
                name: "Field",
                id: 0,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "FieldPath",
                    index: 0,
                }],
            },
            Variant {
                name: "All",
                id: 1,
                shape: "unit",
                fields: &[],
            },
        ],
    },
    Type {
        name: "GroupBy",
        kind: "struct",
        fields: &[
            Field {
                name: "fields",
                ty: "Vec<FieldPath>",
                index: 0,
            },
            Field {
                name: "having",
                ty: "Option<Filter>",
                index: 1,
            },
        ],
        variants: &[],
    },
    Type {
        name: "Pagination",
        kind: "enum",
        fields: &[],
        variants: &[
            Variant {
                name: "LimitOffset",
                id: 0,
                shape: "struct",
                fields: &[
                    Field {
                        name: "limit",
                        ty: "Option<u64>",
                        index: 0,
                    },
                    Field {
                        name: "offset",
                        ty: "u64",
                        index: 1,
                    },
                ],
            },
            Variant {
                name: "Page",
                id: 1,
                shape: "struct",
                fields: &[
                    Field {
                        name: "page",
                        ty: "u64",
                        index: 0,
                    },
                    Field {
                        name: "page_size",
                        ty: "u64",
                        index: 1,
                    },
                ],
            },
            Variant {
                name: "After",
                id: 2,
                shape: "struct",
                fields: &[
                    Field {
                        name: "key",
                        ty: "Vec<DVal>",
                        index: 0,
                    },
                    Field {
                        name: "limit",
                        ty: "Option<u64>",
                        index: 1,
                    },
                    Field {
                        name: "after_id",
                        ty: "Option<RecordId>",
                        index: 2,
                    },
                ],
            },
            Variant {
                name: "None",
                id: 3,
                shape: "unit",
                fields: &[],
            },
        ],
    },
    Type {
        name: "PaginationInfo",
        kind: "struct",
        fields: &[
            Field {
                name: "total_count",
                ty: "Option<u64>",
                index: 0,
            },
            Field {
                name: "total_pages",
                ty: "Option<u64>",
                index: 1,
            },
            Field {
                name: "current_page",
                ty: "Option<u64>",
                index: 2,
            },
            Field {
                name: "page_size",
                ty: "Option<u64>",
                index: 3,
            },
            Field {
                name: "has_next",
                ty: "bool",
                index: 4,
            },
            Field {
                name: "has_prev",
                ty: "bool",
                index: 5,
            },
        ],
        variants: &[],
    },
    Type {
        name: "OrderBy",
        kind: "struct",
        fields: &[Field {
            name: "items",
            ty: "Vec<OrderByItem>",
            index: 0,
        }],
        variants: &[],
    },
    Type {
        name: "OrderByItem",
        kind: "struct",
        fields: &[
            Field {
                name: "field",
                ty: "FieldPath",
                index: 0,
            },
            Field {
                name: "direction",
                ty: "OrderDirection",
                index: 1,
            },
            Field {
                name: "nulls",
                ty: "Option<NullsOrder>",
                index: 2,
            },
        ],
        variants: &[],
    },
    Type {
        name: "OrderDirection",
        kind: "enum",
        fields: &[],
        variants: &[
            Variant {
                name: "asc",
                id: 0,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "desc",
                id: 1,
                shape: "unit",
                fields: &[],
            },
        ],
    },
    Type {
        name: "NullsOrder",
        kind: "enum",
        fields: &[],
        variants: &[
            Variant {
                name: "first",
                id: 0,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "last",
                id: 1,
                shape: "unit",
                fields: &[],
            },
        ],
    },
    Type {
        name: "At",
        kind: "enum",
        fields: &[],
        variants: &[
            Variant {
                name: "version",
                id: 0,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "u64",
                    index: 0,
                }],
            },
            Variant {
                name: "timestamp",
                id: 1,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "u64",
                    index: 0,
                }],
            },
        ],
    },
    Type {
        name: "Temporal",
        kind: "enum",
        fields: &[],
        variants: &[
            Variant {
                name: "latest",
                id: 0,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "as_of",
                id: 1,
                shape: "struct",
                fields: &[Field {
                    name: "at",
                    ty: "At",
                    index: 0,
                }],
            },
            Variant {
                name: "history",
                id: 2,
                shape: "struct",
                fields: &[
                    Field {
                        name: "from",
                        ty: "Option<At>",
                        index: 0,
                    },
                    Field {
                        name: "to",
                        ty: "Option<At>",
                        index: 1,
                    },
                    Field {
                        name: "limit",
                        ty: "Option<u64>",
                        index: 2,
                    },
                    Field {
                        name: "order",
                        ty: "OrderDirection",
                        index: 3,
                    },
                ],
            },
        ],
    },
    Type {
        name: "QueryRecord",
        kind: "enum",
        fields: &[],
        variants: &[
            Variant {
                name: "Direct",
                id: 0,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "QueryValue",
                    index: 0,
                }],
            },
            Variant {
                name: "Inserted",
                id: 1,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "InsertedRecord",
                    index: 0,
                }],
            },
            Variant {
                name: "IdBytes",
                id: 2,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "ByteBuf",
                    index: 0,
                }],
            },
        ],
    },
    Type {
        name: "PlanType",
        kind: "enum",
        fields: &[],
        variants: &[
            Variant {
                name: "KeysetSeek",
                id: 0,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "OrderLimitFast",
                id: 1,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "Index2",
                id: 2,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "IndexScan",
                id: 3,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "SortedIndexScan",
                id: 4,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "AndRangeIndexScan",
                id: 5,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "CounterShortcut",
                id: 6,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "MinMaxIndex",
                id: 7,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "FullScan",
                id: 8,
                shape: "unit",
                fields: &[],
            },
        ],
    },
    Type {
        name: "ExplainPlan",
        kind: "struct",
        fields: &[
            Field {
                name: "plan_type",
                ty: "PlanType",
                index: 0,
            },
            Field {
                name: "index_used",
                ty: "Option<String>",
                index: 1,
            },
            Field {
                name: "estimated_rows",
                ty: "Option<u64>",
                index: 2,
            },
        ],
        variants: &[],
    },
    Type {
        name: "QueryStats",
        kind: "struct",
        fields: &[
            Field {
                name: "index_used",
                ty: "Option<String>",
                index: 0,
            },
            Field {
                name: "records_scanned",
                ty: "u64",
                index: 1,
            },
            Field {
                name: "records_returned",
                ty: "u64",
                index: 2,
            },
            Field {
                name: "execution_time_us",
                ty: "u64",
                index: 3,
            },
        ],
        variants: &[],
    },
    Type {
        name: "CorruptRecordRef",
        kind: "struct",
        fields: &[
            Field {
                name: "table",
                ty: "String",
                index: 0,
            },
            Field {
                name: "id",
                ty: "RecordId",
                index: 1,
            },
        ],
        variants: &[],
    },
    Type {
        name: "QueryResult",
        kind: "struct",
        fields: &[
            Field {
                name: "receipt",
                ty: "Option<crate::batch::TransactionInfo>",
                index: 0,
            },
            Field {
                name: "records",
                ty: "Vec<QueryRecord>",
                index: 1,
            },
            Field {
                name: "stats",
                ty: "Option<QueryStats>",
                index: 2,
            },
            Field {
                name: "pagination",
                ty: "Option<PaginationInfo>",
                index: 3,
            },
            Field {
                name: "value",
                ty: "Option<QueryResultValue>",
                index: 4,
            },
            Field {
                name: "explain",
                ty: "Option<ExplainPlan>",
                index: 5,
            },
            Field {
                name: "skipped",
                ty: "bool",
                index: 6,
            },
            Field {
                name: "versions",
                ty: "Option<Vec<u64>>",
                index: 7,
            },
            Field {
                name: "corrupt_records",
                ty: "Vec<CorruptRecordRef>",
                index: 8,
            },
            Field {
                name: "op_id",
                ty: "Option<RecordId>",
                index: 9,
            },
            Field {
                name: "ddl_status",
                ty: "Option<DdlOpState>",
                index: 10,
            },
        ],
        variants: &[],
    },
    Type {
        name: "DdlOpStatus",
        kind: "struct",
        fields: &[
            Field {
                name: "op_id",
                ty: "RecordId",
                index: 0,
            },
            Field {
                name: "kind",
                ty: "DdlOpKind",
                index: 1,
            },
            Field {
                name: "state",
                ty: "DdlOpState",
                index: 2,
            },
        ],
        variants: &[],
    },
    Type {
        name: "DdlOpKind",
        kind: "enum",
        fields: &[],
        variants: &[
            Variant {
                name: "create_hash_index",
                id: 0,
                shape: "struct",
                fields: &[
                    Field {
                        name: "index_name",
                        ty: "String",
                        index: 0,
                    },
                    Field {
                        name: "table_name",
                        ty: "String",
                        index: 1,
                    },
                ],
            },
            Variant {
                name: "create_unique_hash_index",
                id: 1,
                shape: "struct",
                fields: &[
                    Field {
                        name: "index_name",
                        ty: "String",
                        index: 0,
                    },
                    Field {
                        name: "table_name",
                        ty: "String",
                        index: 1,
                    },
                ],
            },
            Variant {
                name: "drop_hash_index",
                id: 2,
                shape: "struct",
                fields: &[Field {
                    name: "index_name",
                    ty: "String",
                    index: 0,
                }],
            },
            Variant {
                name: "drop_unique_hash_index",
                id: 3,
                shape: "struct",
                fields: &[Field {
                    name: "index_name",
                    ty: "String",
                    index: 0,
                }],
            },
            Variant {
                name: "rename_hash_index",
                id: 4,
                shape: "struct",
                fields: &[
                    Field {
                        name: "old_name",
                        ty: "String",
                        index: 0,
                    },
                    Field {
                        name: "new_name",
                        ty: "String",
                        index: 1,
                    },
                ],
            },
            Variant {
                name: "rename_unique_hash_index",
                id: 5,
                shape: "struct",
                fields: &[
                    Field {
                        name: "old_name",
                        ty: "String",
                        index: 0,
                    },
                    Field {
                        name: "new_name",
                        ty: "String",
                        index: 1,
                    },
                ],
            },
            Variant {
                name: "drop_index2",
                id: 6,
                shape: "struct",
                fields: &[Field {
                    name: "index_name",
                    ty: "String",
                    index: 0,
                }],
            },
            Variant {
                name: "drop_sorted_index",
                id: 7,
                shape: "struct",
                fields: &[Field {
                    name: "index_name",
                    ty: "String",
                    index: 0,
                }],
            },
            Variant {
                name: "rename_sorted_index",
                id: 8,
                shape: "struct",
                fields: &[
                    Field {
                        name: "old_name",
                        ty: "String",
                        index: 0,
                    },
                    Field {
                        name: "new_name",
                        ty: "String",
                        index: 1,
                    },
                ],
            },
            Variant {
                name: "rename_index2",
                id: 9,
                shape: "struct",
                fields: &[
                    Field {
                        name: "old_name",
                        ty: "String",
                        index: 0,
                    },
                    Field {
                        name: "new_name",
                        ty: "String",
                        index: 1,
                    },
                ],
            },
            Variant {
                name: "other",
                id: 10,
                shape: "unit",
                fields: &[],
            },
        ],
    },
    Type {
        name: "DdlOpState",
        kind: "enum",
        fields: &[],
        variants: &[
            Variant {
                name: "in_progress",
                id: 0,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "succeeded",
                id: 1,
                shape: "struct",
                fields: &[Field {
                    name: "completed_at",
                    ty: "u64",
                    index: 0,
                }],
            },
            Variant {
                name: "succeeded_via_crash_recovery",
                id: 2,
                shape: "struct",
                fields: &[Field {
                    name: "completed_at_restart",
                    ty: "u64",
                    index: 0,
                }],
            },
            Variant {
                name: "failed",
                id: 3,
                shape: "struct",
                fields: &[Field {
                    name: "fault",
                    ty: "crate::wire::WireFault",
                    index: 0,
                }],
            },
            Variant {
                name: "unknown",
                id: 4,
                shape: "unit",
                fields: &[],
            },
        ],
    },
    Type {
        name: "Filter",
        kind: "enum",
        fields: &[],
        variants: &[
            Variant {
                name: "eq",
                id: 0,
                shape: "struct",
                fields: &[
                    Field {
                        name: "field",
                        ty: "FieldPath",
                        index: 0,
                    },
                    Field {
                        name: "value",
                        ty: "FilterValue",
                        index: 1,
                    },
                ],
            },
            Variant {
                name: "ne",
                id: 1,
                shape: "struct",
                fields: &[
                    Field {
                        name: "field",
                        ty: "FieldPath",
                        index: 0,
                    },
                    Field {
                        name: "value",
                        ty: "FilterValue",
                        index: 1,
                    },
                ],
            },
            Variant {
                name: "gt",
                id: 2,
                shape: "struct",
                fields: &[
                    Field {
                        name: "field",
                        ty: "FieldPath",
                        index: 0,
                    },
                    Field {
                        name: "value",
                        ty: "FilterValue",
                        index: 1,
                    },
                ],
            },
            Variant {
                name: "gte",
                id: 3,
                shape: "struct",
                fields: &[
                    Field {
                        name: "field",
                        ty: "FieldPath",
                        index: 0,
                    },
                    Field {
                        name: "value",
                        ty: "FilterValue",
                        index: 1,
                    },
                ],
            },
            Variant {
                name: "lt",
                id: 4,
                shape: "struct",
                fields: &[
                    Field {
                        name: "field",
                        ty: "FieldPath",
                        index: 0,
                    },
                    Field {
                        name: "value",
                        ty: "FilterValue",
                        index: 1,
                    },
                ],
            },
            Variant {
                name: "lte",
                id: 5,
                shape: "struct",
                fields: &[
                    Field {
                        name: "field",
                        ty: "FieldPath",
                        index: 0,
                    },
                    Field {
                        name: "value",
                        ty: "FilterValue",
                        index: 1,
                    },
                ],
            },
            Variant {
                name: "like",
                id: 6,
                shape: "struct",
                fields: &[
                    Field {
                        name: "field",
                        ty: "FieldPath",
                        index: 0,
                    },
                    Field {
                        name: "pattern",
                        ty: "String",
                        index: 1,
                    },
                ],
            },
            Variant {
                name: "i_like",
                id: 7,
                shape: "struct",
                fields: &[
                    Field {
                        name: "field",
                        ty: "FieldPath",
                        index: 0,
                    },
                    Field {
                        name: "pattern",
                        ty: "String",
                        index: 1,
                    },
                ],
            },
            Variant {
                name: "regex",
                id: 8,
                shape: "struct",
                fields: &[
                    Field {
                        name: "field",
                        ty: "FieldPath",
                        index: 0,
                    },
                    Field {
                        name: "pattern",
                        ty: "String",
                        index: 1,
                    },
                ],
            },
            Variant {
                name: "is_null",
                id: 9,
                shape: "struct",
                fields: &[Field {
                    name: "field",
                    ty: "FieldPath",
                    index: 0,
                }],
            },
            Variant {
                name: "is_not_null",
                id: 10,
                shape: "struct",
                fields: &[Field {
                    name: "field",
                    ty: "FieldPath",
                    index: 0,
                }],
            },
            Variant {
                name: "in",
                id: 11,
                shape: "struct",
                fields: &[
                    Field {
                        name: "field",
                        ty: "FieldPath",
                        index: 0,
                    },
                    Field {
                        name: "values",
                        ty: "Vec<FilterValue>",
                        index: 1,
                    },
                ],
            },
            Variant {
                name: "not_in",
                id: 12,
                shape: "struct",
                fields: &[
                    Field {
                        name: "field",
                        ty: "FieldPath",
                        index: 0,
                    },
                    Field {
                        name: "values",
                        ty: "Vec<FilterValue>",
                        index: 1,
                    },
                ],
            },
            Variant {
                name: "contains",
                id: 13,
                shape: "struct",
                fields: &[
                    Field {
                        name: "field",
                        ty: "FieldPath",
                        index: 0,
                    },
                    Field {
                        name: "value",
                        ty: "FilterValue",
                        index: 1,
                    },
                ],
            },
            Variant {
                name: "contains_any",
                id: 14,
                shape: "struct",
                fields: &[
                    Field {
                        name: "field",
                        ty: "FieldPath",
                        index: 0,
                    },
                    Field {
                        name: "values",
                        ty: "Vec<FilterValue>",
                        index: 1,
                    },
                ],
            },
            Variant {
                name: "contains_all",
                id: 15,
                shape: "struct",
                fields: &[
                    Field {
                        name: "field",
                        ty: "FieldPath",
                        index: 0,
                    },
                    Field {
                        name: "values",
                        ty: "Vec<FilterValue>",
                        index: 1,
                    },
                ],
            },
            Variant {
                name: "between",
                id: 16,
                shape: "struct",
                fields: &[
                    Field {
                        name: "field",
                        ty: "FieldPath",
                        index: 0,
                    },
                    Field {
                        name: "from",
                        ty: "FilterValue",
                        index: 1,
                    },
                    Field {
                        name: "to",
                        ty: "FilterValue",
                        index: 2,
                    },
                ],
            },
            Variant {
                name: "exists",
                id: 17,
                shape: "struct",
                fields: &[Field {
                    name: "field",
                    ty: "FieldPath",
                    index: 0,
                }],
            },
            Variant {
                name: "not_exists",
                id: 18,
                shape: "struct",
                fields: &[Field {
                    name: "field",
                    ty: "FieldPath",
                    index: 0,
                }],
            },
            Variant {
                name: "and",
                id: 19,
                shape: "struct",
                fields: &[Field {
                    name: "filters",
                    ty: "Vec<Filter>",
                    index: 0,
                }],
            },
            Variant {
                name: "or",
                id: 20,
                shape: "struct",
                fields: &[Field {
                    name: "filters",
                    ty: "Vec<Filter>",
                    index: 0,
                }],
            },
            Variant {
                name: "not",
                id: 21,
                shape: "struct",
                fields: &[Field {
                    name: "filter",
                    ty: "Box<Filter>",
                    index: 0,
                }],
            },
            Variant {
                name: "field",
                id: 22,
                shape: "struct",
                fields: &[
                    Field {
                        name: "field",
                        ty: "FieldPath",
                        index: 0,
                    },
                    Field {
                        name: "value",
                        ty: "FilterValue",
                        index: 1,
                    },
                ],
            },
            Variant {
                name: "value_compare",
                id: 23,
                shape: "struct",
                fields: &[
                    Field {
                        name: "left",
                        ty: "FilterValue",
                        index: 0,
                    },
                    Field {
                        name: "cmp",
                        ty: "ValueCompareOp",
                        index: 1,
                    },
                    Field {
                        name: "right",
                        ty: "FilterValue",
                        index: 2,
                    },
                ],
            },
            Variant {
                name: "fts",
                id: 24,
                shape: "struct",
                fields: &[
                    Field {
                        name: "field",
                        ty: "FieldPath",
                        index: 0,
                    },
                    Field {
                        name: "query",
                        ty: "String",
                        index: 1,
                    },
                    Field {
                        name: "mode",
                        ty: "String",
                        index: 2,
                    },
                    Field {
                        name: "limit",
                        ty: "Option<u32>",
                        index: 3,
                    },
                ],
            },
            Variant {
                name: "vector_similarity",
                id: 25,
                shape: "struct",
                fields: &[
                    Field {
                        name: "field",
                        ty: "FieldPath",
                        index: 0,
                    },
                    Field {
                        name: "query",
                        ty: "Vec<f32>",
                        index: 1,
                    },
                    Field {
                        name: "k",
                        ty: "u32",
                        index: 2,
                    },
                    Field {
                        name: "ef_search",
                        ty: "Option<u32>",
                        index: 3,
                    },
                    Field {
                        name: "oversample",
                        ty: "Option<f32>",
                        index: 4,
                    },
                ],
            },
            Variant {
                name: "computed",
                id: 26,
                shape: "struct",
                fields: &[
                    Field {
                        name: "expr_op",
                        ty: "String",
                        index: 0,
                    },
                    Field {
                        name: "field",
                        ty: "FieldPath",
                        index: 1,
                    },
                    Field {
                        name: "expr_args",
                        ty: "Option<Vec<FilterValue>>",
                        index: 2,
                    },
                    Field {
                        name: "cmp",
                        ty: "String",
                        index: 3,
                    },
                    Field {
                        name: "value",
                        ty: "FilterValue",
                        index: 4,
                    },
                ],
            },
        ],
    },
    Type {
        name: "ValueCompareOp",
        kind: "enum",
        fields: &[],
        variants: &[
            Variant {
                name: "eq",
                id: 0,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "ne",
                id: 1,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "gt",
                id: 2,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "gte",
                id: 3,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "lt",
                id: 4,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "lte",
                id: 5,
                shape: "unit",
                fields: &[],
            },
        ],
    },
    Type {
        name: "FilterValue",
        kind: "enum",
        fields: &[],
        variants: &[
            Variant {
                name: "Null",
                id: 0,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "Bool",
                id: 1,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "bool",
                    index: 0,
                }],
            },
            Variant {
                name: "Int",
                id: 2,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "i64",
                    index: 0,
                }],
            },
            Variant {
                name: "Float",
                id: 3,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "f64",
                    index: 0,
                }],
            },
            Variant {
                name: "Binary",
                id: 4,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "Vec<u8>",
                    index: 0,
                }],
            },
            Variant {
                name: "String",
                id: 5,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "String",
                    index: 0,
                }],
            },
            Variant {
                name: "Array",
                id: 6,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "Vec<FilterValue>",
                    index: 0,
                }],
            },
            Variant {
                name: "FieldRef",
                id: 7,
                shape: "struct",
                fields: &[Field {
                    name: "$ref",
                    ty: "FieldPath",
                    index: 0,
                }],
            },
            Variant {
                name: "QueryRef",
                id: 8,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "RefStep",
                    index: 0,
                }],
            },
            Variant {
                name: "FnCall",
                id: 9,
                shape: "struct",
                fields: &[Field {
                    name: "$fn",
                    ty: "FnCall",
                    index: 0,
                }],
            },
            Variant {
                name: "Expr",
                id: 10,
                shape: "struct",
                fields: &[Field {
                    name: "$expr",
                    ty: "FilterExpr",
                    index: 0,
                }],
            },
            Variant {
                name: "Cond",
                id: 11,
                shape: "struct",
                fields: &[Field {
                    name: "$cond",
                    ty: "Box<Cond>",
                    index: 0,
                }],
            },
            Variant {
                name: "Param",
                id: 12,
                shape: "struct",
                fields: &[Field {
                    name: "$param",
                    ty: "String",
                    index: 0,
                }],
            },
        ],
    },
    Type {
        name: "FnCall",
        kind: "enum",
        fields: &[],
        variants: &[
            Variant {
                name: "Simple",
                id: 0,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "String",
                    index: 0,
                }],
            },
            Variant {
                name: "Complex",
                id: 1,
                shape: "struct",
                fields: &[
                    Field {
                        name: "name",
                        ty: "String",
                        index: 0,
                    },
                    Field {
                        name: "args",
                        ty: "Vec<FilterValue>",
                        index: 1,
                    },
                ],
            },
        ],
    },
    Type {
        name: "FilterExpr",
        kind: "struct",
        fields: &[
            Field {
                name: "op",
                ty: "FilterExprOp",
                index: 0,
            },
            Field {
                name: "args",
                ty: "Vec<FilterValue>",
                index: 1,
            },
        ],
        variants: &[],
    },
    Type {
        name: "FilterExprOp",
        kind: "enum",
        fields: &[],
        variants: &[
            Variant {
                name: "add",
                id: 0,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "sub",
                id: 1,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "mul",
                id: 2,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "div",
                id: 3,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "mod",
                id: 4,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "neg",
                id: 5,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "concat",
                id: 6,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "lower",
                id: 7,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "upper",
                id: 8,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "trim",
                id: 9,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "length",
                id: 10,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "and",
                id: 11,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "or",
                id: 12,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "not",
                id: 13,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "eq",
                id: 14,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "ne",
                id: 15,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "gt",
                id: 16,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "gte",
                id: 17,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "lt",
                id: 18,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "lte",
                id: 19,
                shape: "unit",
                fields: &[],
            },
        ],
    },
    Type {
        name: "Cond",
        kind: "struct",
        fields: &[
            Field {
                name: "if",
                ty: "Box<Filter>",
                index: 0,
            },
            Field {
                name: "then",
                ty: "FilterValue",
                index: 1,
            },
            Field {
                name: "else",
                ty: "FilterValue",
                index: 2,
            },
        ],
        variants: &[],
    },
    Type {
        name: "CreateDbOp",
        kind: "struct",
        fields: &[
            Field {
                name: "create_db",
                ty: "String",
                index: 0,
            },
            Field {
                name: "if_not_exists",
                ty: "bool",
                index: 1,
            },
        ],
        variants: &[],
    },
    Type {
        name: "DropDbOp",
        kind: "struct",
        fields: &[
            Field {
                name: "drop_db",
                ty: "String",
                index: 0,
            },
            Field {
                name: "hmac",
                ty: "Option<String>",
                index: 1,
            },
            Field {
                name: "cascade",
                ty: "bool",
                index: 2,
            },
            Field {
                name: "if_exists",
                ty: "bool",
                index: 3,
            },
        ],
        variants: &[],
    },
    Type {
        name: "CreateRepoOp",
        kind: "struct",
        fields: &[
            Field {
                name: "create_repo",
                ty: "String",
                index: 0,
            },
            Field {
                name: "engine",
                ty: "Option<String>",
                index: 1,
            },
            Field {
                name: "path",
                ty: "Option<String>",
                index: 2,
            },
            Field {
                name: "tables",
                ty: "Vec<String>",
                index: 3,
            },
            Field {
                name: "if_not_exists",
                ty: "bool",
                index: 4,
            },
            Field {
                name: "durability",
                ty: "Option<DurabilityOverride>",
                index: 5,
            },
        ],
        variants: &[],
    },
    Type {
        name: "DropRepoOp",
        kind: "struct",
        fields: &[
            Field {
                name: "drop_repo",
                ty: "String",
                index: 0,
            },
            Field {
                name: "hmac",
                ty: "Option<String>",
                index: 1,
            },
            Field {
                name: "cascade",
                ty: "bool",
                index: 2,
            },
            Field {
                name: "if_exists",
                ty: "bool",
                index: 3,
            },
        ],
        variants: &[],
    },
    Type {
        name: "AlterRepoOp",
        kind: "struct",
        fields: &[
            Field {
                name: "alter_repo",
                ty: "String",
                index: 0,
            },
            Field {
                name: "durability",
                ty: "Option<DurabilityOverride>",
                index: 1,
            },
        ],
        variants: &[],
    },
    Type {
        name: "RenameRepoOp",
        kind: "struct",
        fields: &[
            Field {
                name: "rename_repo",
                ty: "String",
                index: 0,
            },
            Field {
                name: "to",
                ty: "String",
                index: 1,
            },
        ],
        variants: &[],
    },
    Type {
        name: "RenameDbOp",
        kind: "struct",
        fields: &[
            Field {
                name: "rename_db",
                ty: "String",
                index: 0,
            },
            Field {
                name: "to",
                ty: "String",
                index: 1,
            },
        ],
        variants: &[],
    },
    Type {
        name: "DescribeRepoOp",
        kind: "struct",
        fields: &[
            Field {
                name: "describe_repo",
                ty: "String",
                index: 0,
            },
            Field {
                name: "repo",
                ty: "String",
                index: 1,
            },
        ],
        variants: &[],
    },
    Type {
        name: "BufferConfigDto",
        kind: "struct",
        fields: &[
            Field {
                name: "max_bytes",
                ty: "usize",
                index: 0,
            },
            Field {
                name: "max_entries",
                ty: "usize",
                index: 1,
            },
            Field {
                name: "ttl_ms",
                ty: "Option<u64>",
                index: 2,
            },
        ],
        variants: &[],
    },
    Type {
        name: "BufferConfigPatch",
        kind: "struct",
        fields: &[
            Field {
                name: "max_bytes",
                ty: "Option<usize>",
                index: 0,
            },
            Field {
                name: "max_entries",
                ty: "Option<usize>",
                index: 1,
            },
            Field {
                name: "ttl_ms",
                ty: "Option<Option<u64>>",
                index: 2,
            },
        ],
        variants: &[],
    },
    Type {
        name: "SetBufferConfigOp",
        kind: "struct",
        fields: &[
            Field {
                name: "set_buffer_config",
                ty: "String",
                index: 0,
            },
            Field {
                name: "repo",
                ty: "String",
                index: 1,
            },
            Field {
                name: "config",
                ty: "BufferConfigDto",
                index: 2,
            },
        ],
        variants: &[],
    },
    Type {
        name: "GetBufferConfigOp",
        kind: "struct",
        fields: &[
            Field {
                name: "get_buffer_config",
                ty: "String",
                index: 0,
            },
            Field {
                name: "repo",
                ty: "String",
                index: 1,
            },
        ],
        variants: &[],
    },
    Type {
        name: "AlterBufferConfigOp",
        kind: "struct",
        fields: &[
            Field {
                name: "alter_buffer_config",
                ty: "String",
                index: 0,
            },
            Field {
                name: "repo",
                ty: "String",
                index: 1,
            },
            Field {
                name: "patch",
                ty: "BufferConfigPatch",
                index: 2,
            },
        ],
        variants: &[],
    },
    Type {
        name: "FkAction",
        kind: "enum",
        fields: &[],
        variants: &[
            Variant {
                name: "no_action",
                id: 0,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "restrict",
                id: 1,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "cascade",
                id: 2,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "set_null",
                id: 3,
                shape: "unit",
                fields: &[],
            },
        ],
    },
    Type {
        name: "Retention",
        kind: "struct",
        fields: &[
            Field {
                name: "max_age_secs",
                ty: "Option<u64>",
                index: 0,
            },
            Field {
                name: "max_count",
                ty: "Option<u64>",
                index: 1,
            },
            Field {
                name: "min_count",
                ty: "Option<u64>",
                index: 2,
            },
        ],
        variants: &[],
    },
    Type {
        name: "PurgeScope",
        kind: "enum",
        fields: &[],
        variants: &[
            Variant {
                name: "older_than",
                id: 0,
                shape: "struct",
                fields: &[Field {
                    name: "timestamp",
                    ty: "u64",
                    index: 0,
                }],
            },
            Variant {
                name: "older_than_age",
                id: 1,
                shape: "struct",
                fields: &[Field {
                    name: "age_secs",
                    ty: "u64",
                    index: 0,
                }],
            },
        ],
    },
    Type {
        name: "PurgeHistoryOp",
        kind: "struct",
        fields: &[
            Field {
                name: "purge_history",
                ty: "String",
                index: 0,
            },
            Field {
                name: "repo",
                ty: "String",
                index: 1,
            },
            Field {
                name: "scope",
                ty: "PurgeScope",
                index: 2,
            },
            Field {
                name: "hmac",
                ty: "Option<String>",
                index: 3,
            },
        ],
        variants: &[],
    },
    Type {
        name: "ChangesSinceOp",
        kind: "struct",
        fields: &[
            Field {
                name: "changes_since",
                ty: "u64",
                index: 0,
            },
            Field {
                name: "repo",
                ty: "String",
                index: 1,
            },
            Field {
                name: "limit",
                ty: "Option<u64>",
                index: 2,
            },
            Field {
                name: "incarnations",
                ty: "bool",
                index: 3,
            },
        ],
        variants: &[],
    },
    Type {
        name: "SetRetentionOp",
        kind: "struct",
        fields: &[
            Field {
                name: "set_retention",
                ty: "String",
                index: 0,
            },
            Field {
                name: "repo",
                ty: "String",
                index: 1,
            },
            Field {
                name: "retention",
                ty: "Retention",
                index: 2,
            },
            Field {
                name: "hmac",
                ty: "Option<String>",
                index: 3,
            },
        ],
        variants: &[],
    },
    Type {
        name: "NumDto",
        kind: "enum",
        fields: &[],
        variants: &[
            Variant {
                name: "Int",
                id: 0,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "i64",
                    index: 0,
                }],
            },
            Variant {
                name: "F64",
                id: 1,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "f64",
                    index: 0,
                }],
            },
        ],
    },
    Type {
        name: "FieldRuleDto",
        kind: "struct",
        fields: &[
            Field {
                name: "path",
                ty: "Vec<String>",
                index: 0,
            },
            Field {
                name: "type",
                ty: "String",
                index: 1,
            },
            Field {
                name: "constraints",
                ty: "ConstraintsDto",
                index: 2,
            },
            Field {
                name: "keyset_safe",
                ty: "bool",
                index: 3,
            },
        ],
        variants: &[],
    },
    Type {
        name: "ConstraintsDto",
        kind: "struct",
        fields: &[
            Field {
                name: "required",
                ty: "Option<bool>",
                index: 0,
            },
            Field {
                name: "nullable",
                ty: "Option<bool>",
                index: 1,
            },
            Field {
                name: "unsigned",
                ty: "Option<bool>",
                index: 2,
            },
            Field {
                name: "min",
                ty: "Option<NumDto>",
                index: 3,
            },
            Field {
                name: "max",
                ty: "Option<NumDto>",
                index: 4,
            },
            Field {
                name: "len",
                ty: "Option<u64>",
                index: 5,
            },
            Field {
                name: "max_len",
                ty: "Option<u64>",
                index: 6,
            },
            Field {
                name: "min_len",
                ty: "Option<u64>",
                index: 7,
            },
            Field {
                name: "one_of",
                ty: "Option<Vec<DVal>>",
                index: 8,
            },
            Field {
                name: "default",
                ty: "Option<FilterValue>",
                index: 9,
            },
            Field {
                name: "array_of",
                ty: "Option<String>",
                index: 10,
            },
            Field {
                name: "scalar",
                ty: "Option<String>",
                index: 11,
            },
            Field {
                name: "format",
                ty: "Option<String>",
                index: 12,
            },
            Field {
                name: "compare",
                ty: "Option<CompareDto>",
                index: 13,
            },
            Field {
                name: "foreign_key",
                ty: "Option<ForeignKeyDto>",
                index: 14,
            },
            Field {
                name: "unique",
                ty: "Option<bool>",
                index: 15,
            },
            Field {
                name: "auto_now",
                ty: "bool",
                index: 16,
            },
            Field {
                name: "auto_now_add",
                ty: "bool",
                index: 17,
            },
        ],
        variants: &[],
    },
    Type {
        name: "ForeignKeyDto",
        kind: "struct",
        fields: &[
            Field {
                name: "ref_table",
                ty: "String",
                index: 0,
            },
            Field {
                name: "ref_field",
                ty: "String",
                index: 1,
            },
            Field {
                name: "on_delete",
                ty: "FkAction",
                index: 2,
            },
            Field {
                name: "on_update",
                ty: "FkAction",
                index: 3,
            },
        ],
        variants: &[],
    },
    Type {
        name: "CompareDto",
        kind: "struct",
        fields: &[
            Field {
                name: "other",
                ty: "Vec<String>",
                index: 0,
            },
            Field {
                name: "op",
                ty: "String",
                index: 1,
            },
        ],
        variants: &[],
    },
    Type {
        name: "SetTableSchemaOp",
        kind: "struct",
        fields: &[
            Field {
                name: "set_table_schema",
                ty: "String",
                index: 0,
            },
            Field {
                name: "repo",
                ty: "String",
                index: 1,
            },
            Field {
                name: "schema",
                ty: "Vec<FieldRuleDto>",
                index: 2,
            },
            Field {
                name: "expected_version",
                ty: "Option<u64>",
                index: 3,
            },
        ],
        variants: &[],
    },
    Type {
        name: "AddSchemaRuleOp",
        kind: "struct",
        fields: &[
            Field {
                name: "add_schema_rule",
                ty: "String",
                index: 0,
            },
            Field {
                name: "repo",
                ty: "String",
                index: 1,
            },
            Field {
                name: "rule",
                ty: "FieldRuleDto",
                index: 2,
            },
        ],
        variants: &[],
    },
    Type {
        name: "RemoveSchemaRuleOp",
        kind: "struct",
        fields: &[
            Field {
                name: "remove_schema_rule",
                ty: "String",
                index: 0,
            },
            Field {
                name: "repo",
                ty: "String",
                index: 1,
            },
            Field {
                name: "path",
                ty: "IdPath",
                index: 2,
            },
        ],
        variants: &[],
    },
    Type {
        name: "GetTableSchemaOp",
        kind: "struct",
        fields: &[
            Field {
                name: "get_table_schema",
                ty: "String",
                index: 0,
            },
            Field {
                name: "repo",
                ty: "String",
                index: 1,
            },
        ],
        variants: &[],
    },
    Type {
        name: "CreateTableOp",
        kind: "struct",
        fields: &[
            Field {
                name: "create_table",
                ty: "String",
                index: 0,
            },
            Field {
                name: "repo",
                ty: "String",
                index: 1,
            },
            Field {
                name: "if_not_exists",
                ty: "bool",
                index: 2,
            },
            Field {
                name: "retention",
                ty: "Option<Retention>",
                index: 3,
            },
            Field {
                name: "schema",
                ty: "Option<Vec<FieldRuleDto>>",
                index: 4,
            },
        ],
        variants: &[],
    },
    Type {
        name: "DropTableOp",
        kind: "struct",
        fields: &[
            Field {
                name: "drop_table",
                ty: "String",
                index: 0,
            },
            Field {
                name: "repo",
                ty: "String",
                index: 1,
            },
            Field {
                name: "hmac",
                ty: "Option<String>",
                index: 2,
            },
            Field {
                name: "if_exists",
                ty: "bool",
                index: 3,
            },
            Field {
                name: "cascade",
                ty: "bool",
                index: 4,
            },
        ],
        variants: &[],
    },
    Type {
        name: "DescribeTableOp",
        kind: "struct",
        fields: &[
            Field {
                name: "describe_table",
                ty: "String",
                index: 0,
            },
            Field {
                name: "repo",
                ty: "String",
                index: 1,
            },
        ],
        variants: &[],
    },
    Type {
        name: "RenameTableOp",
        kind: "struct",
        fields: &[
            Field {
                name: "rename_table",
                ty: "String",
                index: 0,
            },
            Field {
                name: "to",
                ty: "String",
                index: 1,
            },
            Field {
                name: "repo",
                ty: "String",
                index: 2,
            },
        ],
        variants: &[],
    },
    Type {
        name: "CreateFunctionOp",
        kind: "struct",
        fields: &[
            Field {
                name: "create_function",
                ty: "String",
                index: 0,
            },
            Field {
                name: "source",
                ty: "Option<String>",
                index: 1,
            },
            Field {
                name: "wasm",
                ty: "Option<String>",
                index: 2,
            },
            Field {
                name: "replace",
                ty: "bool",
                index: 3,
            },
            Field {
                name: "visibility",
                ty: "Option<String>",
                index: 4,
            },
            Field {
                name: "security",
                ty: "Option<String>",
                index: 5,
            },
            Field {
                name: "secret_grants",
                ty: "Vec<String>",
                index: 6,
            },
            Field {
                name: "net_grants",
                ty: "Vec<String>",
                index: 7,
            },
            Field {
                name: "lang",
                ty: "Option<String>",
                index: 8,
            },
            Field {
                name: "optimize",
                ty: "Option<String>",
                index: 9,
            },
            Field {
                name: "hmac",
                ty: "Option<String>",
                index: 10,
            },
        ],
        variants: &[],
    },
    Type {
        name: "DropFunctionOp",
        kind: "struct",
        fields: &[
            Field {
                name: "drop_function",
                ty: "String",
                index: 0,
            },
            Field {
                name: "if_exists",
                ty: "bool",
                index: 1,
            },
            Field {
                name: "hmac",
                ty: "Option<String>",
                index: 2,
            },
        ],
        variants: &[],
    },
    Type {
        name: "RenameFunctionOp",
        kind: "struct",
        fields: &[
            Field {
                name: "rename_function",
                ty: "String",
                index: 0,
            },
            Field {
                name: "to",
                ty: "String",
                index: 1,
            },
        ],
        variants: &[],
    },
    Type {
        name: "DescribeFunctionOp",
        kind: "struct",
        fields: &[Field {
            name: "describe_function",
            ty: "String",
            index: 0,
        }],
        variants: &[],
    },
    Type {
        name: "ExportFunctionOp",
        kind: "struct",
        fields: &[Field {
            name: "export_function",
            ty: "String",
            index: 0,
        }],
        variants: &[],
    },
    Type {
        name: "CheckFunctionSpec",
        kind: "struct",
        fields: &[
            Field {
                name: "lang",
                ty: "Option<String>",
                index: 0,
            },
            Field {
                name: "wasm",
                ty: "Option<String>",
                index: 1,
            },
            Field {
                name: "source",
                ty: "Option<String>",
                index: 2,
            },
            Field {
                name: "optimize",
                ty: "Option<String>",
                index: 3,
            },
        ],
        variants: &[],
    },
    Type {
        name: "CheckFunctionOp",
        kind: "struct",
        fields: &[Field {
            name: "check_function",
            ty: "CheckFunctionSpec",
            index: 0,
        }],
        variants: &[],
    },
    Type {
        name: "AlterFunctionOp",
        kind: "struct",
        fields: &[
            Field {
                name: "alter_function",
                ty: "String",
                index: 0,
            },
            Field {
                name: "optimize",
                ty: "String",
                index: 1,
            },
        ],
        variants: &[],
    },
    Type {
        name: "CreateFunctionFolderOp",
        kind: "struct",
        fields: &[Field {
            name: "create_function_folder",
            ty: "Vec<String>",
            index: 0,
        }],
        variants: &[],
    },
    Type {
        name: "RenameFunctionFolderOp",
        kind: "struct",
        fields: &[
            Field {
                name: "rename_function_folder",
                ty: "Vec<String>",
                index: 0,
            },
            Field {
                name: "to",
                ty: "Vec<String>",
                index: 1,
            },
        ],
        variants: &[],
    },
    Type {
        name: "CreateIndexOp",
        kind: "struct",
        fields: &[
            Field {
                name: "create_index",
                ty: "String",
                index: 0,
            },
            Field {
                name: "table",
                ty: "String",
                index: 1,
            },
            Field {
                name: "fields",
                ty: "Vec<IdPath>",
                index: 2,
            },
            Field {
                name: "unique",
                ty: "bool",
                index: 3,
            },
            Field {
                name: "sorted",
                ty: "bool",
                index: 4,
            },
            Field {
                name: "repo",
                ty: "String",
                index: 5,
            },
            Field {
                name: "index_type",
                ty: "Option<String>",
                index: 6,
            },
            Field {
                name: "fts_tokenizer",
                ty: "Option<String>",
                index: 7,
            },
            Field {
                name: "fts_language",
                ty: "Option<String>",
                index: 8,
            },
            Field {
                name: "functional_op",
                ty: "Option<String>",
                index: 9,
            },
            Field {
                name: "functional_args",
                ty: "Option<Vec<QueryValue>>",
                index: 10,
            },
            Field {
                name: "vector_dim",
                ty: "Option<u32>",
                index: 11,
            },
            Field {
                name: "vector_metric",
                ty: "Option<String>",
                index: 12,
            },
            Field {
                name: "vector_quantization",
                ty: "Option<String>",
                index: 13,
            },
            Field {
                name: "include",
                ty: "Vec<IdPath>",
                index: 14,
            },
            Field {
                name: "if_not_exists",
                ty: "bool",
                index: 15,
            },
        ],
        variants: &[],
    },
    Type {
        name: "DropIndexOp",
        kind: "struct",
        fields: &[
            Field {
                name: "drop_index",
                ty: "String",
                index: 0,
            },
            Field {
                name: "table",
                ty: "String",
                index: 1,
            },
            Field {
                name: "repo",
                ty: "String",
                index: 2,
            },
            Field {
                name: "hmac",
                ty: "Option<String>",
                index: 3,
            },
            Field {
                name: "if_exists",
                ty: "bool",
                index: 4,
            },
            Field {
                name: "request_id",
                ty: "Option<RecordId>",
                index: 5,
            },
        ],
        variants: &[],
    },
    Type {
        name: "RenameIndexOp",
        kind: "struct",
        fields: &[
            Field {
                name: "rename_index",
                ty: "String",
                index: 0,
            },
            Field {
                name: "to",
                ty: "String",
                index: 1,
            },
            Field {
                name: "table",
                ty: "String",
                index: 2,
            },
            Field {
                name: "repo",
                ty: "String",
                index: 3,
            },
            Field {
                name: "if_exists",
                ty: "bool",
                index: 4,
            },
            Field {
                name: "request_id",
                ty: "Option<RecordId>",
                index: 5,
            },
        ],
        variants: &[],
    },
    Type {
        name: "InternerDumpOp",
        kind: "struct",
        fields: &[
            Field {
                name: "interner_dump",
                ty: "String",
                index: 0,
            },
            Field {
                name: "since",
                ty: "Option<u64>",
                index: 1,
            },
            Field {
                name: "incarnation",
                ty: "Option<[u8; 16]>",
                index: 2,
            },
        ],
        variants: &[],
    },
    Type {
        name: "InternerTouchOp",
        kind: "struct",
        fields: &[
            Field {
                name: "interner_touch",
                ty: "String",
                index: 0,
            },
            Field {
                name: "names",
                ty: "Vec<String>",
                index: 1,
            },
            Field {
                name: "incarnation",
                ty: "[u8; 16]",
                index: 2,
            },
        ],
        variants: &[],
    },
    Type {
        name: "ListOp",
        kind: "enum",
        fields: &[],
        variants: &[
            Variant {
                name: "databases",
                id: 0,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "repos",
                id: 1,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "tables",
                id: 2,
                shape: "struct",
                fields: &[Field {
                    name: "repo",
                    ty: "String",
                    index: 0,
                }],
            },
            Variant {
                name: "indexes",
                id: 3,
                shape: "struct",
                fields: &[
                    Field {
                        name: "table",
                        ty: "String",
                        index: 0,
                    },
                    Field {
                        name: "repo",
                        ty: "String",
                        index: 1,
                    },
                ],
            },
            Variant {
                name: "users",
                id: 4,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "functions",
                id: 5,
                shape: "struct",
                fields: &[Field {
                    name: "folder",
                    ty: "Option<String>",
                    index: 0,
                }],
            },
            Variant {
                name: "validators",
                id: 6,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "function_folders",
                id: 7,
                shape: "struct",
                fields: &[Field {
                    name: "parent",
                    ty: "Option<String>",
                    index: 0,
                }],
            },
        ],
    },
    Type {
        name: "StartBackupOp",
        kind: "struct",
        fields: &[
            Field {
                name: "start_backup",
                ty: "bool",
                index: 0,
            },
            Field {
                name: "to",
                ty: "String",
                index: 1,
            },
        ],
        variants: &[],
    },
    Type {
        name: "BackupStatusOp",
        kind: "struct",
        fields: &[Field {
            name: "backup_status",
            ty: "bool",
            index: 0,
        }],
        variants: &[],
    },
    Type {
        name: "CancelBackupOp",
        kind: "struct",
        fields: &[Field {
            name: "cancel_backup",
            ty: "bool",
            index: 0,
        }],
        variants: &[],
    },
    Type {
        name: "StartExportOp",
        kind: "struct",
        fields: &[
            Field {
                name: "start_export",
                ty: "bool",
                index: 0,
            },
            Field {
                name: "database",
                ty: "String",
                index: 1,
            },
            Field {
                name: "repo",
                ty: "Option<String>",
                index: 2,
            },
            Field {
                name: "table",
                ty: "Option<String>",
                index: 3,
            },
            Field {
                name: "schema_only",
                ty: "bool",
                index: 4,
            },
            Field {
                name: "include_artifacts",
                ty: "bool",
                index: 5,
            },
        ],
        variants: &[],
    },
    Type {
        name: "ExportStatusOp",
        kind: "struct",
        fields: &[Field {
            name: "export_status",
            ty: "bool",
            index: 0,
        }],
        variants: &[],
    },
    Type {
        name: "CancelExportOp",
        kind: "struct",
        fields: &[Field {
            name: "cancel_export",
            ty: "bool",
            index: 0,
        }],
        variants: &[],
    },
    Type {
        name: "ExportPhase",
        kind: "enum",
        fields: &[],
        variants: &[
            Variant {
                name: "waiting_for_gate",
                id: 0,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "exporting",
                id: 1,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "verifying",
                id: 2,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "done",
                id: 3,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "failed",
                id: 4,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "cancelled",
                id: 5,
                shape: "unit",
                fields: &[],
            },
        ],
    },
    Type {
        name: "ExportFailure",
        kind: "enum",
        fields: &[],
        variants: &[
            Variant {
                name: "timed_out",
                id: 0,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "unsupported_content",
                id: 1,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "io",
                id: 2,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "verification",
                id: 3,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "internal",
                id: 4,
                shape: "unit",
                fields: &[],
            },
        ],
    },
    Type {
        name: "ExportStartReceipt",
        kind: "struct",
        fields: &[Field {
            name: "export_id",
            ty: "String",
            index: 0,
        }],
        variants: &[],
    },
    Type {
        name: "ExportStatusReceipt",
        kind: "struct",
        fields: &[
            Field {
                name: "export_id",
                ty: "String",
                index: 0,
            },
            Field {
                name: "phase",
                ty: "ExportPhase",
                index: 1,
            },
            Field {
                name: "sections",
                ty: "u64",
                index: 2,
            },
            Field {
                name: "items",
                ty: "u64",
                index: 3,
            },
            Field {
                name: "bytes",
                ty: "u64",
                index: 4,
            },
            Field {
                name: "artifact_name",
                ty: "Option<String>",
                index: 5,
            },
            Field {
                name: "failure",
                ty: "Option<ExportFailure>",
                index: 6,
            },
        ],
        variants: &[],
    },
    Type {
        name: "ExportCancelReceipt",
        kind: "struct",
        fields: &[Field {
            name: "cancelled",
            ty: "bool",
            index: 0,
        }],
        variants: &[],
    },
    Type {
        name: "CreateValidatorOp",
        kind: "struct",
        fields: &[
            Field {
                name: "create_validator",
                ty: "String",
                index: 0,
            },
            Field {
                name: "source",
                ty: "Option<String>",
                index: 1,
            },
            Field {
                name: "wasm",
                ty: "Option<String>",
                index: 2,
            },
            Field {
                name: "replace",
                ty: "bool",
                index: 3,
            },
            Field {
                name: "hmac",
                ty: "Option<String>",
                index: 4,
            },
            Field {
                name: "lang",
                ty: "Option<String>",
                index: 5,
            },
        ],
        variants: &[],
    },
    Type {
        name: "DropValidatorOp",
        kind: "struct",
        fields: &[
            Field {
                name: "drop_validator",
                ty: "String",
                index: 0,
            },
            Field {
                name: "if_exists",
                ty: "bool",
                index: 1,
            },
            Field {
                name: "hmac",
                ty: "Option<String>",
                index: 2,
            },
        ],
        variants: &[],
    },
    Type {
        name: "RenameValidatorOp",
        kind: "struct",
        fields: &[
            Field {
                name: "rename_validator",
                ty: "String",
                index: 0,
            },
            Field {
                name: "to",
                ty: "String",
                index: 1,
            },
        ],
        variants: &[],
    },
    Type {
        name: "BindValidatorOp",
        kind: "struct",
        fields: &[
            Field {
                name: "bind_validator",
                ty: "String",
                index: 0,
            },
            Field {
                name: "db",
                ty: "String",
                index: 1,
            },
            Field {
                name: "repo",
                ty: "String",
                index: 2,
            },
            Field {
                name: "table",
                ty: "String",
                index: 3,
            },
            Field {
                name: "ops",
                ty: "Vec<crate::WriteOp>",
                index: 4,
            },
            Field {
                name: "priority",
                ty: "u16",
                index: 5,
            },
        ],
        variants: &[],
    },
    Type {
        name: "UnbindValidatorOp",
        kind: "struct",
        fields: &[
            Field {
                name: "unbind_validator",
                ty: "String",
                index: 0,
            },
            Field {
                name: "db",
                ty: "String",
                index: 1,
            },
            Field {
                name: "repo",
                ty: "String",
                index: 2,
            },
            Field {
                name: "table",
                ty: "String",
                index: 3,
            },
        ],
        variants: &[],
    },
    Type {
        name: "ListValidatorsOp",
        kind: "struct",
        fields: &[
            Field {
                name: "list_validators",
                ty: "String",
                index: 0,
            },
            Field {
                name: "db",
                ty: "String",
                index: 1,
            },
            Field {
                name: "repo",
                ty: "String",
                index: 2,
            },
        ],
        variants: &[],
    },
    Type {
        name: "ReplScope",
        kind: "struct",
        fields: &[
            Field {
                name: "db",
                ty: "String",
                index: 0,
            },
            Field {
                name: "repo",
                ty: "Option<String>",
                index: 1,
            },
            Field {
                name: "table",
                ty: "Option<String>",
                index: 2,
            },
        ],
        variants: &[],
    },
    Type {
        name: "ReplDirection",
        kind: "enum",
        fields: &[],
        variants: &[
            Variant {
                name: "pull",
                id: 0,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "push",
                id: 1,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "both",
                id: 2,
                shape: "unit",
                fields: &[],
            },
        ],
    },
    Type {
        name: "ReplMode",
        kind: "enum",
        fields: &[],
        variants: &[
            Variant {
                name: "read_only",
                id: 0,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "read_write",
                id: 1,
                shape: "unit",
                fields: &[],
            },
        ],
    },
    Type {
        name: "ReplStream",
        kind: "struct",
        fields: &[
            Field {
                name: "scope",
                ty: "ReplScope",
                index: 0,
            },
            Field {
                name: "direction",
                ty: "ReplDirection",
                index: 1,
            },
            Field {
                name: "mode",
                ty: "ReplMode",
                index: 2,
            },
        ],
        variants: &[],
    },
    Type {
        name: "CreateReplicationProfileOp",
        kind: "struct",
        fields: &[
            Field {
                name: "create_replication_profile",
                ty: "String",
                index: 0,
            },
            Field {
                name: "streams",
                ty: "Vec<ReplStream>",
                index: 1,
            },
        ],
        variants: &[],
    },
    Type {
        name: "DropReplicationProfileOp",
        kind: "struct",
        fields: &[
            Field {
                name: "drop_replication_profile",
                ty: "String",
                index: 0,
            },
            Field {
                name: "hmac",
                ty: "Option<String>",
                index: 1,
            },
        ],
        variants: &[],
    },
    Type {
        name: "CreatePublicationOp",
        kind: "struct",
        fields: &[
            Field {
                name: "create_publication",
                ty: "String",
                index: 0,
            },
            Field {
                name: "scopes",
                ty: "Vec<ReplScope>",
                index: 1,
            },
        ],
        variants: &[],
    },
    Type {
        name: "DropPublicationOp",
        kind: "struct",
        fields: &[
            Field {
                name: "drop_publication",
                ty: "String",
                index: 0,
            },
            Field {
                name: "hmac",
                ty: "Option<String>",
                index: 1,
            },
        ],
        variants: &[],
    },
    Type {
        name: "CreateSubscriptionOp",
        kind: "struct",
        fields: &[
            Field {
                name: "create_subscription",
                ty: "String",
                index: 0,
            },
            Field {
                name: "upstream",
                ty: "String",
                index: 1,
            },
            Field {
                name: "publication",
                ty: "String",
                index: 2,
            },
            Field {
                name: "profile",
                ty: "String",
                index: 3,
            },
            Field {
                name: "paused",
                ty: "bool",
                index: 4,
            },
        ],
        variants: &[],
    },
    Type {
        name: "DropSubscriptionOp",
        kind: "struct",
        fields: &[
            Field {
                name: "drop_subscription",
                ty: "String",
                index: 0,
            },
            Field {
                name: "hmac",
                ty: "Option<String>",
                index: 1,
            },
            Field {
                name: "confirm_quarantine",
                ty: "bool",
                index: 2,
            },
        ],
        variants: &[],
    },
    Type {
        name: "SubAction",
        kind: "enum",
        fields: &[],
        variants: &[
            Variant {
                name: "pause",
                id: 0,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "resume",
                id: 1,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "set_profile",
                id: 2,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "String",
                    index: 0,
                }],
            },
        ],
    },
    Type {
        name: "AlterSubscriptionOp",
        kind: "struct",
        fields: &[
            Field {
                name: "alter_subscription",
                ty: "String",
                index: 0,
            },
            Field {
                name: "action",
                ty: "SubAction",
                index: 1,
            },
        ],
        variants: &[],
    },
    Type {
        name: "ListPublicationsOp",
        kind: "struct",
        fields: &[Field {
            name: "list_publications",
            ty: "bool",
            index: 0,
        }],
        variants: &[],
    },
    Type {
        name: "ListSubscriptionsOp",
        kind: "struct",
        fields: &[Field {
            name: "list_subscriptions",
            ty: "bool",
            index: 0,
        }],
        variants: &[],
    },
    Type {
        name: "ReplicationStatusOp",
        kind: "struct",
        fields: &[Field {
            name: "replication_status",
            ty: "bool",
            index: 0,
        }],
        variants: &[],
    },
    Type {
        name: "ListJournalHoldsOp",
        kind: "struct",
        fields: &[Field {
            name: "list_journal_holds",
            ty: "String",
            index: 0,
        }],
        variants: &[],
    },
    Type {
        name: "CancelJournalHoldOp",
        kind: "struct",
        fields: &[
            Field {
                name: "cancel_journal_hold",
                ty: "String",
                index: 0,
            },
            Field {
                name: "repo",
                ty: "String",
                index: 1,
            },
        ],
        variants: &[],
    },
    Type {
        name: "SeedRepositoryStatus",
        kind: "struct",
        fields: &[
            Field {
                name: "installation_state",
                ty: "Option<String>",
                index: 0,
            },
            Field {
                name: "artifact_digest",
                ty: "Option<String>",
                index: 1,
            },
            Field {
                name: "source_db",
                ty: "Option<String>",
                index: 2,
            },
            Field {
                name: "source_repo",
                ty: "Option<String>",
                index: 3,
            },
            Field {
                name: "source_lineage_id",
                ty: "Option<[u8; 16]>",
                index: 4,
            },
            Field {
                name: "source_history_epoch",
                ty: "Option<u64>",
                index: 5,
            },
            Field {
                name: "seed_source_version",
                ty: "Option<u64>",
                index: 6,
            },
            Field {
                name: "upstream_bookmark",
                ty: "Option<u64>",
                index: 7,
            },
            Field {
                name: "next_pull_version",
                ty: "Option<u64>",
                index: 8,
            },
            Field {
                name: "local_baseline_version",
                ty: "Option<u64>",
                index: 9,
            },
            Field {
                name: "local_consistent_version",
                ty: "Option<u64>",
                index: 10,
            },
            Field {
                name: "schema_digest",
                ty: "Option<String>",
                index: 11,
            },
            Field {
                name: "certified_gap_first",
                ty: "Option<u64>",
                index: 12,
            },
            Field {
                name: "certified_gap_through",
                ty: "Option<u64>",
                index: 13,
            },
            Field {
                name: "subscription_state",
                ty: "Option<String>",
                index: 14,
            },
            Field {
                name: "last_terminal_reason",
                ty: "Option<String>",
                index: 15,
            },
        ],
        variants: &[],
    },
    Type {
        name: "SeedCatalogueLiveStatus",
        kind: "struct",
        fields: &[Field {
            name: "fields",
            ty: "QueryValue",
            index: 0,
        }],
        variants: &[],
    },
    Type {
        name: "SeedInstallationState",
        kind: "enum",
        fields: &[],
        variants: &[
            Variant {
                name: "ordinary",
                id: 0,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "installing",
                id: 1,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "complete",
                id: 2,
                shape: "unit",
                fields: &[],
            },
        ],
    },
    Type {
        name: "SeedLineageIdentity",
        kind: "struct",
        fields: &[
            Field {
                name: "lineage_id",
                ty: "[u8; 16]",
                index: 0,
            },
            Field {
                name: "history_epoch",
                ty: "u64",
                index: 1,
            },
        ],
        variants: &[],
    },
    Type {
        name: "SeedRepositoryLiveStatus",
        kind: "struct",
        fields: &[
            Field {
                name: "db",
                ty: "String",
                index: 0,
            },
            Field {
                name: "repo",
                ty: "String",
                index: 1,
            },
            Field {
                name: "name",
                ty: "String",
                index: 2,
            },
            Field {
                name: "state",
                ty: "String",
                index: 3,
            },
            Field {
                name: "subscription_state",
                ty: "String",
                index: 4,
            },
            Field {
                name: "status_message",
                ty: "Option<String>",
                index: 5,
            },
            Field {
                name: "last_terminal_reason",
                ty: "Option<String>",
                index: 6,
            },
            Field {
                name: "recorded_identity",
                ty: "Option<SeedLineageIdentity>",
                index: 7,
            },
            Field {
                name: "observed_identity",
                ty: "Option<SeedLineageIdentity>",
                index: 8,
            },
            Field {
                name: "upstream_bookmark",
                ty: "Option<u64>",
                index: 9,
            },
            Field {
                name: "next_pull_version",
                ty: "Option<u64>",
                index: 10,
            },
            Field {
                name: "local_consistent_version",
                ty: "Option<u64>",
                index: 11,
            },
            Field {
                name: "certified_gap_first",
                ty: "Option<u64>",
                index: 12,
            },
            Field {
                name: "certified_gap_through",
                ty: "Option<u64>",
                index: 13,
            },
            Field {
                name: "artifact_digest",
                ty: "Option<String>",
                index: 14,
            },
            Field {
                name: "source_db",
                ty: "Option<String>",
                index: 15,
            },
            Field {
                name: "source_repo",
                ty: "Option<String>",
                index: 16,
            },
            Field {
                name: "source_lineage_id",
                ty: "Option<[u8; 16]>",
                index: 17,
            },
            Field {
                name: "source_history_epoch",
                ty: "Option<u64>",
                index: 18,
            },
            Field {
                name: "seed_source_version",
                ty: "Option<u64>",
                index: 19,
            },
            Field {
                name: "local_baseline_version",
                ty: "Option<u64>",
                index: 20,
            },
            Field {
                name: "schema_digest",
                ty: "Option<String>",
                index: 21,
            },
            Field {
                name: "installation_state",
                ty: "SeedInstallationState",
                index: 22,
            },
        ],
        variants: &[],
    },
    Type {
        name: "SeedStatusRow",
        kind: "enum",
        fields: &[],
        variants: &[
            Variant {
                name: "Repository",
                id: 0,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "SeedRepositoryLiveStatus",
                    index: 0,
                }],
            },
            Variant {
                name: "Catalogue",
                id: 1,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "SeedCatalogueLiveStatus",
                    index: 0,
                }],
            },
        ],
    },
    Type {
        name: "SeedSubscriptionLiveStatus",
        kind: "struct",
        fields: &[Field {
            name: "subscriptions",
            ty: "Vec<SeedStatusRow>",
            index: 0,
        }],
        variants: &[],
    },
    Type {
        name: "ChangesSinceResponse",
        kind: "struct",
        fields: &[
            Field {
                name: "changes_since",
                ty: "u64",
                index: 0,
            },
            Field {
                name: "events",
                ty: "Vec<ChangesSinceEvent>",
                index: 1,
            },
            Field {
                name: "gap_at",
                ty: "Option<u64>",
                index: 2,
            },
            Field {
                name: "visible_through",
                ty: "Option<u64>",
                index: 3,
            },
        ],
        variants: &[],
    },
    Type {
        name: "ReplicatedEvent",
        kind: "struct",
        fields: &[
            Field {
                name: "repo",
                ty: "String",
                index: 0,
            },
            Field {
                name: "commit_version",
                ty: "u64",
                index: 1,
            },
            Field {
                name: "tx_id",
                ty: "u64",
                index: 2,
            },
            Field {
                name: "actor",
                ty: "Actor",
                index: 3,
            },
            Field {
                name: "timestamp_ns",
                ty: "u64",
                index: 4,
            },
            Field {
                name: "changes",
                ty: "Vec<ReplicatedRecordChange>",
                index: 5,
            },
            Field {
                name: "field_bindings",
                ty: "Vec<(u64, String)>",
                index: 6,
            },
            Field {
                name: "dictionary",
                ty: "Option<[u8; 16]>",
                index: 7,
            },
        ],
        variants: &[],
    },
    Type {
        name: "ReplicatedRecordChange",
        kind: "struct",
        fields: &[
            Field {
                name: "table",
                ty: "String",
                index: 0,
            },
            Field {
                name: "key",
                ty: "Vec<u8>",
                index: 1,
            },
            Field {
                name: "op",
                ty: "ReplicatedChangeOp",
                index: 2,
            },
            Field {
                name: "value",
                ty: "Option<Vec<u8>>",
                index: 3,
            },
            Field {
                name: "incarnation",
                ty: "Option<[u8; 16]>",
                index: 4,
            },
        ],
        variants: &[],
    },
    Type {
        name: "ReplicatedChangeOp",
        kind: "enum",
        fields: &[],
        variants: &[
            Variant {
                name: "Put",
                id: 0,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "Delete",
                id: 1,
                shape: "unit",
                fields: &[],
            },
        ],
    },
    Type {
        name: "ChangesSinceEvent",
        kind: "struct",
        fields: &[
            Field {
                name: "repo",
                ty: "String",
                index: 0,
            },
            Field {
                name: "commit_version",
                ty: "u64",
                index: 1,
            },
            Field {
                name: "tx_id",
                ty: "u64",
                index: 2,
            },
            Field {
                name: "actor",
                ty: "Actor",
                index: 3,
            },
            Field {
                name: "timestamp_ns",
                ty: "u64",
                index: 4,
            },
            Field {
                name: "changes",
                ty: "Vec<ChangesSinceRecordChange>",
                index: 5,
            },
        ],
        variants: &[],
    },
    Type {
        name: "ChangesSinceRecordChange",
        kind: "struct",
        fields: &[
            Field {
                name: "table",
                ty: "String",
                index: 0,
            },
            Field {
                name: "key",
                ty: "Vec<u8>",
                index: 1,
            },
            Field {
                name: "op",
                ty: "ChangeOpKind",
                index: 2,
            },
            Field {
                name: "value",
                ty: "Option<Vec<u8>>",
                index: 3,
            },
            Field {
                name: "incarnation",
                ty: "Option<[u8; 16]>",
                index: 4,
            },
        ],
        variants: &[],
    },
    Type {
        name: "ChangeOpKind",
        kind: "enum",
        fields: &[],
        variants: &[
            Variant {
                name: "Put",
                id: 0,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "Delete",
                id: 1,
                shape: "unit",
                fields: &[],
            },
        ],
    },
    Type {
        name: "SchemaMigrationAdminOp",
        kind: "enum",
        fields: &[],
        variants: &[
            Variant {
                name: "application_schema_status",
                id: 0,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "SchemaMigrationStatusRequest",
                    index: 0,
                }],
            },
            Variant {
                name: "application_schema_plan",
                id: 1,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "SchemaMigrationPlanRequest",
                    index: 0,
                }],
            },
            Variant {
                name: "apply_application_schema_migration",
                id: 2,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "SchemaMigrationApplyRequest",
                    index: 0,
                }],
            },
        ],
    },
    Type {
        name: "SchemaMigrationApplyRequest",
        kind: "struct",
        fields: &[
            Field {
                name: "protocol_version",
                ty: "u16",
                index: 0,
            },
            Field {
                name: "target",
                ty: "SchemaMigrationTarget",
                index: 1,
            },
            Field {
                name: "expected_predecessor",
                ty: "SchemaMigrationPredecessor",
                index: 2,
            },
            Field {
                name: "expected_fence_generation",
                ty: "u64",
                index: 3,
            },
            Field {
                name: "migration",
                ty: "SchemaMigrationSubmission",
                index: 4,
            },
        ],
        variants: &[],
    },
    Type {
        name: "SchemaMigrationApplyResult",
        kind: "struct",
        fields: &[
            Field {
                name: "protocol_version",
                ty: "u16",
                index: 0,
            },
            Field {
                name: "migration_id",
                ty: "String",
                index: 1,
            },
            Field {
                name: "ordinal",
                ty: "u64",
                index: 2,
            },
            Field {
                name: "checksum",
                ty: "[u8; 32]",
                index: 3,
            },
            Field {
                name: "status",
                ty: "String",
                index: 4,
            },
            Field {
                name: "applied_at_unix_micros",
                ty: "Option<u64>",
                index: 5,
            },
            Field {
                name: "fence_generation",
                ty: "Option<u64>",
                index: 6,
            },
            Field {
                name: "error",
                ty: "Option<super::SchemaMigrationErrorCode>",
                index: 7,
            },
        ],
        variants: &[],
    },
    Type {
        name: "SchemaMigrationErrorCode",
        kind: "enum",
        fields: &[],
        variants: &[
            Variant {
                name: "schema_migration_in_progress",
                id: 0,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "schema_migration_in_doubt",
                id: 1,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "schema_migration_checksum_mismatch",
                id: 2,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "schema_migration_gap",
                id: 3,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "schema_migration_predecessor_mismatch",
                id: 4,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "schema_migration_follower_read_only",
                id: 5,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "schema_migration_durability_unavailable",
                id: 6,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "schema_migration_postcondition_failed",
                id: 7,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "schema_migration_identity_mismatch",
                id: 8,
                shape: "unit",
                fields: &[],
            },
        ],
    },
    Type {
        name: "SchemaMigrationWarning",
        kind: "enum",
        fields: &[],
        variants: &[
            Variant {
                name: "server_global_registration_blast_radius",
                id: 0,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "maintenance_fence_required",
                id: 1,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "recovery_requires_postcondition",
                id: 2,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "dependency_list_must_be_reviewed",
                id: 3,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "data_dml_not_admitted",
                id: 4,
                shape: "unit",
                fields: &[],
            },
        ],
    },
    Type {
        name: "SchemaMigrationPlanRequest",
        kind: "struct",
        fields: &[
            Field {
                name: "protocol_version",
                ty: "u16",
                index: 0,
            },
            Field {
                name: "target",
                ty: "SchemaMigrationTarget",
                index: 1,
            },
            Field {
                name: "expected_predecessor",
                ty: "SchemaMigrationPredecessor",
                index: 2,
            },
            Field {
                name: "migrations",
                ty: "Vec<SchemaMigrationSubmission>",
                index: 3,
            },
        ],
        variants: &[],
    },
    Type {
        name: "SchemaMigrationPlannedOperation",
        kind: "struct",
        fields: &[
            Field {
                name: "operation_index",
                ty: "u32",
                index: 0,
            },
            Field {
                name: "operation_kind",
                ty: "SchemaMigrationOperationKind",
                index: 1,
            },
            Field {
                name: "target",
                ty: "String",
                index: 2,
            },
            Field {
                name: "work_bound",
                ty: "Option<u64>",
                index: 3,
            },
            Field {
                name: "dependent_functions",
                ty: "Vec<String>",
                index: 4,
            },
            Field {
                name: "affected_database_registrations",
                ty: "Vec<String>",
                index: 5,
            },
        ],
        variants: &[],
    },
    Type {
        name: "SchemaMigrationPlanResult",
        kind: "struct",
        fields: &[
            Field {
                name: "protocol_version",
                ty: "u16",
                index: 0,
            },
            Field {
                name: "migration",
                ty: "SchemaMigrationMetadata",
                index: 1,
            },
            Field {
                name: "checksum",
                ty: "[u8; 32]",
                index: 2,
            },
            Field {
                name: "predecessor",
                ty: "SchemaMigrationPredecessor",
                index: 3,
            },
            Field {
                name: "operations",
                ty: "Vec<SchemaMigrationPlannedOperation>",
                index: 4,
            },
            Field {
                name: "total_work_bound",
                ty: "Option<u64>",
                index: 5,
            },
            Field {
                name: "warnings",
                ty: "Vec<SchemaMigrationWarning>",
                index: 6,
            },
            Field {
                name: "recovery_summary",
                ty: "Option<Vec<SchemaMigrationRecoveryAdvice>>",
                index: 7,
            },
            Field {
                name: "requires_server_wide_fence",
                ty: "Option<bool>",
                index: 8,
            },
        ],
        variants: &[],
    },
    Type {
        name: "SchemaMigrationTarget",
        kind: "struct",
        fields: &[Field {
            name: "database_identity",
            ty: "RecordId",
            index: 0,
        }],
        variants: &[],
    },
    Type {
        name: "SchemaMigrationPredecessor",
        kind: "struct",
        fields: &[
            Field {
                name: "migration_id",
                ty: "Option<String>",
                index: 0,
            },
            Field {
                name: "ordinal",
                ty: "u64",
                index: 1,
            },
            Field {
                name: "checksum",
                ty: "[u8; 32]",
                index: 2,
            },
        ],
        variants: &[],
    },
    Type {
        name: "SchemaMigrationSubmission",
        kind: "struct",
        fields: &[
            Field {
                name: "metadata",
                ty: "SchemaMigrationMetadata",
                index: 0,
            },
            Field {
                name: "function_dependencies",
                ty: "Vec<SchemaMigrationFunctionDependencies>",
                index: 1,
            },
            Field {
                name: "operations",
                ty: "Vec<crate::admin::types::schema_migration::SchemaMigrationOp>",
                index: 2,
            },
            Field {
                name: "checksum",
                ty: "[u8; 32]",
                index: 3,
            },
        ],
        variants: &[],
    },
    Type {
        name: "SchemaMigrationChecksumValidation",
        kind: "enum",
        fields: &[],
        variants: &[
            Variant {
                name: "valid",
                id: 0,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "missing_body",
                id: 1,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "mismatch",
                id: 2,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "unknown_version",
                id: 3,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "not_checked",
                id: 4,
                shape: "unit",
                fields: &[],
            },
        ],
    },
    Type {
        name: "SchemaMigrationInFlight",
        kind: "struct",
        fields: &[
            Field {
                name: "migration_id",
                ty: "String",
                index: 0,
            },
            Field {
                name: "ordinal",
                ty: "u64",
                index: 1,
            },
            Field {
                name: "operation_index",
                ty: "Option<u32>",
                index: 2,
            },
            Field {
                name: "fence_generation",
                ty: "u64",
                index: 3,
            },
            Field {
                name: "status",
                ty: "String",
                index: 4,
            },
            Field {
                name: "in_doubt_reason",
                ty: "Option<WireFault>",
                index: 5,
            },
        ],
        variants: &[],
    },
    Type {
        name: "SchemaMigrationStatusRequest",
        kind: "struct",
        fields: &[
            Field {
                name: "protocol_version",
                ty: "u16",
                index: 0,
            },
            Field {
                name: "target",
                ty: "SchemaMigrationTarget",
                index: 1,
            },
        ],
        variants: &[],
    },
    Type {
        name: "SchemaMigrationAppliedEntry",
        kind: "struct",
        fields: &[
            Field {
                name: "id",
                ty: "String",
                index: 0,
            },
            Field {
                name: "ordinal",
                ty: "u64",
                index: 1,
            },
            Field {
                name: "checksum",
                ty: "[u8; 32]",
                index: 2,
            },
        ],
        variants: &[],
    },
    Type {
        name: "SchemaMigrationStatusResult",
        kind: "struct",
        fields: &[
            Field {
                name: "protocol_version",
                ty: "u16",
                index: 0,
            },
            Field {
                name: "target",
                ty: "SchemaMigrationTarget",
                index: 1,
            },
            Field {
                name: "last_applied_id",
                ty: "Option<String>",
                index: 2,
            },
            Field {
                name: "last_applied_ordinal",
                ty: "u64",
                index: 3,
            },
            Field {
                name: "last_applied_checksum",
                ty: "Option<[u8; 32]>",
                index: 4,
            },
            Field {
                name: "checksum_validation",
                ty: "SchemaMigrationChecksumValidation",
                index: 5,
            },
            Field {
                name: "in_flight",
                ty: "Option<SchemaMigrationInFlight>",
                index: 6,
            },
            Field {
                name: "error",
                ty: "Option<super::SchemaMigrationErrorCode>",
                index: 7,
            },
            Field {
                name: "fence_generation",
                ty: "u64",
                index: 8,
            },
            Field {
                name: "applied",
                ty: "Vec<SchemaMigrationAppliedEntry>",
                index: 9,
            },
        ],
        variants: &[],
    },
    Type {
        name: "SchemaMigrationMetadata",
        kind: "struct",
        fields: &[
            Field {
                name: "id",
                ty: "String",
                index: 0,
            },
            Field {
                name: "ordinal",
                ty: "u64",
                index: 1,
            },
            Field {
                name: "display_name",
                ty: "String",
                index: 2,
            },
            Field {
                name: "canonical_version",
                ty: "u16",
                index: 3,
            },
        ],
        variants: &[],
    },
    Type {
        name: "SchemaMigrationBody",
        kind: "struct",
        fields: &[
            Field {
                name: "metadata",
                ty: "SchemaMigrationMetadata",
                index: 0,
            },
            Field {
                name: "function_dependencies",
                ty: "Vec<SchemaMigrationFunctionDependencies>",
                index: 1,
            },
            Field {
                name: "operations",
                ty: "Vec<SchemaMigrationOp>",
                index: 2,
            },
        ],
        variants: &[],
    },
    Type {
        name: "SchemaMigrationFunctionDependencies",
        kind: "struct",
        fields: &[
            Field {
                name: "function",
                ty: "String",
                index: 0,
            },
            Field {
                name: "depends_on",
                ty: "Vec<String>",
                index: 1,
            },
        ],
        variants: &[],
    },
    Type {
        name: "SchemaMigrationOp",
        kind: "enum",
        fields: &[],
        variants: &[
            Variant {
                name: "create_table",
                id: 0,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "Box<crate::admin::types::table_ops::CreateTableOp>",
                    index: 0,
                }],
            },
            Variant {
                name: "drop_table",
                id: 1,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "Box<crate::admin::types::table_ops::DropTableOp>",
                    index: 0,
                }],
            },
            Variant {
                name: "rename_table",
                id: 2,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "Box<crate::admin::types::table_ops::RenameTableOp>",
                    index: 0,
                }],
            },
            Variant {
                name: "create_index",
                id: 3,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "Box<crate::admin::types::index_ops::CreateIndexOp>",
                    index: 0,
                }],
            },
            Variant {
                name: "drop_index",
                id: 4,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "Box<crate::admin::types::index_ops::DropIndexOp>",
                    index: 0,
                }],
            },
            Variant {
                name: "rename_index",
                id: 5,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "Box<crate::admin::types::index_ops::RenameIndexOp>",
                    index: 0,
                }],
            },
            Variant {
                name: "set_table_schema",
                id: 6,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "Box<crate::admin::types::schema_ops::SetTableSchemaOp>",
                    index: 0,
                }],
            },
            Variant {
                name: "add_schema_rule",
                id: 7,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "Box<crate::admin::types::schema_ops::AddSchemaRuleOp>",
                    index: 0,
                }],
            },
            Variant {
                name: "remove_schema_rule",
                id: 8,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "Box<crate::admin::types::schema_ops::RemoveSchemaRuleOp>",
                    index: 0,
                }],
            },
            Variant {
                name: "create_function",
                id: 9,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "Box<crate::admin::types::function_ops::CreateFunctionOp>",
                    index: 0,
                }],
            },
            Variant {
                name: "drop_function",
                id: 10,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "Box<crate::admin::types::function_ops::DropFunctionOp>",
                    index: 0,
                }],
            },
            Variant {
                name: "rename_function",
                id: 11,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "Box<crate::admin::types::function_ops::RenameFunctionOp>",
                    index: 0,
                }],
            },
            Variant {
                name: "check_function",
                id: 12,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "Box<crate::admin::types::function_ops::CheckFunctionOp>",
                    index: 0,
                }],
            },
            Variant {
                name: "alter_function",
                id: 13,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "Box<crate::admin::types::function_ops::AlterFunctionOp>",
                    index: 0,
                }],
            },
            Variant {
                name: "create_validator",
                id: 14,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "Box<crate::admin::types::validator_ops::CreateValidatorOp>",
                    index: 0,
                }],
            },
            Variant {
                name: "drop_validator",
                id: 15,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "Box<crate::admin::types::validator_ops::DropValidatorOp>",
                    index: 0,
                }],
            },
            Variant {
                name: "rename_validator",
                id: 16,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "Box<crate::admin::types::validator_ops::RenameValidatorOp>",
                    index: 0,
                }],
            },
            Variant {
                name: "bind_validator",
                id: 17,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "Box<crate::admin::types::validator_ops::BindValidatorOp>",
                    index: 0,
                }],
            },
            Variant {
                name: "unbind_validator",
                id: 18,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "Box<crate::admin::types::validator_ops::UnbindValidatorOp>",
                    index: 0,
                }],
            },
        ],
    },
    Type {
        name: "CreateUserOp",
        kind: "struct",
        fields: &[
            Field {
                name: "create_user",
                ty: "String",
                index: 0,
            },
            Field {
                name: "password",
                ty: "SecretString",
                index: 1,
            },
            Field {
                name: "roles",
                ty: "Vec<String>",
                index: 2,
            },
            Field {
                name: "database",
                ty: "Option<String>",
                index: 3,
            },
            Field {
                name: "hmac",
                ty: "Option<String>",
                index: 4,
            },
        ],
        variants: &[],
    },
    Type {
        name: "DropUserOp",
        kind: "struct",
        fields: &[
            Field {
                name: "drop_user",
                ty: "String",
                index: 0,
            },
            Field {
                name: "hmac",
                ty: "Option<String>",
                index: 1,
            },
            Field {
                name: "if_exists",
                ty: "bool",
                index: 2,
            },
        ],
        variants: &[],
    },
    Type {
        name: "GrantRoleOp",
        kind: "struct",
        fields: &[
            Field {
                name: "grant_role",
                ty: "String",
                index: 0,
            },
            Field {
                name: "user",
                ty: "String",
                index: 1,
            },
            Field {
                name: "hmac",
                ty: "Option<String>",
                index: 2,
            },
        ],
        variants: &[],
    },
    Type {
        name: "RevokeRoleOp",
        kind: "struct",
        fields: &[
            Field {
                name: "revoke_role",
                ty: "String",
                index: 0,
            },
            Field {
                name: "user",
                ty: "String",
                index: 1,
            },
            Field {
                name: "hmac",
                ty: "Option<String>",
                index: 2,
            },
        ],
        variants: &[],
    },
    Type {
        name: "WriteOp",
        kind: "enum",
        fields: &[],
        variants: &[
            Variant {
                name: "insert",
                id: 0,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "update",
                id: 1,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "upsert",
                id: 2,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "delete",
                id: 3,
                shape: "unit",
                fields: &[],
            },
        ],
    },
    Type {
        name: "RecordId",
        kind: "newtype",
        fields: &[Field {
            name: "0",
            ty: "[u8; 16]",
            index: 0,
        }],
        variants: &[],
    },
    Type {
        name: "SecretString",
        kind: "newtype",
        fields: &[Field {
            name: "inner",
            ty: "String",
            index: 0,
        }],
        variants: &[],
    },
    Type {
        name: "QueryValue",
        kind: "enum",
        fields: &[],
        variants: &[
            Variant {
                name: "Null",
                id: 0,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "Bool",
                id: 1,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "bool",
                    index: 0,
                }],
            },
            Variant {
                name: "Int",
                id: 2,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "i64",
                    index: 0,
                }],
            },
            Variant {
                name: "F64",
                id: 3,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "f64",
                    index: 0,
                }],
            },
            Variant {
                name: "Dec",
                id: 4,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "Decimal",
                    index: 0,
                }],
            },
            Variant {
                name: "Big",
                id: 5,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "BigInt",
                    index: 0,
                }],
            },
            Variant {
                name: "Str",
                id: 6,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "String",
                    index: 0,
                }],
            },
            Variant {
                name: "Bin",
                id: 7,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "Vec<u8>",
                    index: 0,
                }],
            },
            Variant {
                name: "List",
                id: 8,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "Vec<Value<Key>>",
                    index: 0,
                }],
            },
            Variant {
                name: "Set",
                id: 9,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "TSet<Value<Key>>",
                    index: 0,
                }],
            },
            Variant {
                name: "Map",
                id: 10,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "TMap<Key, Value<Key>>",
                    index: 0,
                }],
            },
        ],
    },
    Type {
        name: "TMap",
        kind: "map",
        fields: &[],
        variants: &[],
    },
    Type {
        name: "TSet",
        kind: "map",
        fields: &[],
        variants: &[],
    },
    Type {
        name: "ByteBuf",
        kind: "struct",
        fields: &[Field {
            name: "bytes",
            ty: "Vec<u8>",
            index: 0,
        }],
        variants: &[],
    },
    Type {
        name: "Actor",
        kind: "enum",
        fields: &[],
        variants: &[
            Variant {
                name: "System",
                id: 0,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "Admin",
                id: 1,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "u64",
                    index: 0,
                }],
            },
            Variant {
                name: "User",
                id: 2,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "u64",
                    index: 0,
                }],
            },
        ],
    },
    Type {
        name: "FieldRuleWire",
        kind: "struct",
        fields: &[
            Field {
                name: "path",
                ty: "Vec<String>",
                index: 0,
            },
            Field {
                name: "type",
                ty: "String",
                index: 1,
            },
            Field {
                name: "keyset_safe",
                ty: "bool",
                index: 2,
            },
            Field {
                name: "required",
                ty: "Option<bool>",
                index: 3,
            },
            Field {
                name: "nullable",
                ty: "Option<bool>",
                index: 4,
            },
            Field {
                name: "unsigned",
                ty: "Option<bool>",
                index: 5,
            },
            Field {
                name: "min",
                ty: "Option<NumDto>",
                index: 6,
            },
            Field {
                name: "max",
                ty: "Option<NumDto>",
                index: 7,
            },
            Field {
                name: "len",
                ty: "Option<u64>",
                index: 8,
            },
            Field {
                name: "max_len",
                ty: "Option<u64>",
                index: 9,
            },
            Field {
                name: "min_len",
                ty: "Option<u64>",
                index: 10,
            },
            Field {
                name: "one_of",
                ty: "Option<Vec<QueryValue>>",
                index: 11,
            },
            Field {
                name: "default",
                ty: "Option<FilterValue>",
                index: 12,
            },
            Field {
                name: "array_of",
                ty: "Option<String>",
                index: 13,
            },
            Field {
                name: "scalar",
                ty: "Option<String>",
                index: 14,
            },
            Field {
                name: "format",
                ty: "Option<String>",
                index: 15,
            },
            Field {
                name: "compare",
                ty: "Option<CompareDto>",
                index: 16,
            },
            Field {
                name: "foreign_key",
                ty: "Option<ForeignKeyDto>",
                index: 17,
            },
            Field {
                name: "unique",
                ty: "Option<bool>",
                index: 18,
            },
            Field {
                name: "auto_now",
                ty: "bool",
                index: 19,
            },
            Field {
                name: "auto_now_add",
                ty: "bool",
                index: 20,
            },
        ],
        variants: &[],
    },
    Type {
        name: "serde_bytes::ByteArray<16>",
        kind: "newtype",
        fields: &[Field {
            name: "bin(16)",
            ty: "[u8; 16]",
            index: 0,
        }],
        variants: &[],
    },
    Type {
        name: "PushKind",
        kind: "enum",
        fields: &[],
        variants: &[
            Variant {
                name: "Event",
                id: 0,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "Gap",
                id: 1,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "SlowConsumer",
                id: 2,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "Ready",
                id: 3,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "Closed",
                id: 4,
                shape: "unit",
                fields: &[],
            },
        ],
    },
    Type {
        name: "ReactiveError",
        kind: "struct",
        fields: &[Field {
            name: "error",
            ty: "crate::wire::WireFault",
            index: 0,
        }],
        variants: &[],
    },
    Type {
        name: "SubscriptionData",
        kind: "enum",
        fields: &[],
        variants: &[
            Variant {
                name: "Records",
                id: 0,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "SubscriptionRecord",
                    index: 0,
                }],
            },
            Variant {
                name: "Keys",
                id: 1,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "SubscriptionKeyRecord",
                    index: 0,
                }],
            },
            Variant {
                name: "ReactiveSuccess",
                id: 2,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "Box<BatchResponse>",
                    index: 0,
                }],
            },
            Variant {
                name: "ReactiveError",
                id: 3,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "ReactiveError",
                    index: 0,
                }],
            },
        ],
    },
    Type {
        name: "SubscriptionDataOp",
        kind: "enum",
        fields: &[],
        variants: &[
            Variant {
                name: "Put",
                id: 0,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "Delete",
                id: 1,
                shape: "unit",
                fields: &[],
            },
        ],
    },
    Type {
        name: "SubscriptionKeyRecord",
        kind: "struct",
        fields: &[
            Field {
                name: "table",
                ty: "String",
                index: 0,
            },
            Field {
                name: "op",
                ty: "SubscriptionDataOp",
                index: 1,
            },
            Field {
                name: "key",
                ty: "Value<String>",
                index: 2,
            },
            Field {
                name: "commit_version",
                ty: "u64",
                index: 3,
            },
            Field {
                name: "source_ordinal",
                ty: "u64",
                index: 4,
            },
            Field {
                name: "incarnation",
                ty: "Option<[u8; 16]>",
                index: 5,
            },
        ],
        variants: &[],
    },
    Type {
        name: "SubscriptionPush",
        kind: "struct",
        fields: &[
            Field {
                name: "kind",
                ty: "PushKind",
                index: 0,
            },
            Field {
                name: "sub",
                ty: "u64",
                index: 1,
            },
            Field {
                name: "seq",
                ty: "u64",
                index: 2,
            },
            Field {
                name: "data",
                ty: "Option<Vec<u8>>",
                index: 3,
            },
            Field {
                name: "gap_at",
                ty: "Option<u64>",
                index: 4,
            },
        ],
        variants: &[],
    },
    Type {
        name: "SubscriptionRecord",
        kind: "struct",
        fields: &[
            Field {
                name: "table",
                ty: "String",
                index: 0,
            },
            Field {
                name: "op",
                ty: "SubscriptionDataOp",
                index: 1,
            },
            Field {
                name: "key",
                ty: "Value<String>",
                index: 2,
            },
            Field {
                name: "value",
                ty: "Option<Value<String>>",
                index: 3,
            },
            Field {
                name: "commit_version",
                ty: "u64",
                index: 4,
            },
            Field {
                name: "source_ordinal",
                ty: "u64",
                index: 5,
            },
            Field {
                name: "incarnation",
                ty: "Option<[u8; 16]>",
                index: 6,
            },
        ],
        variants: &[],
    },
    Type {
        name: "SubscriptionResultValue",
        kind: "enum",
        fields: &[],
        variants: &[
            Variant {
                name: "Subscribe",
                id: 9,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "SubscribeGrant",
                    index: 0,
                }],
            },
            Variant {
                name: "Unsubscribe",
                id: 10,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "UnsubscribeGrant",
                    index: 0,
                }],
            },
        ],
    },
    Type {
        name: "SubscribeGrant",
        kind: "struct",
        fields: &[
            Field {
                name: "subscription_grant",
                ty: "bool",
                index: 0,
            },
            Field {
                name: "sources_count",
                ty: "u64",
                index: 1,
            },
            Field {
                name: "sub",
                ty: "Option<u64>",
                index: 2,
            },
            Field {
                name: "error",
                ty: "Option<String>",
                index: 3,
            },
        ],
        variants: &[],
    },
    Type {
        name: "UnsubscribeGrant",
        kind: "struct",
        fields: &[
            Field {
                name: "unsubscribe_grant",
                ty: "bool",
                index: 0,
            },
            Field {
                name: "sub_id",
                ty: "u64",
                index: 1,
            },
        ],
        variants: &[],
    },
    Type {
        name: "FieldId",
        kind: "newtype",
        fields: &[Field {
            name: "0",
            ty: "u64",
            index: 0,
        }],
        variants: &[],
    },
    Type {
        name: "IdPath",
        kind: "newtype",
        fields: &[Field {
            name: "0",
            ty: "Vec<FieldId>",
            index: 0,
        }],
        variants: &[],
    },
    Type {
        name: "OpSlot",
        kind: "newtype",
        fields: &[Field {
            name: "0",
            ty: "u64",
            index: 0,
        }],
        variants: &[],
    },
    Type {
        name: "BindingSlot",
        kind: "newtype",
        fields: &[Field {
            name: "0",
            ty: "u64",
            index: 0,
        }],
        variants: &[],
    },
    Type {
        name: "OutputSlot",
        kind: "newtype",
        fields: &[Field {
            name: "0",
            ty: "u64",
            index: 0,
        }],
        variants: &[],
    },
    Type {
        name: "FieldTarget",
        kind: "enum",
        fields: &[],
        variants: &[
            Variant {
                name: "Source",
                id: 0,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "IdPath",
                    index: 0,
                }],
            },
            Variant {
                name: "Output",
                id: 1,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "OutputSlot",
                    index: 0,
                }],
            },
            Variant {
                name: "RecordIdentity",
                id: 2,
                shape: "unit",
                fields: &[],
            },
        ],
    },
    Type {
        name: "ScopeTable",
        kind: "struct",
        fields: &[
            Field {
                name: "repo",
                ty: "String",
                index: 0,
            },
            Field {
                name: "incarnation",
                ty: "Vec<u8>",
                index: 1,
            },
        ],
        variants: &[],
    },
    // #2832: hand-written numeric encoding and write-slot EXT semantics
    Type {
        name: "DVal",
        kind: "enum",
        fields: &[],
        variants: &[
            Variant {
                name: "Null",
                id: 0,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "Bool",
                id: 1,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "bool",
                    index: 0,
                }],
            },
            Variant {
                name: "Int",
                id: 2,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "i64",
                    index: 0,
                }],
            },
            Variant {
                name: "Uint",
                id: 3,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "u64",
                    index: 0,
                }],
            },
            Variant {
                name: "Float",
                id: 4,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "f64",
                    index: 0,
                }],
            },
            Variant {
                name: "Binary",
                id: 5,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "Vec<u8>",
                    index: 0,
                }],
            },
            Variant {
                name: "String",
                id: 6,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "String",
                    index: 0,
                }],
            },
            Variant {
                name: "Array",
                id: 7,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "Vec<DVal>",
                    index: 0,
                }],
            },
            Variant {
                name: "Map",
                id: 8,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "TMap<FieldId, DVal>",
                    index: 0,
                }],
            },
            Variant {
                name: "Executable",
                id: 9,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "FilterValue",
                    index: 0,
                }],
            },
            Variant {
                name: "ReflectiveKey",
                id: 10,
                shape: "struct",
                fields: &[
                    Field {
                        name: "scope",
                        ty: "u64",
                        index: 0,
                    },
                    Field {
                        name: "field",
                        ty: "FieldId",
                        index: 1,
                    },
                ],
            },
        ],
    },
    Type {
        name: "WireFaultCode",
        kind: "enum",
        fields: &[],
        variants: &[
            Variant {
                name: "InvalidRequest",
                id: 0,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "UnknownFieldId",
                id: 1,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "DictionaryMismatch",
                id: 2,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "AccessDenied",
                id: 3,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "InternerQuotaExceeded",
                id: 4,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "BadSlot",
                id: 5,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "Validation",
                id: 6,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "UniqueViolation",
                id: 7,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "FkViolation",
                id: 8,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "UnsupportedOperation",
                id: 9,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "Internal",
                id: 10,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "ConflictingBinding",
                id: 11,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "MissingBinding",
                id: 12,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "AmbiguousOutput",
                id: 13,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "WalDurability",
                id: 14,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "TxConflict",
                id: 15,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "VersionConflict",
                id: 16,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "WalRequiresReopen",
                id: 17,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "WalOutcomeUnknown",
                id: 18,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "WalRetentionExceeded",
                id: 19,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "CommitAdmissionRefused",
                id: 20,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "Cancelled",
                id: 21,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "CallInTxNotSupported",
                id: 23,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "UnboundParam",
                id: 24,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "TxExpired",
                id: 25,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "SkipAborted",
                id: 26,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "AsOfFutureVersion",
                id: 27,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "AsOfReopenRequired",
                id: 28,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "VisibilityFutureVersion",
                id: 29,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "VisibilityWaitInvalid",
                id: 30,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "WriteCommittedVisibilityPending",
                id: 31,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "ResyncRequired",
                id: 32,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "AsOfVisibilityTimeout",
                id: 33,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "CursorExpired",
                id: 34,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "CursorLimitExceeded",
                id: 35,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "CursorPageTooLarge",
                id: 36,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "CursorTemporalNotSupported",
                id: 37,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "UnknownDb",
                id: 38,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "UnknownRepo",
                id: 39,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "UnknownTable",
                id: 40,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "CursorNotFound",
                id: 41,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "NotFound",
                id: 42,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "AlreadyExists",
                id: 43,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "StillReferenced",
                id: 44,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "OnlineExportNotFound",
                id: 45,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "OnlineExportUnavailable",
                id: 46,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "OnlineExportAlreadyRunning",
                id: 47,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "OnlineExportScopeUnavailable",
                id: 48,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "BackupAlreadyRunning",
                id: 49,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "BackupUnavailable",
                id: 50,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "ReplicationDestinationBound",
                id: 54,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "ReplicationDestinationQuarantined",
                id: 55,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "PendingCreationBarrier",
                id: 56,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "IndexDrainInProgress",
                id: 57,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "ServerShuttingDown",
                id: 58,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "ResultTooLarge",
                id: 59,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "SchemaMigrationInProgress",
                id: 60,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "SchemaMigrationInDoubt",
                id: 61,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "SchemaMigrationChecksumMismatch",
                id: 62,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "SchemaMigrationGap",
                id: 63,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "SchemaMigrationPredecessorMismatch",
                id: 64,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "SchemaMigrationFollowerReadOnly",
                id: 65,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "SchemaMigrationDurabilityUnavailable",
                id: 66,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "SchemaMigrationPostconditionFailed",
                id: 67,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "SchemaMigrationIdentityMismatch",
                id: 68,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "SchemaMigrationOperationDeferred",
                id: 69,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "ServerBusy",
                id: 70,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "UserExists",
                id: 71,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "TxNotFound",
                id: 72,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "TxTooLarge",
                id: 73,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "TxHandleConflict",
                id: 74,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "Timeout",
                id: 75,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "LockTimeout",
                id: 76,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "ReadOnlyReplica",
                id: 77,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "OnlineBackupFollowerReadOnly",
                id: 78,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "PermissionDenied",
                id: 79,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "HmacRequired",
                id: 80,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "HmacMismatch",
                id: 81,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "InvalidOwner",
                id: 82,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "BackupInvalidDestination",
                id: 83,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "BackupIoError",
                id: 84,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "NestingTooDeep",
                id: 85,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "MissingRequired",
                id: 86,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "TypeMismatch",
                id: 87,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "OutOfRange",
                id: 88,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "NotInEnum",
                id: 89,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "WrongLength",
                id: 90,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "TooShort",
                id: 91,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "TooLong",
                id: 92,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "NullNotAllowed",
                id: 93,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "BadFormat",
                id: 94,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "CompareViolation",
                id: 95,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "FkRequiresIndex",
                id: 96,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "UniqueRequiresIndex",
                id: 97,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "RenameIndexFailed",
                id: 98,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "CrossFamilyCollision",
                id: 99,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "RepositoryReplaced",
                id: 100,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "GatewayOpDisallowed",
                id: 101,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "InvalidUsername",
                id: 102,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "TxAlreadyOpen",
                id: 103,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "TxWrongDb",
                id: 104,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "TxWrongRepo",
                id: 105,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "UnknownRepoScope",
                id: 106,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "BufferConfigNoEffect",
                id: 107,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "CursorIdConflict",
                id: 108,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "UnsupportedQueryVersion",
                id: 109,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "TransactionAborted",
                id: 110,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "TxRollbackOnly",
                id: 111,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "AsOfBelowHistoryFloor",
                id: 112,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "TableRenameInProgress",
                id: 113,
                shape: "unit",
                fields: &[],
            },
        ],
    },
    Type {
        name: "WireFault",
        kind: "struct",
        fields: &[
            Field {
                name: "code",
                ty: "WireFaultCode",
                index: 0,
            },
            Field {
                name: "repo",
                ty: "Option<u64>",
                index: 1,
            },
            Field {
                name: "path",
                ty: "Option<IdPath>",
                index: 2,
            },
            Field {
                name: "op_trace",
                ty: "Option<Vec<OpSlot>>",
                index: 3,
            },
            Field {
                name: "row_index",
                ty: "Option<u64>",
                index: 4,
            },
            Field {
                name: "column",
                ty: "Option<OutputSlot>",
                index: 5,
            },
            Field {
                name: "iteration_index",
                ty: "Option<u64>",
                index: 6,
            },
            Field {
                name: "grammar_member",
                ty: "Option<u64>",
                index: 7,
            },
            Field {
                name: "numeric_limit",
                ty: "Option<u64>",
                index: 8,
            },
            Field {
                name: "faults",
                ty: "Option<Vec<WireFault>>",
                index: 9,
            },
        ],
        variants: &[],
    },
    Type {
        name: "ReactiveEventField",
        kind: "enum",
        fields: &[],
        variants: &[
            Variant {
                name: "Table",
                id: 0,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "Op",
                id: 1,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "Key",
                id: 2,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "CommitVersion",
                id: 3,
                shape: "unit",
                fields: &[],
            },
        ],
    },
    Type {
        name: "NavStep",
        kind: "enum",
        fields: &[],
        variants: &[
            Variant {
                name: "Field",
                id: 0,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "FieldId",
                    index: 0,
                }],
            },
            Variant {
                name: "Index",
                id: 1,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "u64",
                    index: 0,
                }],
            },
            Variant {
                name: "IndexFromEnd",
                id: 2,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "i64",
                    index: 0,
                }],
            },
            Variant {
                name: "All",
                id: 3,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "Count",
                id: 4,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "ProjectedColumn",
                id: 5,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "OutputSlot",
                    index: 0,
                }],
            },
            Variant {
                name: "Identity",
                id: 6,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "NestedResult",
                id: 7,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "OpSlot",
                    index: 0,
                }],
            },
        ],
    },
    Type {
        name: "RefStep",
        kind: "struct",
        fields: &[
            Field {
                name: "op",
                ty: "OpSlot",
                index: 0,
            },
            Field {
                name: "steps",
                ty: "Vec<NavStep>",
                index: 1,
            },
        ],
        variants: &[],
    },
    Type {
        name: "QueryResultValue",
        kind: "enum",
        fields: &[],
        variants: &[
            Variant {
                name: "Unresolved",
                id: 0,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "rmpv::Value",
                    index: 0,
                }],
            },
            Variant {
                name: "UnresolvedRaw",
                id: 1,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "Vec<u8>",
                    index: 0,
                }],
            },
            Variant {
                name: "Call",
                id: 2,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "DVal",
                    index: 0,
                }],
            },
            Variant {
                name: "SubBatch",
                id: 3,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "BTreeMap<OpSlot, QueryResult>",
                    index: 0,
                }],
            },
            Variant {
                name: "Loop",
                id: 4,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "Vec<BTreeMap<OpSlot, QueryResult>>",
                    index: 0,
                }],
            },
            Variant {
                name: "Grant",
                id: 5,
                shape: "newtype",
                fields: &[Field {
                    name: "0",
                    ty: "SubscriptionResultValue",
                    index: 0,
                }],
            },
        ],
    },
    Type {
        name: "DictionaryReceipt",
        kind: "enum",
        fields: &[],
        variants: &[],
    },
    Type {
        name: "DictionaryDumpReceipt",
        kind: "struct",
        fields: &[],
        variants: &[],
    },
    Type {
        name: "DictionaryTouchReceipt",
        kind: "struct",
        fields: &[],
        variants: &[],
    },
    Type {
        name: "SchemaGetReceipt",
        kind: "struct",
        fields: &[],
        variants: &[],
    },
    Type {
        name: "SchemaIndexEntry",
        kind: "struct",
        fields: &[],
        variants: &[],
    },
    Type {
        name: "ValidatorBindingDto",
        kind: "struct",
        fields: &[],
        variants: &[],
    },
    Type {
        name: "SchemaReceiptDto",
        kind: "enum",
        fields: &[],
        variants: &[],
    },
    Type {
        name: "SchemaMigrationOperationKind",
        kind: "enum",
        fields: &[],
        variants: &[
            Variant {
                name: "CreateTable",
                id: 0,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "DropTable",
                id: 1,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "RenameTable",
                id: 2,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "CreateIndex",
                id: 3,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "DropIndex",
                id: 4,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "RenameIndex",
                id: 5,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "SetTableSchema",
                id: 6,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "AddSchemaRule",
                id: 7,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "RemoveSchemaRule",
                id: 8,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "CreateFunction",
                id: 9,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "DropFunction",
                id: 10,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "RenameFunction",
                id: 11,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "CheckFunction",
                id: 12,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "AlterFunction",
                id: 13,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "CreateValidator",
                id: 14,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "DropValidator",
                id: 15,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "RenameValidator",
                id: 16,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "BindValidator",
                id: 17,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "UnbindValidator",
                id: 18,
                shape: "unit",
                fields: &[],
            },
        ],
    },
    Type {
        name: "SchemaMigrationRecoveryAdvice",
        kind: "enum",
        fields: &[],
        variants: &[
            Variant {
                name: "ResumeUnderNewFence",
                id: 0,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "Reconcile",
                id: 1,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "Restore",
                id: 2,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "UnresolvedDependencies",
                id: 3,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "ReviewDeclaredDependencies",
                id: 4,
                shape: "unit",
                fields: &[],
            },
        ],
    },
    Type {
        name: "TransactionStatus",
        kind: "enum",
        fields: &[],
        variants: &[
            Variant {
                name: "Committed",
                id: 0,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "Aborted",
                id: 1,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "Indeterminate",
                id: 2,
                shape: "unit",
                fields: &[],
            },
        ],
    },
    Type {
        name: "AccessGroup",
        kind: "struct",
        fields: &[],
        variants: &[],
    },
    Type {
        name: "AccessPrincipal",
        kind: "struct",
        fields: &[],
        variants: &[],
    },
    Type {
        name: "AccessPrincipals",
        kind: "struct",
        fields: &[],
        variants: &[],
    },
    Type {
        name: "AccessTreeNode",
        kind: "struct",
        fields: &[],
        variants: &[],
    },
    Type {
        name: "AccessTreeReceipt",
        kind: "struct",
        fields: &[],
        variants: &[],
    },
    Type {
        name: "AlterRepoDurabilityReceipt",
        kind: "struct",
        fields: &[],
        variants: &[],
    },
    Type {
        name: "BindingDestination",
        kind: "struct",
        fields: &[],
        variants: &[],
    },
    Type {
        name: "BufferConfigOpKind",
        kind: "enum",
        fields: &[],
        variants: &[],
    },
    Type {
        name: "BufferConfigReceipt",
        kind: "struct",
        fields: &[],
        variants: &[],
    },
    Type {
        name: "DescribeFunctionReceipt",
        kind: "struct",
        fields: &[],
        variants: &[],
    },
    Type {
        name: "DescribeFunctionState",
        kind: "enum",
        fields: &[],
        variants: &[],
    },
    Type {
        name: "DescribeFunctionTier",
        kind: "struct",
        fields: &[],
        variants: &[],
    },
    Type {
        name: "DescribeRepoReceipt",
        kind: "struct",
        fields: &[],
        variants: &[],
    },
    Type {
        name: "FunctionDirectoryEntry",
        kind: "struct",
        fields: &[],
        variants: &[],
    },
    Type {
        name: "FunctionTierKind",
        kind: "enum",
        fields: &[],
        variants: &[],
    },
    Type {
        name: "FunctionTierMode",
        kind: "enum",
        fields: &[],
        variants: &[],
    },
    Type {
        name: "FunctionUpgradeState",
        kind: "enum",
        fields: &[],
        variants: &[],
    },
    Type {
        name: "FunctionValidatorReceiptDto",
        kind: "enum",
        fields: &[],
        variants: &[],
    },
    Type {
        name: "ListDirectoryReceipt",
        kind: "enum",
        fields: &[],
        variants: &[],
    },
    Type {
        name: "ListPublicationsReceipt",
        kind: "struct",
        fields: &[],
        variants: &[],
    },
    Type {
        name: "ListSubscriptionsReceipt",
        kind: "struct",
        fields: &[],
        variants: &[],
    },
    Type {
        name: "ListValidatorsReceipt",
        kind: "struct",
        fields: &[],
        variants: &[],
    },
    Type {
        name: "PublicationCatalogueRow",
        kind: "struct",
        fields: &[],
        variants: &[],
    },
    Type {
        name: "PublicationScope",
        kind: "struct",
        fields: &[],
        variants: &[],
    },
    Type {
        name: "RepoDurability",
        kind: "struct",
        fields: &[],
        variants: &[],
    },
    Type {
        name: "RepoReceiptDto",
        kind: "enum",
        fields: &[],
        variants: &[],
    },
    Type {
        name: "RepoReplicationServe",
        kind: "enum",
        fields: &[],
        variants: &[],
    },
    Type {
        name: "RepoRetentionOverflow",
        kind: "enum",
        fields: &[],
        variants: &[],
    },
    Type {
        name: "RepoWalCommit",
        kind: "enum",
        fields: &[],
        variants: &[],
    },
    Type {
        name: "SeedIdentityRow",
        kind: "struct",
        fields: &[],
        variants: &[],
    },
    Type {
        name: "SeedReceiptRow",
        kind: "struct",
        fields: &[],
        variants: &[],
    },
    Type {
        name: "SubscriptionCatalogueRow",
        kind: "struct",
        fields: &[],
        variants: &[],
    },
    Type {
        name: "UserDirectoryEntry",
        kind: "struct",
        fields: &[],
        variants: &[],
    },
    Type {
        name: "ValidatorBindingRow",
        kind: "struct",
        fields: &[],
        variants: &[],
    },
    Type {
        name: "ValidatorDirectoryEntry",
        kind: "struct",
        fields: &[],
        variants: &[],
    },
    Type {
        name: "AccessAckReceipt",
        kind: "enum",
        fields: &[],
        variants: &[],
    },
    Type {
        name: "ChmodAckReceipt",
        kind: "struct",
        fields: &[],
        variants: &[],
    },
    Type {
        name: "ChownAckReceipt",
        kind: "struct",
        fields: &[],
        variants: &[],
    },
    Type {
        name: "ChgrpAckReceipt",
        kind: "struct",
        fields: &[],
        variants: &[],
    },
    Type {
        name: "BackupReceiptDto",
        kind: "enum",
        fields: &[],
        variants: &[],
    },
    Type {
        name: "StartBackupReceipt",
        kind: "struct",
        fields: &[],
        variants: &[],
    },
    Type {
        name: "StatusBackupReceipt",
        kind: "struct",
        fields: &[],
        variants: &[],
    },
    Type {
        name: "CancelBackupReceipt",
        kind: "struct",
        fields: &[],
        variants: &[],
    },
    Type {
        name: "BackupProgress",
        kind: "struct",
        fields: &[],
        variants: &[],
    },
    Type {
        name: "BackupRepoProgress",
        kind: "struct",
        fields: &[],
        variants: &[],
    },
    Type {
        name: "BackupSchedule",
        kind: "struct",
        fields: &[],
        variants: &[],
    },
    Type {
        name: "BackupScheduleLastRun",
        kind: "struct",
        fields: &[],
        variants: &[],
    },
    Type {
        name: "BackupScheduleRuns",
        kind: "struct",
        fields: &[],
        variants: &[],
    },
    Type {
        name: "AuthKeyAlgorithm",
        kind: "enum",
        fields: &[],
        variants: &[Variant {
            name: "ed25519",
            id: 0,
            shape: "unit",
            fields: &[],
        }],
    },
    Type {
        name: "AuthKeyView",
        kind: "struct",
        fields: &[
            Field {
                name: "kid",
                ty: "String",
                index: 0,
            },
            Field {
                name: "algorithm",
                ty: "AuthKeyAlgorithm",
                index: 1,
            },
            Field {
                name: "public_key",
                ty: "Vec<u8>",
                index: 2,
            },
            Field {
                name: "fingerprint",
                ty: "String",
                index: 3,
            },
            Field {
                name: "label",
                ty: "String",
                index: 4,
            },
            Field {
                name: "created_at_ns",
                ty: "u64",
                index: 5,
            },
            Field {
                name: "revoked_at_ns",
                ty: "Option<u64>",
                index: 6,
            },
            Field {
                name: "credential_version",
                ty: "u64",
                index: 7,
            },
        ],
        variants: &[],
    },
    Type {
        name: "ActiveKeysChoice",
        kind: "enum",
        fields: &[],
        variants: &[
            Variant {
                name: "keep_active",
                id: 0,
                shape: "unit",
                fields: &[],
            },
            Variant {
                name: "revoke_all",
                id: 1,
                shape: "unit",
                fields: &[],
            },
        ],
    },
];

pub fn ty(name: &str) -> Option<&'static Type> {
    TYPES.iter().find(|row| row.name == name)
}
pub fn field(type_name: &str, name: &str) -> Option<&'static Field> {
    ty(type_name)?.fields.iter().find(|row| row.name == name)
}
pub fn variant(type_name: &str, name: &str) -> Option<&'static Variant> {
    ty(type_name)?.variants.iter().find(|row| row.name == name)
}
