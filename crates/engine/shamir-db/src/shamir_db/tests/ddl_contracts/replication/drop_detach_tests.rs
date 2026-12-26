//! Finding 1 regression: BOTH drop forms (confirmed and unconfirmed) route
//! last-owner detachment through the SAME serialized receipt-worker `Abandon`
//! job. A Prepared commit that fails BETWEEN `on_staged` (guards armed) and
//! its atomic commit — sticky `Phase::PreparedStaged` injection — parks the
//! armed guards with NO receipt pointer and NO reservation, a state only the
//! parked guards witness. The unconfirmed DROP's worker-job preflight refuses
//! with the typed `replication_destination_quarantined` and keeps the
//! binding; the confirmed DROP fails reopen (unresolved parked guards cannot
//! be certified) and the ambiguous state survives untouched.
#![cfg(all(unix, feature = "fjall"))]

use std::sync::atomic::Ordering;
use std::sync::Arc;

use shamir_engine::meta::repl::bookmark_v3::load_bookmark_v3;
use shamir_engine::meta::repo_identity::RepoIdentity;
use shamir_engine::repo::{
    BoxRepoFactory, RepoFactory, RepoInstance, SeedImageWriter, SeedReceipt, SeedTable,
};
use shamir_engine::tx::apply_replicated::follower_durability::test_seam::{self, Phase};
use shamir_engine::tx::{apply_replicated_batch, ApplyPolicy, ReplicatedEvent};
use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl::{
    drop_subscription, paused_subscription, repl_scope, replication_profile,
};
use shamir_query_types::admin::{ReplDirection, ReplMode};
use shamir_storage::error::DbError;
use shamir_tx::changefeed::cold;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::{InnerValue, QueryValue};
use tokio::runtime::{Builder, Runtime};

use crate::{ShamirDb, SystemStoreConfig};

fn runtime() -> Runtime {
    Builder::new_current_thread().enable_all().build().unwrap()
}

fn sticky_receipt(repo_name: &str) -> SeedReceipt {
    SeedReceipt {
        artifact_digest: "a".repeat(64),
        source_db: "app".into(),
        source_repo: repo_name.into(),
        source_identity: RepoIdentity {
            lineage_id: [7; 16],
            history_epoch: 1,
        },
        schema_digest: "b".repeat(64),
        source_version: 73,
        local_baseline: 1,
    }
}

fn put_event(value: &str, record: RecordId, leader_version: u64) -> shamir_tx::ChangelogEvent {
    let mut tx = shamir_tx::TxContext::new(
        shamir_tx::TxId::new(1),
        0,
        0,
        shamir_tx::IsolationLevel::Snapshot,
    );
    tx.set_actor(shamir_types::access::Actor::User(42));
    let data_store: std::sync::Arc<dyn shamir_storage::types::Store> =
        std::sync::Arc::new(shamir_storage::storage_in_memory::InMemoryStore::new());
    let body = InnerValue::Str(value.into()).to_bytes().unwrap();
    tx.ensure_table_staging(
        shamir_engine::table::table_manager::table_token_for("items"),
        "items",
        data_store,
    )
    .set(record.to_bytes().into(), body);
    shamir_tx::project_event(&tx, "leader", leader_version).unwrap()
}

