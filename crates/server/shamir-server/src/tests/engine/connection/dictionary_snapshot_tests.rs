//! Authorization-time repo dictionary snapshot reader tests
//! (field-id-dictionary-delivery §5; lane 2 / task #2333).
//!
//! Exercises `DictionarySnapshotService` directly against a real in-memory
//! `ShamirDb` (same harness style as
//! `crate::engine::db_handler::tests::misc::p1064_ddl_op_status_acl_tests`):
//! alice owns db `app` with repo `main`; bob is an unrelated non-owner.
//! Proves: (1) an authorized repo yields one snapshot carrying the
//! admission-bound incarnation, the contiguous watermark and id-sorted
//! entries; (2) unauthorized repos are skipped with no existence leak;
//! (3) an empty dictionary is `complete=true, W=0`; (4) budget overflow
//! degrades to `complete=false` with `Inc`/`W` still accurate (never
//! truncate-and-claim); (5) a mid-session chmod grant is learned only at
//! the NEXT `snapshots_for` call — the service is stateless, nothing is
//! pushed, and a right on one table counts; (6) the snapshots of one reply never exceed the budget, and the
//! budget leaves the grant envelope its room.

use std::sync::Arc;
use std::time::Duration;

use shamir_connect::common::credential::UserPublicKey;
use shamir_connect::common::handle::{
    ConnectionNonce, Generation, GenerationNonce, SessionHandle, SessionIdentity,
};
use shamir_connect::common::types::limits::{MAX_PRE_AUTH_FRAME, USERNAME_MAX_BYTES};
use shamir_connect::common::wire::RepoDictionarySnapshot;
use shamir_connect::frames::key_login::KeyLoginGrantFrame;
use shamir_connect::frames::session::SessionGrant;
use shamir_db::access::{principal64, Actor, ResourceMeta, ResourcePath};
use shamir_db::engine::repo::{BoxRepoFactory, RepoConfig, RepoInstance};
use shamir_db::engine::table::TableConfig;
use shamir_db::ShamirDb;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl;
use shamir_query_types::admin::ResourceRef;
use shamir_transport_tcp::MAX_FRAME_SIZE_DEFAULT;
use shamir_types::core::interner::{InternerQuota, MAX_REGISTRATION_NAME_BYTES};

use crate::db_handler::{
    DictionarySnapshotService, DICTIONARY_FRAME_BUDGET, GRANT_ENVELOPE_RESERVE_BYTES,
};

/// Generous per-call bound (hang detector; slow Windows runner).
const CALL_TIMEOUT: Duration = Duration::from_secs(120);

/// The transport post-auth frame cap (the budget the server passes at auth).
const LARGE_BUDGET: usize = MAX_FRAME_SIZE_DEFAULT;

fn alice() -> Actor {
    Actor::User(principal64([0xAB; 16]))
}

fn bob() -> Actor {
    Actor::User(principal64([0xCD; 16]))
}

/// In-memory `ShamirDb` with db `app` owned by alice and repo `main`.
async fn fixture() -> Arc<ShamirDb> {
    let shamir = tokio::time::timeout(CALL_TIMEOUT, ShamirDb::init_memory())
        .await
        .expect("init must complete within the 120s bound")
        .expect("init shamir");
    tokio::time::timeout(CALL_TIMEOUT, shamir.create_db_as("app", alice()))
        .await
        .expect("create_db must complete within the 120s bound")
        .expect("create_db");
    let cfg = RepoConfig::new("main", BoxRepoFactory::in_memory());
    tokio::time::timeout(CALL_TIMEOUT, shamir.add_repo_as("app", cfg, alice()))
        .await
        .expect("add repo must complete within the 120s bound")
        .expect("add repo");
    Arc::new(shamir)
}

