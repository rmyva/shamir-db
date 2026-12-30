//! Subscriptions, publications, repositories, access and functions.

use shamir_query_types::admin::ResourceRef;
use shamir_query_types::read::receipts::{
    AccessAckReceipt, AccessGroup, AccessPrincipal, AccessPrincipals, AccessTreeNode,
    AccessTreeReceipt, BindingDestination, ChmodAckReceipt, DescribeFunctionReceipt,
    DescribeFunctionState, DescribeFunctionTier, DescribeRepoReceipt, FunctionTierKind,
    FunctionTierMode, FunctionUpgradeState, FunctionValidatorReceiptDto, ListPublicationsReceipt,
    ListSubscriptionsReceipt, PublicationCatalogueRow, PublicationScope, RepoDurability,
    RepoReceiptDto, RepoReplicationServe, RepoRetentionOverflow, RepoWalCommit, SeedIdentityRow,
    SeedReceiptRow, SubscriptionCatalogueRow,
};
use shamir_query_types::read::TypedReplyDto;

use super::receipts::{shared, some, text, written, Typed};

pub(super) fn catalogues() -> Vec<Typed> {
    let receipt = SeedReceiptRow {
        artifact_digest: text("d"),
        source_db: text("sdb"),
        source_repo: text("srepo"),
        source_identity: SeedIdentityRow {
            lineage_id: [7; 16],
            history_epoch: 2,
        },
        schema_digest: text("sd"),
        source_version: 3,
        local_baseline: 4,
    };
    vec![
        shared(
            "typed-reply-list-subscriptions-accept",
            r#"{"list_subscriptions": true}"#,
            r#"{
                "subscriptions": [
                    {
                        "name": "s",
                        "upstream": "u",
                        "publication": "p",
                        "profile": "f",
                        "binding_version": 1,
                        "binding_generation": 1,
                        "binding_destinations": [{"db": "d", "repo": "r"}],
                        "state": "active"
                    }
                ]
            }"#,
        ),
        written(
            "a subscription with every fact",
            r#"{"list_subscriptions": true}"#,
            TypedReplyDto::ListSubscriptions(ListSubscriptionsReceipt {
                subscriptions: vec![SubscriptionCatalogueRow {
                    name: text("s"),
                    upstream: text("u"),
                    publication: text("p"),
                    profile: text("f"),
                    binding_version: 1,
                    binding_generation: 2,
                    binding_destinations: vec![BindingDestination {
                        db: text("d"),
                        repo: text("r"),
                    }],
                    state: text("active"),
                    seed_receipt: Some(Some(receipt)),
                    resync_from_receipt: Some(None),
                    quarantined: Some(Some(false)),
                    last_terminal_reason: some("lost"),
                    status_message: some("fine"),
                    seed_resume_validated: Some(Some(true)),
                }],
            }),
            r#"{
                "subscriptions": [
                    {
                        "name": "s",
                        "upstream": "u",
                        "publication": "p",
                        "profile": "f",
                        "binding_version": 1,
                        "binding_generation": 2,
                        "binding_destinations": [{"db": "d", "repo": "r"}],
                        "state": "active",
                        "seed_receipt": {
                            "artifact_digest": "d",
                            "source_db": "sdb",
                            "source_repo": "srepo",
                            "source_identity": {
                                "lineage_id": {"$bin": "BwcHBwcHBwcHBwcHBwcHBw"},
                                "history_epoch": 2
                            },
                            "schema_digest": "sd",
                            "source_version": 3,
                            "local_baseline": 4
                        },
                        "resync_from_receipt": null,
                        "quarantined": false,
                        "last_terminal_reason": "lost",
                        "status_message": "fine",
                        "seed_resume_validated": true
                    }
                ]
            }"#,
        ),
        shared(
            "typed-reply-list-publications-accept",
            r#"{"list_publications": true}"#,
            r#"{
                "publications": [{"name": "p", "scopes": [{"db": "d"}]}]
            }"#,
        ),
        written(
            "a publication of one table",
            r#"{"list_publications": true}"#,
            TypedReplyDto::ListPublications(ListPublicationsReceipt {
                publications: vec![PublicationCatalogueRow {
                    name: text("p"),
                    scopes: vec![PublicationScope {
                        db: text("d"),
                        repo: some("r"),
                        table: some("t"),
                    }],
                }],
            }),
            r#"{
                "publications": [
                    {"name": "p", "scopes": [{"db": "d", "repo": "r", "table": "t"}]}
                ]
            }"#,
        ),
    ]
}

