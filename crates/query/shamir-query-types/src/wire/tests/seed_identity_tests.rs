use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_bytes::ByteBuf;

use crate::wire::codec::{wire_decode, wire_encode};
use crate::wire::repl::{ReplRepoInfo, ReplResponse};

#[derive(Serialize, Deserialize)]
struct OldRepo {
    db: String,
    repo: String,
    current_version: u64,
    journal_floor: u64,
}

/// Payload of the old `Hello` reply, numeric variant id 0.
#[derive(Serialize, Deserialize)]
struct OldHello {
    leader_epoch: u64,
    repos: Vec<OldRepo>,
}

/// Payload of the old `Pull` reply, numeric variant id 1.
#[derive(Serialize, Deserialize)]
struct OldPull {
    leader_epoch: u64,
    events: ByteBuf,
    gap_at: Option<u64>,
    current_version: u64,
}

#[test]
fn old_shape_hello_and_pull_decode_absent_identity() {
    // Prior wire shapes deliberately bypass query builders.
    let bytes = wire_encode(&BTreeMap::from([(
        0_u64,
        OldHello {
            leader_epoch: 1,
            repos: vec![OldRepo {
                db: "app".into(),
                repo: "main".into(),
                current_version: 100,
                journal_floor: 0,
            }],
        },
    )]))
    .unwrap();
    let hello: ReplResponse = wire_decode(&bytes).unwrap();
    let ReplResponse::Hello { repos, .. } = hello else {
        panic!("expected Hello");
    };
    assert_eq!(repos[0].repo_lineage_id, None);
    assert_eq!(repos[0].history_epoch, None);
    assert_eq!((repos[0].gap_first, repos[0].gap_through), (None, None));
    let bytes = wire_encode(&BTreeMap::from([(
        1_u64,
        OldPull {
            leader_epoch: 1,
            events: ByteBuf::new(),
            gap_at: Some(10),
            current_version: 100,
        },
    )]))
    .unwrap();
    let pull: ReplResponse = wire_decode(&bytes).unwrap();
    let ReplResponse::Pull {
        repo_lineage_id,
        history_epoch,
        gap_first,
        gap_through,
        ..
    } = pull
    else {
        panic!("expected Pull");
    };
    assert_eq!(
        (repo_lineage_id, history_epoch, gap_first, gap_through),
        (None, None, None, None),
    );
}

#[test]
fn identity_interval_roundtrips_and_an_old_reader_ignores_it() {
    for epoch in [0, 1, u64::MAX] {
        let hello = ReplResponse::Hello {
            leader_epoch: 1,
            repos: vec![ReplRepoInfo {
                tables: Vec::new(),
                schema_digest: None,
                settled_version: None,
                publications: Vec::new(),
                db: "app".into(),
                repo: "main".into(),
                current_version: 100,
                journal_floor: 0,
                repo_lineage_id: Some([255; 16]),
                history_epoch: Some(epoch),
                gap_first: Some(10),
                gap_through: Some(100),
            }],
        };
        let pull = ReplResponse::Pull {
            schema_digest: None,
            leader_epoch: 1,
            events: vec![],
            gap_at: Some(10),
            current_version: 100,
            repo_lineage_id: Some([255; 16]),
            history_epoch: Some(epoch),
            gap_first: Some(10),
            gap_through: Some(100),
        };
        for response in [hello, pull] {
            let bytes = wire_encode(&response).unwrap();
            assert_eq!(wire_decode::<ReplResponse>(&bytes).unwrap(), response);
            match &response {
                ReplResponse::Hello { .. } => {
                    let old: BTreeMap<u64, OldHello> = wire_decode(&bytes).unwrap();
                    let old = &old[&0];
                    assert_eq!(old.leader_epoch, 1);
                    assert_eq!(old.repos.len(), 1);
                    assert_eq!(old.repos[0].db, "app");
                    assert_eq!(old.repos[0].repo, "main");
                    assert_eq!(old.repos[0].current_version, 100);
                    assert_eq!(old.repos[0].journal_floor, 0);
                }
                ReplResponse::Pull { .. } => {
                    let old: BTreeMap<u64, OldPull> = wire_decode(&bytes).unwrap();
                    let old = &old[&1];
                    assert_eq!(old.leader_epoch, 1);
                    assert!(old.events.is_empty());
                    assert_eq!(old.gap_at, Some(10));
                    assert_eq!(old.current_version, 100);
                }
                ReplResponse::Error { .. } => panic!("unexpected error reply"),
            }
        }
    }
}