/// In-memory `ShamirDb` with db `app` owned by alice and repo `main`,
/// published directly with an explicit interner quota. Its table has no store
/// id: an engine-registered repo without any is closed as half-created.
async fn fixture_with_quota(quota: InternerQuota) -> Arc<ShamirDb> {
    let shamir = tokio::time::timeout(CALL_TIMEOUT, ShamirDb::init_memory())
        .await
        .expect("init must complete within the 120s bound")
        .expect("init shamir");
    let db = tokio::time::timeout(CALL_TIMEOUT, shamir.create_db_as("app", alice()))
        .await
        .expect("create_db must complete within the 120s bound")
        .expect("create_db");
    let instance = tokio::time::timeout(
        CALL_TIMEOUT,
        RepoInstance::from_factory_with_interner_quota_for_test(
            "main".to_string(),
            BoxRepoFactory::in_memory(),
            vec![TableConfig::new("t")],
            quota,
        ),
    )
    .await
    .expect("repo construction must complete within the 120s bound")
    .expect("build repo instance");
    let permit = tokio::time::timeout(CALL_TIMEOUT, instance.write_domain().admit())
        .await
        .expect("admit must complete within the 120s bound")
        .expect("admit repo");
    db.publish_repo_admitted(instance, &permit)
        .expect("publish repo admitted");
    drop(permit);
    Arc::new(shamir)
}

/// Intern `names` into `app.main`'s live interner (idempotent admin path);
/// returns the admission-bound dictionary fence's incarnation.
async fn intern(shamir: &ShamirDb, names: &[&str]) -> [u8; 16] {
    intern_into(shamir, "main", names).await
}

/// [`intern`] for any repo of `app`.
async fn intern_into(shamir: &ShamirDb, repo_name: &str, names: &[&str]) -> [u8; 16] {
    let repo = shamir
        .get_db("app")
        .expect("db exists")
        .get_repo(repo_name)
        .expect("repo exists");
    let permit = repo.write_domain().admit().await.expect("admit");
    let fence = repo
        .dictionary_incarnation_admitted(&permit)
        .await
        .expect("fence");
    let mgr = repo.repo_interner().await.expect("interner manager");
    let interner = mgr.get().await.expect("interner");
    for name in names {
        let _ = interner.touch_ind(*name);
    }
    drop(mgr);
    fence.incarnation
}

/// Read-only snapshots for `actor` under `budget`.
async fn snapshots(
    shamir: &Arc<ShamirDb>,
    actor: &Actor,
    budget: usize,
) -> Vec<shamir_connect::common::wire::RepoDictionarySnapshot> {
    let service = DictionarySnapshotService::new(Arc::clone(shamir));
    tokio::time::timeout(CALL_TIMEOUT, service.snapshots_for(actor, budget))
        .await
        .expect("snapshots_for must complete within the 120s bound")
}

/// Exact wire bytes of one snapshot.
fn wire_len(snapshot: &RepoDictionarySnapshot) -> usize {
    rmp_serde::to_vec(snapshot).expect("encode snapshot").len()
}

/// #2333 / §5: an authorized repo produces exactly one snapshot whose
/// incarnation is the admitted fence value, whose watermark is the
/// contiguous entry count (2), and whose entries are id-ascending and
/// carry the interned names.
#[tokio::test]
async fn authorized_repo_snapshot_carries_incarnation_watermark_and_sorted_entries() {
    let shamir = fixture().await;
    let inc = intern(&shamir, &["alpha", "beta"]).await;
    assert_ne!(inc, [0u8; 16], "incarnation must be nonzero");

    let out = snapshots(&shamir, &alice(), LARGE_BUDGET).await;
    assert_eq!(out.len(), 1, "exactly one authorized repo snapshot");
    let snap = &out[0];
    assert_eq!(snap.database, "app");
    assert_eq!(snap.repo, "main");
    assert!(snap.complete);
    assert_eq!(snap.watermark, 2);
    assert_eq!(snap.incarnation, inc);
    assert_eq!(snap.entries.len(), 2);
    let ids: Vec<u64> = snap.entries.iter().map(|(id, _)| *id).collect();
    let mut sorted = ids.clone();
    sorted.sort_unstable();
    assert_eq!(ids, sorted, "entries must be id-ascending");
    let names: Vec<&str> = snap.entries.iter().map(|(_, n)| n.as_str()).collect();
    assert!(names.contains(&"alpha"));
    assert!(names.contains(&"beta"));
}