#[test]
fn unconfirmed_drop_refuses_staged_prepared_failure_via_worker_job() {
    let root = tempfile::tempdir().unwrap();
    let image = root.path().join("image");
    let catalogue = root.path().join("shamir_db_meta.redb");
    std::fs::create_dir(&image).unwrap();
    // Production designation (`install/staging.rs::fresh`).
    std::fs::write(image.join(".seed-install"), b"SEED-3").unwrap();

    // Stage the seed image on RAW Fjall and register it (normal boot path).
    let rt = runtime();
    rt.block_on(async {
        let home = ShamirDb::init(SystemStoreConfig::Fjall(catalogue.clone()))
            .await
            .unwrap();
        let backing = BoxRepoFactory::fjall_raw(&image).create().await.unwrap();
        let instance = RepoInstance::new("ambig".into(), backing, Vec::new());
        let writer = SeedImageWriter::begin(
            instance.clone(),
            sticky_receipt("ambig"),
            vec![SeedTable {
                name: "items".into(),
                live_records: 0,
            }],
        )
        .await
        .unwrap();
        let store = home
            .prepare_seed_schema(
                &instance,
                "app",
                "ambig",
                &[("items".into(), QueryValue::Null, 0)],
            )
            .await
            .unwrap();
        writer.finish(std::slice::from_ref(&store)).await.unwrap();
        home.register_seed_image(&instance, &sticky_receipt("ambig"), &image)
            .await
            .unwrap();
        instance.stop_journal_writer_for_test().await.unwrap();
    });
    drop(rt);

    let rt = runtime();
    rt.block_on(async {
        let home = ShamirDb::init(SystemStoreConfig::Fjall(catalogue))
            .await
            .unwrap();
        let mut b = Batch::new();
        b.id(1);
        b.op(
            "crp",
            replication_profile("prof_ambig").stream(
                repl_scope("app").repo("ambig").build(),
                ReplDirection::Pull,
                ReplMode::ReadOnly,
            ),
        );
        b.op(
            "cs",
            paused_subscription("sub_ambig", "tcp://leader:9000", "pub", "prof_ambig"),
        );
        home.execute("app", &b.try_build().expect("batch encoding"))
            .await
            .expect("create profile and paused subscription");
        let repo = home
            .get_db("app")
            .and_then(|db| db.get_repo("ambig"))
            .expect("seeded repo reopens");

        // Sticky injection AFTER on_staged, immediately BEFORE the Prepared
        // commit: the guards arm, the commit never lands, the pipeline parks
        // them (submitted=true) with NO pointer and NO reservation.
        let hook = Arc::new(test_seam::Hook::default());
        *hook.fail_after.lock().unwrap() = Some(Phase::PreparedStaged);
        hook.fail_after_sticky.store(true, Ordering::Release);
        test_seam::install("ambig", Arc::clone(&hook));
        let event = ReplicatedEvent {
            event: put_event("late", RecordId([3u8; 16]), 74),
            field_bindings: Vec::new(),
        };
        let error = apply_replicated_batch(
            repo.core(),
            std::slice::from_ref(&event),
            73,
            ApplyPolicy::Trusted,
        )
        .await
        .unwrap_err();
        test_seam::remove("ambig");
        assert!(
            matches!(&error, DbError::Storage(message) if message == "injected"),
            "the injected Storage failure must surface, got {error:?}"
        );
        // The ambiguity, proven: bookmark unchanged, NO outstanding receipt
        // pointer, NO reservation — only the parked armed guards witness it.
        assert_eq!(repo.replication_bookmark().await.unwrap(), 73);
        let info = repo.tx_info_store().await.unwrap();
        let v3 = load_bookmark_v3(&info)
            .await
            .unwrap()
            .expect("v3 provenance present");
        assert!(
            v3.outstanding_receipt.is_none(),
            "a staged-but-uncommitted batch records NO receipt pointer"
        );
        assert!(
            !repo.write_domain().has_outstanding_reservation(),
            "no reservation without an outstanding pointer"
        );
        drop(info);
        assert_eq!(
            repo.core()
                .receipt_worker()
                .map(|lease| lease.parked_count()),
            Some(1),
            "the armed guards of the failed staged commit are parked"
        );
        // Floor proof: the batch ALLOCATED local version 2 but published
        // NOTHING — visible and durable stay at the seeded baseline 1.
        let gate = repo.tx_gate().await.unwrap();
        assert_eq!(gate.version_allocation_high_water_mark(), 2);
        assert_eq!(gate.visible_floor(), 1);
        assert_eq!(gate.durable_watermark(), 1);

        // Unconfirmed DROP: refused through the SAME worker job — the typed
        // quarantine code, the binding kept, the ambiguity untouched.
        let mut b = Batch::new();
        b.id(2);
        b.op(
            "drop",
            drop_subscription("sub_ambig")
                .hmac("test")
                .build()
                .expect("build op"),
        );
        let err = home
            .execute("app", &b.try_build().expect("batch encoding"))
            .await
            .expect_err("unconfirmed DROP of an ambiguous destination is refused");
        assert_eq!(
            err.code(),
            Some("replication_destination_quarantined"),
            "{err}"
        );
        assert!(
            home.read_subscription_row("sub_ambig")
                .await
                .unwrap()
                .is_some(),
            "the refused DROP must keep the subscription binding"
        );
        let info = repo.tx_info_store().await.unwrap();
        assert!(
            load_bookmark_v3(&info).await.unwrap().is_some(),
            "the refusal must not retire the v3 provenance"
        );
        drop(info);
        assert_eq!(
            repo.core()
                .receipt_worker()
                .map(|lease| lease.parked_count()),
            Some(1),
            "the refusal must leave the parked guards intact"
        );
        assert_eq!(gate.version_allocation_high_water_mark(), 2);
        assert_eq!(gate.visible_floor(), 1);
        assert_eq!(gate.durable_watermark(), 1);

        // Confirmed DROP: the SAME job, confirmed mode — the parked guards
        // are unresolved (never certified), so retirement refuses reopen and
        // the row is NOT deleted (the failure precedes the catalogue delete).
        let mut b = Batch::new();
        b.id(3);
        b.op(
            "drop",
            drop_subscription("sub_ambig")
                .hmac("test")
                .confirm_quarantine()
                .build()
                .expect("build op"),
        );
        let err = home
            .execute("app", &b.try_build().expect("batch encoding"))
            .await
            .expect_err("confirmed DROP fails reopen on unresolved parked guards");
        assert!(err.to_string().contains("reopen"), "{err}");
        assert!(
            home.read_subscription_row("sub_ambig")
                .await
                .unwrap()
                .is_some(),
            "the failed confirmed DROP must keep the row"
        );
        let info = repo.tx_info_store().await.unwrap();
        assert!(
            load_bookmark_v3(&info).await.unwrap().is_some(),
            "the ambiguous v3 provenance survives for reopen"
        );
        drop(info);
        assert!(
            repo.get_table("items")
                .await
                .unwrap()
                .get(RecordId([3u8; 16]))
                .await
                .is_err(),
            "the never-committed batch's record must stay invisible"
        );
    });
}

