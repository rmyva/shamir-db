//! Replies to a follower.

use shamir_query_types::admin::types::{CreatePublicationOp, ReplScope};
use shamir_query_types::wire::{DbResponse, ReplRepoInfo, ReplResponse, ReplTableInfo};

use super::answers::{shared, written};
use crate::tests::replies::support::Answer;

pub(super) fn replication() -> Vec<Answer> {
    let publication = CreatePublicationOp {
        create_publication: "p".to_owned(),
        scopes: vec![ReplScope {
            db: "app".to_owned(),
            repo: Some("main".to_owned()),
            table: None,
        }],
    };
    vec![
        shared(
            "dbresponse-repl-error",
            r#"{
                "kind": "repl",
                "variant": "error",
                "leader_epoch": 1,
                "fault_code": 10
            }"#,
        ),
        written(
            "what a leader offers",
            &DbResponse::Repl(ReplResponse::Hello {
                leader_epoch: 1,
                repos: vec![ReplRepoInfo {
                    db: "app".to_owned(),
                    repo: "main".to_owned(),
                    current_version: 9,
                    journal_floor: 2,
                    repo_lineage_id: Some([7; 16]),
                    history_epoch: Some(3),
                    gap_first: None,
                    gap_through: None,
                    schema_digest: Some("d".to_owned()),
                    settled_version: Some(8),
                    publications: vec![publication],
                    tables: vec![ReplTableInfo {
                        table: "users".to_owned(),
                        incarnation: [9; 16],
                    }],
                }],
            }),
            r#"{
                "kind": "repl",
                "variant": "hello",
                "leader_epoch": 1,
                "repos": [
                    {
                        "db": "app",
                        "repo": "main",
                        "current_version": 9,
                        "journal_floor": 2,
                        "repo_lineage_id": {"$bin": "BwcHBwcHBwcHBwcHBwcHBw"},
                        "history_epoch": 3,
                        "gap_first": null,
                        "gap_through": null,
                        "schema_digest": "d",
                        "settled_version": 8,
                        "publications": [
                            {
                                "create_publication": "p",
                                "scopes": [{"db": "app", "repo": "main", "table": null}]
                            }
                        ],
                        "tables": [
                            {"table": "users", "incarnation": {"$bin": "CQkJCQkJCQkJCQkJCQkJCQ"}}
                        ]
                    }
                ]
            }"#,
        ),
        written(
            "events of a leader",
            &DbResponse::Repl(ReplResponse::Pull {
                leader_epoch: 1,
                events: vec![0x90],
                gap_at: Some(4),
                current_version: 9,
                repo_lineage_id: None,
                history_epoch: None,
                gap_first: Some(2),
                gap_through: Some(3),
                schema_digest: None,
            }),
            r#"{
                "kind": "repl",
                "variant": "pull",
                "leader_epoch": 1,
                "events": {"$bin": "kA"},
                "gap_at": 4,
                "current_version": 9,
                "repo_lineage_id": null,
                "history_epoch": null,
                "gap_first": 2,
                "gap_through": 3,
                "schema_digest": null
            }"#,
        ),
    ]
}
