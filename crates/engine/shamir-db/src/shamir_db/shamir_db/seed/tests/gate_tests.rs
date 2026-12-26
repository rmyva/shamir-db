#![cfg(all(unix, feature = "fjall"))]

use std::sync::atomic::Ordering;
use std::sync::Arc;

use shamir_engine::meta::repl::bookmark_v3::load_bookmark_v3;
use shamir_engine::meta::repo_identity::RepoIdentity;
use shamir_engine::repo::{
    BoxRepoFactory, RepoFactory, RepoInstance, SeedImageWriter, SeedInstallState, SeedReceipt,
    SeedTable,
};
use shamir_engine::table::table_manager::table_token_for;
use shamir_engine::tx::apply_replicated::follower_durability::test_seam::{self, Phase};
use shamir_engine::tx::{apply_replicated_batch, ApplyOutcome, ApplyPolicy, ReplicatedEvent};
use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl::{
    drop_subscription, paused_subscription, repl_scope, replication_profile,
};
use shamir_query_builder::doc;
use shamir_storage::error::DbError;
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::{Repo, Store};
use shamir_tx::{project_event, IsolationLevel, TxContext, TxId};
use shamir_types::access::Actor as WireActor;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;
use shamir_types::types::value::QueryValue;
use tokio::runtime::{Builder, Runtime};

use crate::access::{Actor, ResourceMeta};
use crate::{ShamirDb, SystemStoreConfig};

fn runtime() -> Runtime {
    Builder::new_current_thread().enable_all().build().unwrap()
}

fn receipt() -> SeedReceipt {
    SeedReceipt {
        artifact_digest: "a".repeat(64),
        source_db: "app".into(),
        source_repo: "main".into(),
        source_identity: RepoIdentity {
            lineage_id: [7; 16],
            history_epoch: 1,
        },
        schema_digest: "b".repeat(64),
        source_version: 73,
        local_baseline: 1,
    }
}

#[tokio::test]
async fn pre_registry_gate_distinguishes_ordinary_designated_and_installing() {
    let root = tempfile::tempdir().unwrap();
    let home = ShamirDb::init_memory().await.unwrap();
    let path = root.path().join("image");
    std::fs::create_dir(&path).unwrap();
    home.seed_boot_gate("fjall", path.to_str()).await.unwrap();
    std::fs::write(path.join(".seed-install"), b"SEED-3").unwrap();
    assert!(home.seed_boot_gate("fjall", path.to_str()).await.is_err());
    let backing = BoxRepoFactory::fjall_raw(&path).create().await.unwrap();
    let image = RepoInstance::new("main".into(), backing, Vec::new());
    let writer = SeedImageWriter::begin(image.clone(), receipt(), Vec::new())
        .await
        .unwrap();
    drop(writer);
    drop(image);
    assert!(home.seed_boot_gate("fjall", path.to_str()).await.is_err());
    assert!(home.get_db("app").is_none());
}

#[test]
fn normal_boot_refuses_missing_and_installing_receipts_before_registry() {
    for installing in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let image = root.path().join("image");
        let catalogue = root.path().join("shamir_db_meta.redb");
        std::fs::create_dir(&image).unwrap();
        std::fs::write(image.join(".seed-install"), b"SEED-3").unwrap();
        let rt = runtime();
        rt.block_on(async {
            if installing {
                let backing = BoxRepoFactory::fjall_raw(&image).create().await.unwrap();
                let repo = RepoInstance::new("main".into(), backing, Vec::new());
                let writer = SeedImageWriter::begin(repo.clone(), receipt(), Vec::new())
                    .await
                    .unwrap();
                drop(writer);
                assert!(matches!(
                    SeedInstallState::load(&repo.tx_info_store().await.unwrap())
                        .await
                        .unwrap(),
                    Some(SeedInstallState::Installing(_))
                ));
            }
            let home = ShamirDb::init(SystemStoreConfig::Fjall(catalogue.clone()))
                .await
                .unwrap();
            let metadata = ResourceMeta::owned_enforced(Actor::System);
            let mut record_fields = shamir_types::types::common::new_map();
            record_fields.insert("name".into(), QueryValue::Str("app".into()));
            let record: QueryValue = QueryValue::Map(record_fields);
            home.system_store
                .save_database("app", &record, &metadata)
                .await
                .unwrap();
            home.system_store
                .save_repository("app", "main", "fjall", image.to_str(), &metadata, None)
                .await
                .unwrap();
            home.flush_seed_catalogue().await.unwrap();
        });
        drop(rt);
        let rt = runtime();
        let result = rt.block_on(ShamirDb::init(SystemStoreConfig::Fjall(catalogue)));
        let error = match result {
            Ok(_) => panic!("ordinary init served a partial image"),
            Err(error) => error,
        };
        let expected = if installing {
            "incomplete"
        } else {
            "no Complete"
        };
        assert!(error.to_string().contains(expected));
    }
}