/// Finding 3 regression: a proven-unwritten pre-submission allocation
/// (sticky `Phase::BeforePrepared` exhaustion — the chunk NEVER reached its
/// Prepared atomic commit) records DURABLE exact per-version proof
/// (atomically with a non-regressing `LastCommittedVersion` floor at the
/// allocated version, so the id is never reused). The confirmed DROP's
/// abandonment certifies the hole from the proof (the old terminal-missing
/// exception is gone), retires the provenance, and the REOPEN serves the
/// exact journal: version 2 and 4 present, the seed gap [1,1] preserved,
/// and NO event at version 3. No ordinary write happens between detach and
/// reopen, so the oracle cannot manufacture an unrelated gap.
#[test]
fn before_prepared_retry_reopen_serves_exact_versions_from_durable_proof() {
    let root = tempfile::tempdir().unwrap();
    let image = root.path().join("image");
    let catalogue = root.path().join("shamir_db_meta.redb");
    std::fs::create_dir(&image).unwrap();
    std::fs::write(image.join(".seed-install"), b"SEED-3").unwrap();

    // Stage the seed image: local baseline 1 is the established seed gap.
    let rt = runtime();
    rt.block_on(async {
        let home = ShamirDb::init(SystemStoreConfig::Fjall(catalogue.clone()))
            .await
            .unwrap();
        let backing = BoxRepoFactory::fjall_raw(&image).create().await.unwrap();
        let instance = RepoInstance::new("gap".into(), backing, Vec::new());
        let writer = SeedImageWriter::begin(
            instance.clone(),
            sticky_receipt("gap"),
            vec![SeedTable {
                name: "items".into(),
                live_records: 0,
            }],
        )
        .await
        .unwrap();
        let store = home
            .prepare_seed_schema(
                &instance,
                "app",
                "gap",
                &[("items".into(), QueryValue::Null, 0)],
            )
            .await
            .unwrap();
        writer.finish(std::slice::from_ref(&store)).await.unwrap();
        home.register_seed_image(&instance, &sticky_receipt("gap"), &image)
            .await
            .unwrap();
        instance.stop_journal_writer_for_test().await.unwrap();
    });
    drop(rt);

    let rt = runtime();
    let (raw2, raw4) = rt.block_on(async {
        let home = ShamirDb::init(SystemStoreConfig::Fjall(catalogue.clone()))
            .await
            .unwrap();
        let mut b = Batch::new();
        b.id(1);
        b.op(
            "crp",
            replication_profile("prof_gap").stream(
                repl_scope("app").repo("gap").build(),
                shamir_query_types::admin::ReplDirection::Pull,
                shamir_query_types::admin::ReplMode::ReadOnly,
            ),
        );
        b.op(
            "cs",
            paused_subscription("sub_gap", "tcp://leader:9000", "pub", "prof_gap"),
        );
        home.execute("app", &b.try_build().expect("batch encoding"))
            .await
            .expect("create profile and paused subscription");
        let repo = home
            .get_db("app")
            .and_then(|db| db.get_repo("gap"))
            .expect("seeded repo reopens");

        // v74 applies cleanly at local version 2.
        let first = ReplicatedEvent {
            event: put_event("hello", RecordId([2u8; 16]), 74),
            field_bindings: Vec::new(),
        };
        let outcome = apply_replicated_batch(
            repo.core(),
            std::slice::from_ref(&first),
            73,
            ApplyPolicy::Trusted,
        )
        .await
        .unwrap();
        assert_eq!(
            outcome,
            shamir_engine::tx::ApplyOutcome::Applied { local_version: 2 }
        );

        // Sticky BeforePrepared exhaustion at version 3: the chunk never
        // staged its Prepared commit — proven unwritten.
        let hook = Arc::new(test_seam::Hook::default());
        *hook.fail_after.lock().unwrap() = Some(Phase::BeforePrepared);
        hook.fail_after_sticky.store(true, Ordering::Release);
        test_seam::install("gap", Arc::clone(&hook));
        let failed = ReplicatedEvent {
            event: put_event("never", RecordId([3u8; 16]), 75),
            field_bindings: Vec::new(),
        };
        let error = apply_replicated_batch(
            repo.core(),
            std::slice::from_ref(&failed),
            74,
            ApplyPolicy::Trusted,
        )
        .await
        .unwrap_err();
        test_seam::remove("gap");
        assert!(
            matches!(&error, DbError::Storage(message) if message == "injected"),
            "the injected Storage failure must surface, got {error:?}"
        );
        // Version 3 was allocated and settled as aborted — unwritten.
        let gate = repo.tx_gate().await.unwrap();
        assert_eq!(gate.version_allocation_high_water_mark(), 3);
        assert_eq!(gate.visible_floor(), 3);
        assert_eq!(gate.durable_watermark(), 3);
        assert!(
            repo.get_table("items")
                .await
                .unwrap()
                .get(RecordId([3u8; 16]))
                .await
                .is_err(),
            "version 3 never staged — no record"
        );

        // Retry at version 4 (v75 re-offered after the aborted 3).
        let retry = ReplicatedEvent {
            event: put_event("late", RecordId([4u8; 16]), 75),
            field_bindings: Vec::new(),
        };
        let outcome = apply_replicated_batch(
            repo.core(),
            std::slice::from_ref(&retry),
            74,
            ApplyPolicy::Trusted,
        )
        .await
        .unwrap();
        assert_eq!(
            outcome,
            shamir_engine::tx::ApplyOutcome::Applied { local_version: 4 }
        );
        assert_eq!(
            repo.get_table("items")
                .await
                .unwrap()
                .get(RecordId([4u8; 16]))
                .await
                .unwrap(),
            InnerValue::Str("late".into()),
            "the retried event's record must be applied at version 4"
        );

        // Capture the exact journal key/value bytes for events 2 and 4 —
        // the reopen below must serve byte-identical records at the exact
        // keys (`version_key(version)` BE).
        let journal = repo.core().follower_journal_store().await.unwrap();
        let key_of = |version| {
            shamir_storage::types::RecordKey::from_slice(&shamir_tx::version_key(version))
        };
        let raw2 = journal.get(key_of(2)).await.expect("read key 2");
        let raw4 = journal.get(key_of(4)).await.expect("read key 4");

        // NEGATIVE (unexplained missing journal event): delete version 2's
        // journal event. A hole WITHOUT proof must fail the confirmed DROP
        // closed and keep the row AND the seed provenance; the restore
        // repairs it.
        let saved = cold::read_event(journal.as_ref(), 2)
            .await
            .expect("read event 2")
            .expect("event 2 must be journaled");
        cold::delete_event(journal.as_ref(), 2)
            .await
            .expect("delete event 2");
        let mut b = Batch::new();
        b.id(2);
        b.op(
            "drop",
            drop_subscription("sub_gap")
                .hmac("test")
                .confirm_quarantine()
                .build()
                .expect("build op"),
        );
        home.execute("app", &b.try_build().expect("batch encoding"))
            .await
            .expect_err("an unexplained journal hole must fail the DROP closed");
        // Behavioral preservation: the row AND the follower provenance
        // survive the failed drop.
        assert!(
            home.read_subscription_row("sub_gap")
                .await
                .unwrap()
                .is_some(),
            "the failed DROP must keep the row"
        );
        let info = repo.tx_info_store().await.unwrap();
        assert!(
            load_bookmark_v3(&info).await.unwrap().is_some(),
            "the failed DROP must keep the v3 provenance"
        );
        drop(info);
        cold::put_event_if_missing(journal.as_ref(), &saved)
            .await
            .expect("restore event 2");

        // Quarantine exactly like the supervisor's terminal arm, THEN the
        // confirmed DROP: the abandonment certifies the proven-unwritten
        // hole from the DURABLE proof (no unexplained-hole refusal) and
        // retires the v3 provenance.
        home.mark_subscription_resync_required("sub_gap", 100, 74)
            .await
            .unwrap();
        let mut b = Batch::new();
        b.id(3);
        b.op(
            "drop",
            drop_subscription("sub_gap")
                .hmac("test")
                .confirm_quarantine()
                .build()
                .expect("build op"),
        );
        home.execute("app", &b.try_build().expect("batch encoding"))
            .await
            .expect("confirmed DROP must retire through the proof");
        let info = repo.tx_info_store().await.unwrap();
        assert!(
            load_bookmark_v3(&info).await.unwrap().is_none(),
            "the abandonment must retire the v3 provenance"
        );
        (raw2, raw4)
    });
    drop(rt);

    // Reopen: NO ordinary write between detach and reopen — the journal
    // oracle must serve the exact evidence: versions {2, 4}, the seed gap
    // [1,1] preserved, NO event at version 3.
    let rt = runtime();
    rt.block_on(async {
        let home = ShamirDb::init(SystemStoreConfig::Fjall(catalogue.clone()))
            .await
            .unwrap();
        let repo = home
            .get_db("app")
            .and_then(|db| db.get_repo("gap"))
            .expect("detached repo reopens");
        let items = repo.get_table("items").await.unwrap();
        assert_eq!(
            items.get(RecordId([2u8; 16])).await.unwrap(),
            InnerValue::Str("hello".into()),
            "version 2 survives the retirement"
        );
        assert_eq!(
            items.get(RecordId([4u8; 16])).await.unwrap(),
            InnerValue::Str("late".into()),
            "version 4 survives the retirement"
        );
        let read = home
            .read_changelog_bounded("app", "gap", 0, 10)
            .await
            .expect("journal read after reopen")
            .expect("journal read must be Some")
            .read;
        // EXACT evidence: versions [2, 4] and nothing else; the gap
        // interval is [1,1] only (gap_at from 0), and a read starting at 2
        // must NOT report its cursor gap at 2 (version 2 exists).
        let versions: Vec<_> = read
            .events
            .iter()
            .map(|event| event.commit_version)
            .collect();
        assert_eq!(versions, vec![2u64, 4], "exact journal versions [2,4]");
        assert_eq!(read.gap_at, Some(1), "the only gap starts at version 1");
        let read_from_2 = home
            .read_changelog_bounded("app", "gap", 2, 10)
            .await
            .expect("journal read from 2")
            .expect("journal read must be Some")
            .read;
        assert_eq!(
            read_from_2.gap_at, None,
            "versions 2 and 4 exist — no gap from 2 (the proven-unwritten 3 \
             is certified, not a read gap)"
        );
        // Exact event payloads: exactly two events whose commit versions
        // pair with the applied record payloads asserted via the table
        // reads above (id [2;16] "hello", id [4;16] "late").
        assert_eq!(read.events.len(), 2);
        // The persisted certified-gap interval is EXACTLY the seed gap
        // [1,1]; the proven-unwritten 3 crossed via durable proof is part
        // of the clean horizon, not a live read gap.
        let feed = repo.core().changefeed().await.unwrap().feed;
        assert_eq!(
            feed.certified_gap_interval(),
            Some((1, 1)),
            "only the seed gap [1,1] stays certified-open"
        );
        // Byte-exact durability: the persisted journal records at the
        // exact `version_key` keys equal the bytes captured before the
        // drop — nothing was rewritten or fabricated.
        let journal = repo.core().follower_journal_store().await.unwrap();
        let key_of = |version| {
            shamir_storage::types::RecordKey::from_slice(&shamir_tx::version_key(version))
        };
        assert_eq!(journal.get(key_of(2)).await.unwrap(), raw2);
        assert_eq!(journal.get(key_of(4)).await.unwrap(), raw4);
    });
}