/// #2333 ACL semantics: bob reads NOTHING (both repos unauthorized), so
/// the snapshot set is EMPTY — the reply must not leak the existence of
/// `main` (readable by alice) nor of the second repo `closed`.
#[tokio::test]
async fn unauthorized_repo_is_absent_with_no_existence_leak() {
    let shamir = fixture().await;
    let cfg = RepoConfig::new("closed", BoxRepoFactory::in_memory());
    tokio::time::timeout(CALL_TIMEOUT, shamir.add_repo_as("app", cfg, alice()))
        .await
        .expect("add repo must complete within the 120s bound")
        .expect("add closed repo");
    let _ = intern(&shamir, &["secret"]).await;

    let out = snapshots(&shamir, &bob(), LARGE_BUDGET).await;
    assert!(
        out.is_empty(),
        "bob owns nothing: no snapshot may be emitted for ANY repo (no existence leak)"
    );
}

/// §5 degenerate case: a repo whose dictionary is empty still emits a
/// snapshot, marked `complete=true` with watermark 0 and no entries, and
/// the incarnation equals the admitted fence (nonzero).
#[tokio::test]
async fn empty_dictionary_is_complete_true_with_zero_watermark() {
    let shamir = fixture().await;
    let inc = intern(&shamir, &[]).await;
    assert_ne!(
        inc, [0u8; 16],
        "incarnation must be nonzero even when empty"
    );

    let out = snapshots(&shamir, &alice(), LARGE_BUDGET).await;
    assert_eq!(out.len(), 1);
    let snap = &out[0];
    assert!(snap.complete);
    assert_eq!(snap.watermark, 0);
    assert!(snap.entries.is_empty());
    assert_eq!(snap.incarnation, inc);
}

/// §1 budget rule: when the reply budget cannot hold the entry list the
/// snapshot degrades to `complete=false, entries=[]` while `Inc` and `W`
/// stay ACCURATE (never truncate-and-claim completeness); with the real
/// frame budget the same repo is `complete=true`. A budget below the header
/// sends nothing.
#[tokio::test]
async fn budget_overflow_sets_complete_false_and_keeps_inc_accurate() {
    let shamir = fixture().await;
    let inc = intern(&shamir, &["alpha", "beta"]).await;

    let large = snapshots(&shamir, &alice(), LARGE_BUDGET).await;
    assert_eq!(large.len(), 1);
    assert!(large[0].complete, "real budget carries the full entry list");
    assert_eq!(large[0].entries.len(), 2);

    assert!(snapshots(&shamir, &alice(), 8).await.is_empty());

    let tiny = snapshots(&shamir, &alice(), wire_len(&large[0]) - 1).await;
    assert_eq!(tiny.len(), 1);
    assert!(
        !tiny[0].complete,
        "tiny budget must mark the snapshot incomplete"
    );
    assert!(
        tiny[0].entries.is_empty(),
        "incomplete snapshot omits entries"
    );
    assert_eq!(tiny[0].incarnation, inc, "Inc stays accurate");
    assert_eq!(tiny[0].watermark, 2, "W stays accurate");
}