/// Build a Put event via the REAL `shamir_tx::project_event` path, exactly
/// like a leader's journal read emits it (same shape as the engine's
/// `apply_replicated_tests::put_event` helper).
fn put_event(value: &str, record: RecordId, leader_version: u64) -> shamir_tx::ChangelogEvent {
    let mut tx = TxContext::new(TxId::new(1), 0, 0, IsolationLevel::Snapshot);
    tx.set_actor(WireActor::User(42));
    let data_store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let body = InnerValue::Str(value.into()).to_bytes().unwrap();
    tx.ensure_table_staging(table_token_for("items"), "items", data_store)
        .set(record.to_bytes().into(), body);
    project_event(&tx, "leader", leader_version).unwrap()
}

/// R7-3 regression: a seed image staged on RAW Fjall and registered with the
/// catalogue kind `"fjall_raw"` reopens through the NORMAL boot path as an
/// unbuffered repo whose backend reports `supports_atomic_batch() == true`,
/// so the first replicated batch applies and the durable bookmark advances.
///
/// COUNTERFACTUAL: with catalogue kind `"fjall"` the boot path
/// (`factory_from_meta`) re-attaches the image MemBuffer-wrapped; the
/// receipt pipeline's admission check (`admit_follower`) then fails with
/// `DbError::AtomicBatchUnsupported` on EVERY attempt and the follower
/// stalls forever instead of returning `Applied` — the CI stall this test
/// pins.
#[test]
fn seeded_raw_fjall_image_reboots_atomic_batch_capable_and_applies() {
    let root = tempfile::tempdir().unwrap();
    let image = root.path().join("image");
    let catalogue = root.path().join("shamir_db_meta.redb");
    std::fs::create_dir(&image).unwrap();
    let rt = runtime();
    rt.block_on(async {
        let home = ShamirDb::init(SystemStoreConfig::Fjall(catalogue.clone()))
            .await
            .unwrap();
        // Stage the image on RAW Fjall exactly like production
        // (`replication_seed/install/staging.rs` uses `fjall_raw`).
        let backing = BoxRepoFactory::fjall_raw(&image).create().await.unwrap();
        let instance = RepoInstance::new("main".into(), backing, Vec::new());
        let writer = SeedImageWriter::begin(
            instance.clone(),
            receipt(),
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
                "main",
                &[("items".into(), QueryValue::Null, 0)],
            )
            .await
            .unwrap();
        writer.finish(std::slice::from_ref(&store)).await.unwrap();
        home.register_seed_image(&instance, &receipt(), &image)
            .await
            .unwrap();
        let record = home
            .system_store
            .load_repository_record("app", "main")
            .await
            .unwrap()
            .expect("seeded repo registered");
        assert_eq!(
            record["engine"].as_str(),
            Some("fjall_raw"),
            "catalogue must record the RAW fjall kind"
        );
        instance.stop_journal_writer_for_test().await.unwrap();
    });
    drop(rt);
    // Reopen through the NORMAL boot path (`factory_from_meta` over the
    // saved catalogue record, via `ShamirDb::init`).
    let rt = runtime();
    rt.block_on(async {
        let reopened = ShamirDb::init(SystemStoreConfig::Fjall(catalogue))
            .await
            .unwrap();
        let repo = reopened
            .get_db("app")
            .and_then(|db| db.get_repo("main"))
            .expect("seeded repo reopens through the boot path");
        // The reopened backend must be atomic-batch capable — this is what
        // `admit_follower` gates on.
        assert!(repo.seed_backing_repo().supports_atomic_batch());
        // v3 seed baseline intact: durable bookmark = seed source version,
        // no outstanding redo receipt.
        assert_eq!(repo.replication_bookmark().await.unwrap(), 73);
        let info = repo.tx_info_store().await.unwrap();
        let baseline = load_bookmark_v3(&info)
            .await
            .unwrap()
            .expect("v3 bookmark written by the seed image");
        assert_eq!(baseline.bookmark, 73);
        assert!(baseline.outstanding_receipt.is_none());
        // One replicated first batch applies (`Applied`), and the durable
        // bookmark advances to the batch's upstream end.
        repo.get_table("items").await.unwrap();
        let event = put_event("hello", RecordId([2u8; 16]), 74);
        let outcome = apply_replicated_batch(
            repo.core(),
            &[ReplicatedEvent {
                event,
                field_bindings: Vec::new(),
            }],
            73,
            ApplyPolicy::Trusted,
        )
        .await
        .unwrap();
        assert_eq!(
            outcome,
            ApplyOutcome::Applied { local_version: 2 },
            "seed install committed local baseline 1, so the first applied batch              takes local version 2 (independent of the upstream bookmark)",
        );
        // Read back through the follower's OWN visible floor: the applied
        // record body is a scalar `InnerValue::Str` (exactly what a leader's
        // changelog event carries), so a full `table.read` scan cannot serve
        // it — the scan consumer validates every row with `RecordView::new`
        // (`shamir-types/src/record_view/lens/view.rs:41`), which rejects a
        // non-map top level (`NonMapTopLevel`), and the scan silently skips
        // such rows (`shamir-engine/src/table/read_exec.rs:1262`). The point
        // read (`TableManager::get` → `MvccStore::get_current_bytes`) decodes
        // the stored bytes as `InnerValue` and is the correct post-apply read
        // API; it is floor-capped at `gate.last_committed()`
        // (`shamir-tx/src/mvcc_store/mod.rs:1330`), so it observes the row
        // only after publication raised the floor to 2.
        //
        // COUNTERFACTUAL: the visible floor is raised twice — by
        // `MvccStore::publish_materialized`'s `gate.raise_published`
        // (`shamir-tx/src/mvcc_store/mvcc_history.rs:697`) and by the re-owned
        // version guard's commit (`receipt/publish.rs:174-182`,
        // `shamir-tx/src/version_guard.rs:150-164`). Only if BOTH are missing
        // does the floor stay at the baseline 1, this `get` resolve the cell
        // as absent, and this assertion be the FIRST to fail ("record not
        // found"); the exact-payload check below holds either way.
        let table = repo.get_table("items").await.unwrap();
        let got = table.get(RecordId([2u8; 16])).await.unwrap();
        assert_eq!(
            got,
            InnerValue::Str("hello".into()),
            "the event's record data must be applied"
        );
        assert_eq!(
            repo.replication_bookmark().await.unwrap(),
            74,
            "bookmark must advance to the batch's upstream end"
        );
    });
}

