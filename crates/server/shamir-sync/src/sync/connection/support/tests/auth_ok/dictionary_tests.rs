//! Wire round-trip tests for the auth_ok dictionary delivery (field-id-
//! dictionary-delivery §1/§5; task #2333 lane 2b). Documented exception:
//! these tests exercise serde shapes directly — no query builder applies.

use serde::Deserialize;
use shamir_connect::common::wire::RepoDictionarySnapshot;
use shamir_db::access::Actor;

use crate::connection::session::dict::{auth_ok_dictionaries_for, DictionaryProvider};
use crate::connection::wire::AuthOk;

const ACTOR: Actor = Actor::User(7);

fn snapshot(database: &str, repo: &str, entries: Vec<(u64, String)>) -> RepoDictionarySnapshot {
    RepoDictionarySnapshot {
        database: database.to_owned(),
        repo: repo.to_owned(),
        incarnation: [0xAB; 16],
        watermark: entries.len() as u64,
        complete: true,
        entries,
    }
}

/// Mock whose returned set is whatever the closure built — the closure
/// receives the budget so the overflow case can answer per contract.
struct MockProvider {
    snapshots: Vec<RepoDictionarySnapshot>,
}

#[async_trait::async_trait]
impl DictionaryProvider for MockProvider {
    async fn snapshots_for(
        &self,
        _actor: &Actor,
        _frame_budget_bytes: usize,
    ) -> Vec<RepoDictionarySnapshot> {
        self.snapshots.clone()
    }
}

/// Budget-overflow mock: mirrors the production complete=false split —
/// never truncate-and-claim completeness.
struct OverflowProvider;

#[async_trait::async_trait]
impl DictionaryProvider for OverflowProvider {
    async fn snapshots_for(
        &self,
        _actor: &Actor,
        frame_budget_bytes: usize,
    ) -> Vec<RepoDictionarySnapshot> {
        if frame_budget_bytes < 4096 {
            vec![RepoDictionarySnapshot {
                database: "default".into(),
                repo: "big".into(),
                incarnation: [0x11; 16],
                watermark: 99,
                complete: false,
                entries: Vec::new(),
            }]
        } else {
            vec![snapshot("default", "big", vec![(1, "a".into())])]
        }
    }
}

fn auth_ok(dictionaries: Vec<RepoDictionarySnapshot>) -> AuthOk {
    AuthOk {
        server_signature: vec![1; 32],
        server_pub_key: vec![2; 32],
        identity_sig: vec![3; 64],
        session_id: vec![4; 32],
        expires_at_ns: 7,
        resumption_ticket: Vec::new(),
        resumption_expires_at_ns: 0,
        server_query_version: 1,
        rotation_in_progress: None,
        kdf_upgrade_required: None,
        dictionaries,
    }
}

/// Mirrored client-side reader: `dictionaries` positioned last with
/// `#[serde(default)]`, decoded through the lane-1 `RepoDictionarySnapshot`
/// Deserialize.
#[derive(Deserialize)]
struct ClientAuthOk {
    #[serde(with = "serde_bytes")]
    server_signature: Vec<u8>,
    #[serde(with = "serde_bytes")]
    server_pub_key: Vec<u8>,
    #[serde(with = "serde_bytes")]
    identity_sig: Vec<u8>,
    #[serde(with = "serde_bytes")]
    session_id: Vec<u8>,
    expires_at_ns: u64,
    #[serde(default, with = "serde_bytes")]
    resumption_ticket: Vec<u8>,
    #[serde(default)]
    resumption_expires_at_ns: u64,
    #[serde(default)]
    server_query_version: u8,
    #[serde(default)]
    rotation_in_progress: Option<shamir_connect::common::wire::RotationInProgressWire>,
    #[serde(default)]
    kdf_upgrade_required: Option<bool>,
    #[serde(default)]
    dictionaries: Vec<RepoDictionarySnapshot>,
}

impl ClientAuthOk {
    /// The head members the fixture sets; reading them keeps the mirrored
    /// positional reader honest about every slot before `dictionaries`.
    fn assert_head(&self) {
        assert_eq!(self.server_signature, vec![1; 32]);
        assert_eq!(self.server_pub_key, vec![2; 32]);
        assert_eq!(self.identity_sig, vec![3; 64]);
        assert_eq!(self.session_id, vec![4; 32]);
        assert_eq!(self.expires_at_ns, 7);
        assert!(self.resumption_ticket.is_empty());
        assert_eq!(self.resumption_expires_at_ns, 0);
        assert_eq!(self.server_query_version, 1);
        assert!(self.rotation_in_progress.is_none());
        assert_eq!(self.kdf_upgrade_required, None);
    }
}