/// The snapshots of one reply never exceed the budget: every repo's header is
/// reserved before an entry list is fitted, so a `complete=false` snapshot
/// never lands on a frame an earlier repo has already filled.
#[tokio::test]
async fn budget_bounds_the_total_with_the_incomplete_headers() {
    let shamir = fixture().await;
    let cfg = RepoConfig::new("side", BoxRepoFactory::in_memory());
    tokio::time::timeout(CALL_TIMEOUT, shamir.add_repo_as("app", cfg, alice()))
        .await
        .expect("add repo must complete within the 120s bound")
        .expect("add side repo");
    let _ = intern(&shamir, &["alpha", "beta"]).await;
    let _ = intern_into(&shamir, "side", &["alpha", "beta"]).await;

    let both = snapshots(&shamir, &alice(), LARGE_BUDGET).await;
    assert_eq!(both.len(), 2);
    let full: usize = both.iter().map(wire_len).sum();
    for budget in 0..=full {
        let out = snapshots(&shamir, &alice(), budget).await;
        let total: usize = out.iter().map(wire_len).sum();
        assert!(total <= budget, "budget {budget}: {total} snapshot bytes");
    }

    let exact = snapshots(&shamir, &alice(), full).await;
    assert_eq!(exact.iter().filter(|s| s.complete).count(), 2);
    let short = snapshots(&shamir, &alice(), full - 1).await;
    assert_eq!(short.len(), 2, "both repos are still announced");
    assert_eq!(short.iter().filter(|s| s.complete).count(), 1);
}

/// The budget leaves room for the widest grant envelope: a key-login grant
/// echoing a hello as large as the pre-login frame allows.
#[test]
fn budgeted_dictionaries_fit_the_largest_grant_envelope() {
    const KID_MAX_BYTES: usize = 64;
    let frame = KeyLoginGrantFrame {
        username: "u".repeat(USERNAME_MAX_BYTES),
        kid: "k".repeat(KID_MAX_BYTES),
        session_signing_key: UserPublicKey::from_bytes([1; 32]),
        audience: "a".repeat(MAX_PRE_AUTH_FRAME - USERNAME_MAX_BYTES - KID_MAX_BYTES),
        server_identity_key: [2; 32],
        server_identity_version: u64::MAX,
        challenge_transcript_hash: [3; 32],
        receipt_sig: [4; 64],
        session: SessionGrant {
            internal_identity: SessionIdentity::from_bytes([5; 32]),
            handle: SessionHandle::from_bytes([6; 32]),
            generation: Generation::from_u64(u64::MAX),
            generation_nonce: GenerationNonce::from_bytes([7; 32]),
            connection_nonce: ConnectionNonce::from_bytes([8; 32]),
            expires_at_ns: u64::MAX,
            server_query_version: u8::MAX,
            server_min_query_version: Some(u8::MAX),
            dictionaries: Vec::new(),
        },
    };
    let envelope = frame.encode().expect("encode grant").len();
    // The empty dictionaries array takes one byte, a full one up to five.
    assert!(envelope - 1 + 5 <= GRANT_ENVELOPE_RESERVE_BYTES);
    assert_eq!(
        DICTIONARY_FRAME_BUDGET + GRANT_ENVELOPE_RESERVE_BYTES,
        MAX_FRAME_SIZE_DEFAULT
    );
}

/// A right on one table of a repository bob may only traverse gives him its
/// dictionary; a repository without such a table stays absent.
#[tokio::test]
async fn a_table_right_gives_the_repository_snapshot() {
    let shamir = fixture().await;
    let cfg = RepoConfig::new("closed", BoxRepoFactory::in_memory());
    shamir
        .add_repo_as("app", cfg, alice())
        .await
        .expect("add closed repo");
    shamir
        .add_table("app", "main", "t", false)
        .await
        .expect("add table");
    let _ = intern(&shamir, &["alpha"]).await;
    let _ = intern_into(&shamir, "closed", &["hidden"]).await;
    assert!(snapshots(&shamir, &bob(), LARGE_BUDGET).await.is_empty());

    for (path, mode) in [
        (ResourcePath::database("app"), 0o701),
        (ResourcePath::store("app", "main"), 0o701),
        (ResourcePath::table("app", "main", "t"), 0o704),
    ] {
        let meta = ResourceMeta {
            owner: alice(),
            group: None,
            mode,
        };
        shamir.set_resource_meta(&path, &meta).await.expect("meta");
    }

    let out = snapshots(&shamir, &bob(), LARGE_BUDGET).await;
    assert_eq!(out.len(), 1, "only the repository of bob's table");
    assert_eq!(out[0].repo, "main");
    assert_eq!(out[0].watermark, 1);
}