/// End-to-end interruption regression (S5c-X): a sticky injected failure at
/// `Phase::Materialized` parks the apply with a durable outstanding receipt
/// and a paused write reservation (NO reopen — the bug reproduces only in
/// the same runtime). The operator runbook on the STILL-OPEN repository:
/// quarantine mark, ordinary DROP refused, confirmed DROP — whose
/// `abandon_replication` finishes the parked apply from the LOCAL receipt
/// (exact data preserved) and retires the v3 provenance (bookmark record
/// gone, receipt-native visibility off) — stays across a normal reboot.
#[test]
fn interrupted_materialized_apply_recovers_then_quarantine_runbook() {
    let root = tempfile::tempdir().unwrap();
    let image = root.path().join("image");
    let catalogue = root.path().join("shamir_db_meta.redb");
    std::fs::create_dir(&image).unwrap();
    // Production designation (`install/staging.rs::fresh`): an interrupted
    // install must never be mistaken for an ordinary repository.
    std::fs::write(image.join(".seed-install"), b"SEED-3").unwrap();

    // Stage the seed image on RAW Fjall and register it (normal boot path).
    let rt = runtime();
    rt.block_on(async {
        let home = ShamirDb::init(SystemStoreConfig::Fjall(catalogue.clone()))
            .await
            .unwrap();
        let backing = BoxRepoFactory::fjall_raw(&image).create().await.unwrap();
        let instance = RepoInstance::new("sticky".into(), backing, Vec::new());
        let writer = SeedImageWriter::begin(
            instance.clone(),
            sticky_receipt(),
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
                "sticky",
                &[("items".into(), QueryValue::Null, 0)],
            )
            .await
            .unwrap();
        writer.finish(std::slice::from_ref(&store)).await.unwrap();
        home.register_seed_image(&instance, &sticky_receipt(), &image)
            .await
            .unwrap();
        instance.stop_journal_writer_for_test().await.unwrap();
    });
    drop(rt);

    // Normal reopen: PAUSED seed subscription bound BEFORE any apply; the
    // interruption, the quarantine and both DROPs happen in THIS runtime.
    let rt = runtime();
    rt.block_on(async {
        let home = ShamirDb::init(SystemStoreConfig::Fjall(catalogue.clone()))
            .await
            .unwrap();
        let mut b = Batch::new();
        b.id(1);
        b.op(
            "crp",
            replication_profile("prof_sticky").stream(
                repl_scope("app").repo("sticky").build(),
                shamir_query_types::admin::ReplDirection::Pull,
                shamir_query_types::admin::ReplMode::ReadOnly,
            ),
        );
        b.op(
            "cs",
            paused_subscription("sub_sticky", "tcp://leader:9000", "pub", "prof_sticky"),
        );
        home.execute("app", &b.try_build().expect("batch encoding"))
            .await
            .expect("create profile and paused subscription");

        let repo = home
            .get_db("app")
            .and_then(|db| db.get_repo("sticky"))
            .expect("seeded repo reopens");
        assert_eq!(repo.replication_bookmark().await.unwrap(), 73);
        let items = repo.get_table("items").await.unwrap();

        // First batch applies cleanly (v74).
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
        assert_eq!(outcome, ApplyOutcome::Applied { local_version: 2 });

        // STICKY Materialized failure (receipt_apply_tests pattern): the
        // pipeline retries inline, so a one-shot flag would be consumed; the
        // sticky flag parks on the 3-strike bound and returns injected
        // Storage. The receipt stays outstanding, the reservation paused.
        let hook = Arc::new(test_seam::Hook::default());
        *hook.fail_after.lock().unwrap() = Some(Phase::Materialized);
        hook.fail_after_sticky.store(true, Ordering::Release);
        test_seam::install("sticky", Arc::clone(&hook));
        let second = ReplicatedEvent {
            event: put_event("late", RecordId([3u8; 16]), 75),
            field_bindings: Vec::new(),
        };
        let error = apply_replicated_batch(
            repo.core(),
            std::slice::from_ref(&second),
            74,
            ApplyPolicy::Trusted,
        )
        .await
        .unwrap_err();
        test_seam::remove("sticky");
        assert!(
            matches!(&error, DbError::Storage(message) if message == "injected"),
            "the injected Storage failure must surface, got {error:?}"
        );
        // Parked, NOT checkpointed: bookmark unchanged, v3 receipt
        // outstanding, the second batch's record not visible.
        assert_eq!(repo.replication_bookmark().await.unwrap(), 74);
        let info = repo.tx_info_store().await.unwrap();
        let baseline = load_bookmark_v3(&info).await.unwrap().expect("v3 record");
        assert!(
            baseline.outstanding_receipt.is_some(),
            "the parked apply must leave an outstanding receipt"
        );
        drop(info);
        assert!(
            items.get(RecordId([3u8; 16])).await.is_err(),
            "the parked batch's record must not be visible"
        );
        assert!(repo.write_domain().has_outstanding_reservation());

        // Quarantine exactly like the supervisor's terminal arm.
        home.mark_subscription_resync_required("sub_sticky", 100, 74)
            .await
            .unwrap();
        assert!(
            home.read_changelog_bounded("app", "sticky", 0, 10)
                .await
                .is_err(),
            "a quarantined destination must refuse journal reads"
        );
        let row = home
            .read_subscription_row("sub_sticky")
            .await
            .unwrap()
            .expect("row present");
        // Ordinary DROP refused; the row must not change.
        let mut b = Batch::new();
        b.id(2);
        b.op(
            "drop",
            drop_subscription("sub_sticky")
                .hmac("test")
                .build()
                .expect("build op"),
        );
        let err = home
            .execute("app", &b.try_build().expect("batch encoding"))
            .await
            .expect_err("ordinary DROP of a quarantined subscription is refused");
        assert_eq!(
            err.code(),
            Some("replication_destination_quarantined"),
            "{err}"
        );
        let row_after = home
            .read_subscription_row("sub_sticky")
            .await
            .unwrap()
            .expect("row still present after the refused DROP");
        assert_eq!(
            row.get("state"),
            row_after.get("state"),
            "the refusal must not mutate the row state"
        );

        // Confirmed DROP: abandon_replication finishes the parked apply from
        // the LOCAL receipt (both exact records land), then retires the v3
        // provenance in one atomic batch; the row is deleted and the
        // destination released.
        let mut b = Batch::new();
        b.id(3);
        b.op(
            "drop",
            drop_subscription("sub_sticky")
                .hmac("test")
                .confirm_quarantine()
                .build()
                .expect("build op"),
        );
        home.execute("app", &b.try_build().expect("batch encoding"))
            .await
            .expect("confirmed DROP");
        assert!(
            home.read_subscription_row("sub_sticky")
                .await
                .unwrap()
                .is_none(),
            "the confirmed DROP must delete the row"
        );
        assert_eq!(
            items.get(RecordId([2u8; 16])).await.unwrap(),
            InnerValue::Str("hello".into()),
            "first batch data preserved"
        );
        assert_eq!(
            items.get(RecordId([3u8; 16])).await.unwrap(),
            InnerValue::Str("late".into()),
            "the abandoned apply's data must be completed from the receipt"
        );
        let info = repo.tx_info_store().await.unwrap();
        assert!(
            load_bookmark_v3(&info).await.unwrap().is_none(),
            "the abandonment must retire the v3 provenance"
        );
        drop(info);
        assert!(
            !repo
                .tx_gate()
                .await
                .unwrap()
                .receipt_native_visibility_enabled(),
            "retired provenance must disable receipt-native visibility"
        );
        assert!(
            home.read_changelog_bounded("app", "sticky", 0, 10)
                .await
                .is_ok(),
            "the confirmed DROP must release the destination"
        );

        // Ordinary write on the released destination (resync contract
        // fixture shape).
        let rs = crate::shamir_db::dict_scope::field_scope(&home, "app", "sticky", &["name"]).await;
        let mut b = Batch::new();
        b.id(4);
        b.scopes([rs.scope.clone()]);
        b.try_insert(
            "ins",
            shamir_query_builder::write::Insert::with_repo("sticky", "items")
                .row(doc! { "name" => "ordinary" }),
            &*rs.resolver,
        )
        .expect("fixture insert build");
        home.execute("app", &b.try_build().unwrap())
            .await
            .expect("ordinary write after the runbook");
    });
    drop(rt);

    // Normal reboot after everything: retired provenance stays retired, the
    // exact data is intact, ordinary writes still work.
    let rt = runtime();
    rt.block_on(async {
        let home = ShamirDb::init(SystemStoreConfig::Fjall(catalogue))
            .await
            .unwrap();
        let repo = home
            .get_db("app")
            .and_then(|db| db.get_repo("sticky"))
            .expect("repo survives the reboot");
        let table = repo.get_table("items").await.unwrap();
        assert_eq!(
            table.get(RecordId([2u8; 16])).await.unwrap(),
            InnerValue::Str("hello".into())
        );
        assert_eq!(
            table.get(RecordId([3u8; 16])).await.unwrap(),
            InnerValue::Str("late".into())
        );
        let info = repo.tx_info_store().await.unwrap();
        assert!(load_bookmark_v3(&info).await.unwrap().is_none());
        assert!(
            !repo
                .tx_gate()
                .await
                .unwrap()
                .receipt_native_visibility_enabled(),
            "the retirement must hold across the reboot"
        );
        let rs = crate::shamir_db::dict_scope::field_scope(&home, "app", "sticky", &["name"]).await;
        let mut b = Batch::new();
        b.id(5);
        b.scopes([rs.scope.clone()]);
        b.try_insert(
            "ins",
            shamir_query_builder::write::Insert::with_repo("sticky", "items")
                .row(doc! { "name" => "after-reboot" }),
            &*rs.resolver,
        )
        .expect("fixture insert build");
        home.execute("app", &b.try_build().unwrap())
            .await
            .expect("ordinary write after the reboot");
    });
}

fn sticky_receipt() -> SeedReceipt {
    SeedReceipt {
        source_repo: "sticky".into(),
        ..receipt()
    }
}