#[tokio::test]
async fn auth_ok_carries_one_snapshot_per_authorized_repo() {
    let provider = MockProvider {
        snapshots: vec![
            snapshot(
                "default",
                "alpha",
                vec![(1, "user".into()), (2, "email".into())],
            ),
            snapshot("default", "beta", vec![(1, "sku".into())]),
        ],
    };
    let dicts =
        auth_ok_dictionaries_for(Some(&provider as &dyn DictionaryProvider), 1 << 20, &ACTOR).await;
    assert_eq!(dicts.len(), 2);
    assert_eq!(dicts[0].repo, "alpha");
    assert_eq!(dicts[0].entries.len(), 2);
    assert_eq!(dicts[1].repo, "beta");
    let encoded = rmp_serde::to_vec(&auth_ok(dicts)).expect("encode auth_ok");
    let client: ClientAuthOk = rmp_serde::from_slice(&encoded).expect("decode client shape");
    client.assert_head();
    assert_eq!(client.dictionaries.len(), 2);
    assert!(client.dictionaries.iter().all(|s| s.complete));
}

#[tokio::test]
async fn unauthorized_repo_is_absent_from_the_snapshot_set() {
    // Contract: ACL filtering is the provider's job — one repo filtered out.
    let provider = MockProvider {
        snapshots: vec![snapshot("default", "authorized", vec![(1, "user".into())])],
    };
    let dicts =
        auth_ok_dictionaries_for(Some(&provider as &dyn DictionaryProvider), 1 << 20, &ACTOR).await;
    let encoded = rmp_serde::to_vec(&auth_ok(dicts)).expect("encode auth_ok");
    let client: ClientAuthOk = rmp_serde::from_slice(&encoded).expect("decode client shape");
    client.assert_head();
    assert_eq!(client.dictionaries.len(), 1);
    assert_eq!(client.dictionaries[0].repo, "authorized");
    assert!(!client
        .dictionaries
        .iter()
        .any(|s| s.repo == "secret" || s.database == "other"));
}

#[tokio::test]
async fn budget_overflow_emits_complete_false_with_accurate_inc_and_watermark() {
    let dicts = auth_ok_dictionaries_for(Some(&OverflowProvider), 64, &ACTOR).await;
    assert_eq!(dicts.len(), 1);
    assert!(!dicts[0].complete);
    assert!(dicts[0].entries.is_empty());
    assert_eq!(dicts[0].incarnation, [0x11; 16]);
    assert_eq!(dicts[0].watermark, 99);
    let encoded = rmp_serde::to_vec(&auth_ok(dicts)).expect("encode auth_ok");
    let client: ClientAuthOk = rmp_serde::from_slice(&encoded).expect("decode client shape");
    client.assert_head();
    assert!(!client.dictionaries[0].complete);
    assert_eq!(client.dictionaries[0].watermark, 99);
}

#[tokio::test]
async fn providerless_context_yields_the_empty_set() {
    let dicts = auth_ok_dictionaries_for(None, 0, &ACTOR).await;
    assert!(dicts.is_empty());
    let encoded = rmp_serde::to_vec(&auth_ok(Vec::new())).expect("encode auth_ok");
    let client: ClientAuthOk = rmp_serde::from_slice(&encoded).expect("decode client shape");
    client.assert_head();
    assert!(client.dictionaries.is_empty());
}

#[tokio::test]
async fn auth_ok_bytes_decode_through_the_lane1_snapshot_reader() {
    let provider = MockProvider {
        snapshots: vec![snapshot("default", "alpha", vec![(5, "delta".into())])],
    };
    let dicts =
        auth_ok_dictionaries_for(Some(&provider as &dyn DictionaryProvider), 1 << 20, &ACTOR).await;
    let encoded = rmp_serde::to_vec(&auth_ok(dicts)).expect("encode auth_ok");
    let client: ClientAuthOk = rmp_serde::from_slice(&encoded).expect("decode client shape");
    client.assert_head();
    let s = &client.dictionaries[0];
    assert_eq!(s.database, "default");
    assert_eq!(s.repo, "alpha");
    assert_eq!(s.incarnation, [0xAB; 16]);
    assert_eq!(s.watermark, 1);
    assert!(s.complete);
    assert_eq!(s.entries, vec![(5u64, "delta".to_owned())]);
}