/// §5 statelessness: a mid-session chmod grant on the store is NOT pushed
/// to bob — bob's snapshot set is empty before the grant and only gains
/// `app.main` when `snapshots_for` is called AGAIN after the grant (fresh
/// recomputation at authorization time, no server push).
#[tokio::test]
async fn mid_session_grant_is_not_pushed_until_next_snapshot_call() {
    let shamir = fixture().await;
    let _ = intern(&shamir, &["alpha", "beta"]).await;

    let before = snapshots(&shamir, &bob(), LARGE_BUDGET).await;
    assert!(
        before.is_empty(),
        "default store mode 0o751 denies Read to bob"
    );

    // POSIX traversal: reading `app.main` requires Execute on every
    // ancestor (`authorize_access`'s traversal check), and `create_db_as`
    // creates the database with Strategy-A private meta (0o700, no
    // Other-Execute). Open the traverse bit for Other on the database first
    // (no read bit: bob still cannot list `app`), then grant bob (mode
    // other) the Read bit on the app.main STORE, both executed as System —
    // the same batch-chmod mechanism as the p1064 fixture.
    let mut batch = Batch::new();
    batch.chmod(
        "database",
        ddl::chmod(
            ResourceRef::Database {
                database: "app".into(),
            },
            0o701,
        )
        .hmac("dict-snapshot-grant-traverse")
        .build()
        .expect("build chmod database"),
    );
    batch.chmod(
        "store",
        ddl::chmod(
            ResourceRef::Store {
                store: ["app".into(), "main".into()],
            },
            0o755,
        )
        .hmac("dict-snapshot-grant")
        .build()
        .expect("build chmod store"),
    );
    tokio::time::timeout(
        CALL_TIMEOUT,
        shamir.execute_as(Actor::System, "app", &batch.build()),
    )
    .await
    .expect("admin chmod must complete within the 120s bound")
    .expect("admin chmod must succeed");

    let after = snapshots(&shamir, &bob(), LARGE_BUDGET).await;
    assert_eq!(after.len(), 1, "fresh call after the grant sees app.main");
    assert_eq!(after[0].database, "app");
    assert_eq!(after[0].repo, "main");
    assert!(after[0].complete);
}

/// Max-length names fill a small repo quota exactly; the complete snapshot
/// fits the transport frame, encodes to the exact predicted budget, and
/// one byte less degrades to `complete=false` with accurate watermark.
#[tokio::test]
async fn max_length_names_at_repo_limits_snapshot_decodes_and_fits_frame_cap() {
    let max_name_len = shamir_connect::common::wire::dictionary_caps::MAX_NAME_BYTES;
    assert_eq!(max_name_len, MAX_REGISTRATION_NAME_BYTES);
    const COUNT: usize = 32;
    let shamir = fixture_with_quota(InternerQuota {
        max_names: COUNT as u64,
        max_bytes: (COUNT * max_name_len) as u64,
    })
    .await;
    let repo = shamir
        .get_db("app")
        .expect("db exists")
        .get_repo("main")
        .expect("repo exists");
    let mgr = repo.repo_interner().await.expect("interner manager");
    let interner = mgr.get().await.expect("interner");
    for index in 0..COUNT {
        let name = format!("{:0width$}", index, width = max_name_len);
        interner
            .touch_ind(name.as_str())
            .expect("max-length name must intern within quota");
    }
    let expected_usage = (COUNT as u64, (COUNT * max_name_len) as u64);
    assert_eq!(interner.quota_usage(), expected_usage);
    let extra = format!("{:0width$}", COUNT, width = max_name_len);
    assert!(
        interner.touch_ind(extra.as_str()).is_err(),
        "one more name must be refused at the repo quota"
    );
    assert_eq!(interner.quota_usage(), expected_usage);
    drop(mgr);

    let out = snapshots(&shamir, &alice(), LARGE_BUDGET).await;
    assert_eq!(out.len(), 1);
    let snap = &out[0];
    assert!(snap.complete);
    assert_eq!(snap.entries.len(), COUNT);
    assert!(
        snap.entries
            .iter()
            .all(|(_, name)| name.len() == max_name_len),
        "every entry keeps the maximum name length"
    );
    assert_eq!(snap.watermark, COUNT as u64);
    let encoded = rmp_serde::to_vec(snap).expect("encode snapshot");
    assert!(
        encoded.len() <= LARGE_BUDGET,
        "snapshot must fit the real frame budget"
    );
    let decoded = RepoDictionarySnapshot::from_msgpack(&encoded).expect("decode snapshot");
    assert_eq!(&decoded, snap);

    let exact_budget = encoded.len();
    let exact = snapshots(&shamir, &alice(), exact_budget).await;
    assert_eq!(exact.len(), 1);
    assert!(
        exact[0].complete,
        "the exact wire budget must carry the complete snapshot"
    );
    let exact_encoded = rmp_serde::to_vec(&exact[0]).expect("encode exact snapshot");
    assert_eq!(exact_encoded.len(), exact_budget);
    let exact_decoded =
        RepoDictionarySnapshot::from_msgpack(&exact_encoded).expect("decode exact snapshot");
    assert_eq!(exact_decoded, exact[0]);

    let small_budget = exact_budget - 1;
    let incomplete = snapshots(&shamir, &alice(), small_budget).await;
    assert_eq!(incomplete.len(), 1);
    assert!(!incomplete[0].complete);
    assert!(incomplete[0].entries.is_empty());
    assert_eq!(incomplete[0].watermark, COUNT as u64);
    let incomplete_encoded = rmp_serde::to_vec(&incomplete[0]).expect("encode incomplete snapshot");
    assert!(incomplete_encoded.len() <= small_budget);
    let incomplete_decoded =
        RepoDictionarySnapshot::from_msgpack(&incomplete_encoded).expect("decode incomplete");
    assert!(!incomplete_decoded.complete);
    assert!(incomplete_decoded.entries.is_empty());
}