pub(super) fn repositories() -> Vec<Typed> {
    vec![
        shared(
            "typed-reply-repo-receipt-accept",
            r#"{"describe_repo": "r"}"#,
            r#"{
                "describe_repo": "r",
                "repo": "d",
                "engine": "engine",
                "durability": {
                    "wal_commit": "buffered",
                    "wal_retention_max_bytes": 4096,
                    "on_wal_retention_exceeded": "refuse_writes",
                    "replication_serve": "durable"
                },
                "durability_override": null
            }"#,
        ),
        written(
            "a repository with every fact",
            r#"{"describe_repo": "main"}"#,
            TypedReplyDto::RepoReceipt(RepoReceiptDto::DescribeRepo(DescribeRepoReceipt {
                describe_repo: text("main"),
                repo: text("main"),
                engine: text("fjall"),
                path: some("/data"),
                durability: RepoDurability {
                    wal_commit: Some(Some(RepoWalCommit::Synced)),
                    wal_retention_max_bytes: Some(None),
                    on_wal_retention_exceeded: Some(Some(RepoRetentionOverflow::DeclareGap)),
                    replication_serve: Some(Some(RepoReplicationServe::CompletedReseed)),
                    changelog_retention_max_age_secs: Some(Some(60)),
                    changelog_retention_max_bytes: Some(Some(1 << 40)),
                },
                durability_override: None,
                lineage_id: some("0707"),
                history_epoch: Some(Some(2)),
            })),
            r#"{
                "describe_repo": "main",
                "repo": "main",
                "engine": "fjall",
                "path": "/data",
                "durability": {
                    "wal_commit": "synced",
                    "wal_retention_max_bytes": null,
                    "on_wal_retention_exceeded": "declare_gap",
                    "replication_serve": "completed_reseed",
                    "changelog_retention_max_age_secs": 60,
                    "changelog_retention_max_bytes": 1099511627776
                },
                "lineage_id": "0707",
                "history_epoch": 2
            }"#,
        ),
        shared(
            "typed-reply-repo-alter-durability",
            r#"{"alter_repo": "main", "durability": {"wal_commit": "synced"}}"#,
            r#"{
                "altered_repo": "main",
                "altered": true,
                "durability": {
                    "wal_commit": "synced",
                    "on_wal_retention_exceeded": "refuse_writes"
                }
            }"#,
        ),
    ]
}

pub(super) fn access() -> Vec<Typed> {
    let node = |name: &str, kind: &str| AccessTreeNode {
        name: text(name),
        kind: text(kind),
        owner: 1,
        owner_name: None,
        group: None,
        group_name: None,
        mode: 0o750,
        setuid: false,
        children: None,
        builtin: None,
    };
    let root = AccessTreeNode {
        owner_name: some("ann"),
        group: Some(Some(5)),
        group_name: some("staff"),
        children: Some(Some(vec![node("app", "database")])),
        ..node("root", "root")
    };
    let ann = || AccessPrincipal {
        id: 1,
        name: text("ann"),
    };
    vec![
        shared(
            "typed-reply-access-tree-accept",
            r#"{"access_tree": true}"#,
            r#"{
                "access_tree": {
                    "resources": {
                        "name": "root",
                        "kind": "root",
                        "owner": 0,
                        "mode": 511,
                        "setuid": true,
                        "children": []
                    },
                    "functions": [
                        {
                            "name": "f",
                            "kind": "function",
                            "owner": 0,
                            "mode": 511,
                            "setuid": false,
                            "builtin": true
                        }
                    ],
                    "principals": {
                        "users": [{"id": 1, "name": "alice"}],
                        "groups": []
                    }
                }
            }"#,
        ),
        written(
            "a tree with a branch and a group",
            r#"{"access_tree": true}"#,
            TypedReplyDto::AccessTree(AccessTreeReceipt {
                resources: root,
                functions: Vec::new(),
                principals: AccessPrincipals {
                    users: vec![ann()],
                    groups: vec![AccessGroup {
                        id: 5,
                        name: text("staff"),
                        members: vec![ann()],
                    }],
                },
            }),
            r#"{
                "access_tree": {
                    "resources": {
                        "name": "root",
                        "kind": "root",
                        "owner": 1,
                        "owner_name": "ann",
                        "group": 5,
                        "group_name": "staff",
                        "mode": 488,
                        "setuid": false,
                        "children": [
                            {
                                "name": "app",
                                "kind": "database",
                                "owner": 1,
                                "mode": 488,
                                "setuid": false
                            }
                        ]
                    },
                    "functions": [],
                    "principals": {
                        "users": [{"id": 1, "name": "ann"}],
                        "groups": [
                            {"id": 5, "name": "staff", "members": [{"id": 1, "name": "ann"}]}
                        ]
                    }
                }
            }"#,
        ),
        shared(
            "typed-reply-access-chmod-ack-accept",
            r#"{"chmod": {"table": ["db", "main", "users"]}, "mode": 488}"#,
            r#"{
                "chmod": {"table": ["db", "main", "users"]},
                "mode": 488
            }"#,
        ),
        shared(
            "typed-reply-access-chown-ack-accept",
            r#"{"chown": {"database": "db"}, "owner": 42}"#,
            r#"{
                "chown": {"database": "db"},
                "owner": 42
            }"#,
        ),
        shared(
            "typed-reply-access-chgrp-ack-accept",
            r#"{"chgrp": {"function": "f"}, "group": 3}"#,
            r#"{
                "chgrp": {"function": "f"},
                "group": 3
            }"#,
        ),
        shared(
            "typed-reply-access-chgrp-ack-clear",
            r#"{"chgrp": {"function": "f"}, "group": null}"#,
            r#"{
                "chgrp": {"function": "f"},
                "group": null
            }"#,
        ),
    ]
}