/// String/entry header-width boundaries (31/32/255/256-byte names, 16
/// entries -> array16) track the exact wire budget: equality fits complete,
/// one byte less yields `complete=false`.
#[tokio::test]
async fn header_width_boundaries_track_exact_wire_budget() {
    let shamir = fixture().await;
    let mut names: Vec<String> = (0..16).map(|index| format!("field-{index:02}")).collect();
    names[0] = "a".repeat(31);
    names[1] = "b".repeat(32);
    names[2] = "c".repeat(255);
    names[3] = "d".repeat(256);
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    let _ = intern(&shamir, &refs).await;

    let out = snapshots(&shamir, &alice(), LARGE_BUDGET).await;
    assert_eq!(out.len(), 1);
    let snap = &out[0];
    assert!(snap.complete);
    assert_eq!(snap.entries.len(), 16);
    let encoded = rmp_serde::to_vec(snap).expect("encode snapshot");
    let decoded = RepoDictionarySnapshot::from_msgpack(&encoded).expect("decode snapshot");
    assert_eq!(&decoded, snap);

    let exact_budget = encoded.len();
    let exact = snapshots(&shamir, &alice(), exact_budget).await;
    assert_eq!(exact.len(), 1);
    assert!(exact[0].complete);
    let exact_encoded = rmp_serde::to_vec(&exact[0]).expect("encode exact snapshot");
    assert_eq!(exact_encoded.len(), exact_budget);
    let exact_decoded =
        RepoDictionarySnapshot::from_msgpack(&exact_encoded).expect("decode exact snapshot");
    assert_eq!(exact_decoded, exact[0]);

    let small = snapshots(&shamir, &alice(), exact_budget - 1).await;
    assert_eq!(small.len(), 1);
    assert!(!small[0].complete);
    assert!(small[0].entries.is_empty());
    let small_encoded = rmp_serde::to_vec(&small[0]).expect("encode incomplete snapshot");
    let small_decoded =
        RepoDictionarySnapshot::from_msgpack(&small_encoded).expect("decode incomplete snapshot");
    assert!(!small_decoded.complete);
    assert!(small_decoded.entries.is_empty());
}