/// The other forms of a resource, beside those of the shared vectors.
pub(super) fn resources() -> Vec<Typed> {
    let chmod = |name, entry, resource, expected| {
        let ack = ChmodAckReceipt {
            resource,
            mode: 0o700,
        };
        let ack = TypedReplyDto::AccessAck(AccessAckReceipt::Chmod(ack));
        written(name, entry, ack, expected)
    };
    vec![
        chmod(
            "the mode of a repository",
            r#"{"chmod": {"store": ["app", "main"]}, "mode": 448}"#,
            ResourceRef::Store {
                store: [text("app"), text("main")],
            },
            r#"{
                "chmod": {"store": ["app", "main"]},
                "mode": 448
            }"#,
        ),
        chmod(
            "the mode of a folder of functions",
            r#"{"chmod": {"function_folder": ["a", "b"]}, "mode": 448}"#,
            ResourceRef::FunctionFolder {
                function_folder: vec![text("a"), text("b")],
            },
            r#"{
                "chmod": {"function_folder": ["a", "b"]},
                "mode": 448
            }"#,
        ),
        chmod(
            "the mode of all functions",
            r#"{"chmod": {"function_namespace": true}, "mode": 448}"#,
            ResourceRef::FunctionNamespace {
                function_namespace: true,
            },
            r#"{
                "chmod": {"function_namespace": true},
                "mode": 448
            }"#,
        ),
        chmod(
            "the mode of the compiler",
            r#"{"chmod": {"compiler": true}, "mode": 448}"#,
            ResourceRef::Compiler { compiler: true },
            r#"{
                "chmod": {"compiler": true},
                "mode": 448
            }"#,
        ),
    ]
}

pub(super) fn functions() -> Vec<Typed> {
    let entry = r#"{"describe_function": "f"}"#;
    let function = |state: DescribeFunctionState| DescribeFunctionReceipt {
        name: text("f"),
        lang: text("shamir"),
        lang_version: Some(Some(1)),
        origin: some("source"),
        abi: Some(Some(2)),
        hash: some("aa"),
        size: Some(Some(900)),
        optimize: FunctionTierMode::Now,
        tier: Some(Some(DescribeFunctionTier {
            tier: FunctionTierKind::Fast,
            mode: FunctionTierMode::Auto,
            calls_observed: 3,
            upgrade_state: FunctionUpgradeState::Scheduled,
        })),
        state,
    };
    vec![
        shared(
            "typed-reply-function-validator-receipt-accept",
            entry,
            r#"{
                "name": "f",
                "lang": "wasm",
                "optimize": "auto",
                "tier": {
                    "tier": "optimized",
                    "mode": "never",
                    "calls_observed": 3,
                    "upgrade_state": "done"
                },
                "state": {"kind": "unloadable", "reason": "oops"}
            }"#,
        ),
        written(
            "a function with every fact",
            entry,
            TypedReplyDto::FunctionValidatorReceipt(FunctionValidatorReceiptDto::DescribeFunction(
                function(DescribeFunctionState::Corrupt {
                    expected: text("aa"),
                    actual: text("bb"),
                }),
            )),
            r#"{
                "name": "f",
                "lang": "shamir",
                "lang_version": 1,
                "origin": "source",
                "abi": 2,
                "hash": "aa",
                "size": 900,
                "optimize": "now",
                "tier": {
                    "tier": "fast",
                    "mode": "auto",
                    "calls_observed": 3,
                    "upgrade_state": "scheduled"
                },
                "state": {"kind": "corrupt", "expected": "aa", "actual": "bb"}
            }"#,
        ),
        written(
            "a function that is loaded",
            entry,
            TypedReplyDto::FunctionValidatorReceipt(FunctionValidatorReceiptDto::DescribeFunction(
                DescribeFunctionReceipt {
                    lang_version: None,
                    origin: None,
                    abi: None,
                    hash: Some(None),
                    size: None,
                    tier: Some(None),
                    ..function(DescribeFunctionState::Loaded)
                },
            )),
            r#"{
                "name": "f",
                "lang": "shamir",
                "hash": null,
                "optimize": "now",
                "tier": null,
                "state": {"kind": "loaded"}
            }"#,
        ),
        shared(
            "typed-reply-list-validators",
            r#"{"list_validators": "t", "db": "app"}"#,
            r#"{
                "validators": [{"validator_id": "v", "priority": 1000}],
                "table": "t"
            }"#,
        ),
    ]
}
