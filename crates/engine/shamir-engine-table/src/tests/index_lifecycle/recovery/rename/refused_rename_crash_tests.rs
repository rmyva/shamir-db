use super::refused_rename_support::{Family, PauseHook, Stores};
use crate::index2_backfill_hook::BackfillPauseHook as Index2BackfillPauseHook;
use shamir_index::base_index::backfill_pause_hook::BackfillPauseHook;
use shamir_index::base_index::ddl_op_log;
use shamir_index::base_index::index_definition::IndexDefinition;
use shamir_index::base_index::index_info_item::IndexInfoItem;
use shamir_index::IndexState;
use shamir_query_types::read::{DdlOpKind, DdlOpState, DdlOpStatus};
use shamir_types::core::interner::TouchInd;
use shamir_types::types::common::new_map;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;
use std::sync::Arc;

/// Reopening each captured DROP boundary applies only snapshots with its
/// tombstone and preserves Failed for the untouched pre-tombstone image.
#[tokio::test]
async fn drop_crash_reopens_each_persisted_boundary_in_all_families() {
    for family in [
        Family::Regular,
        Family::Unique,
        Family::Sorted,
        Family::Index2,
    ] {
        let stores = Stores::new();
        let (table, _gate) = stores.open().await;
        let interner = table.interner().get().await.unwrap();
        let mut row = new_map();
        row.insert(
            interner.touch_ind("n").unwrap().into_key(),
            InnerValue::Int(1),
        );
        row.insert(
            interner.touch_ind("name").unwrap().into_key(),
            InnerValue::Str("one".into()),
        );
        table.insert(&InnerValue::Map(row)).await.unwrap();
        family.create(&table, "drop-me").await;
        let hook = PauseHook::for_family(family);
        family.install_drop_pause(&table, &hook);
        let op_id = RecordId::new();
        let permit = table.write_domain.admit().await.unwrap();
        table
            .write_ddl_op_status_admitted(
                &DdlOpStatus {
                    op_id,
                    kind: family.drop_kind("drop-me"),
                    state: DdlOpState::InProgress,
                },
                &permit,
            )
            .await
            .unwrap();
        drop(permit);
        stores.begin_snapshot_capture().await;
        tokio::select! {
            result = family.drop(&table, "drop-me", op_id) => panic!("{family:?} DROP passed its crash seam: {result:?}"),
            _ = hook.wait_until_parked() => {}
        }
        let snapshots = stores.end_snapshot_capture();
        assert!(
            snapshots.len() >= 2,
            "{family:?}: missed persistence boundary"
        );
        let key = match family {
            Family::Regular => RecordId::system("idx_drop").to_bytes(),
            Family::Unique => RecordId::system("uidx_drop").to_bytes(),
            Family::Sorted => RecordId::system("sidx_drop").to_bytes(),
            Family::Index2 => RecordId::system("_m.idx.drop").to_bytes(),
        };
        let tombstone_at =
            Stores::snapshot_position(&snapshots, key.as_ref()).expect("DROP tombstone image");
        let status_at =
            Stores::snapshot_position(&snapshots, ddl_op_log::op_status_key(&op_id).as_ref())
                .expect("InProgress status image");
        assert!(
            status_at < tombstone_at,
            "DROP status must precede tombstone"
        );
        drop(table);
        for image in snapshots {
            let has_tombstone = image
                .iter()
                .any(|(stored, _)| stored.as_ref() == key.as_ref());
            let status_key = ddl_op_log::op_status_key(&op_id);
            let has_status = image
                .iter()
                .any(|(stored, _)| stored.as_ref() == status_key.as_ref());
            let info = Stores::snapshot_store(&image).await;
            let (reopened, _gate) = stores.open_with_info(Arc::clone(&info)).await;
            let drop_exists = family.exists(&reopened, "drop-me").await;
            let status = ddl_op_log::read_op_status(&info, &op_id)
                .await
                .unwrap()
                .map(|row| row.state);
            if has_tombstone {
                assert!(!drop_exists, "{family:?}: recovered DROP catalogue");
                assert!(has_status, "{family:?}: expected recorded DROP status");
                assert!(
                    matches!(status, Some(DdlOpState::SucceededViaCrashRecovery { .. })),
                    "{family:?}: {status:?}"
                );
            } else {
                assert!(drop_exists, "{family:?}: DROP changed before tombstone");
                assert!(has_status, "{family:?}: baseline status was not captured");
                assert!(
                    matches!(status, Some(DdlOpState::Failed { .. })),
                    "{family:?}: {status:?}"
                );
            }
            drop(reopened);
        }
    }
}

/// Rename crash boundaries preserve the tombstone before status and recover
/// each captured image according to whether its rename tombstone was durable.
#[tokio::test]
async fn rename_crash_reopens_each_persisted_boundary_in_all_families() {
    for family in [
        Family::Regular,
        Family::Unique,
        Family::Sorted,
        Family::Index2,
    ] {
        let stores = Stores::new();
        let (table, _gate) = stores.open().await;
        let interner = table.interner().get().await.unwrap();
        let mut row = new_map();
        row.insert(
            interner.touch_ind("n").unwrap().into_key(),
            InnerValue::Int(1),
        );
        row.insert(
            interner.touch_ind("name").unwrap().into_key(),
            InnerValue::Str("one".into()),
        );
        table.insert(&InnerValue::Map(row)).await.unwrap();
        family.create(&table, "old").await;
        let hook = PauseHook::for_family(family);
        family.install_rename_pause(&table, &hook);
        let op_id = RecordId::new();
        stores.begin_snapshot_capture().await;
        tokio::select! {
            result = table.rename_index("old", "new", Some(op_id)) => panic!("{family:?} RENAME passed its crash seam: {result:?}"),
            _ = hook.wait_until_parked() => {}
        }
        let snapshots = stores.end_snapshot_capture();
        assert!(
            snapshots.len() >= 2,
            "{family:?}: missed persistence boundary"
        );
        let key = match family {
            Family::Regular => RecordId::system("idx_ren").to_bytes(),
            Family::Unique => RecordId::system("uidx_ren").to_bytes(),
            Family::Sorted => RecordId::system("sidx_ren").to_bytes(),
            Family::Index2 => RecordId::system("_m.idx.ren").to_bytes(),
        };
        let tombstone_at =
            Stores::snapshot_position(&snapshots, key.as_ref()).expect("RENAME tombstone image");
        let status_key = ddl_op_log::op_status_key(&op_id);
        let status_at = Stores::snapshot_position(&snapshots, status_key.as_ref())
            .expect("InProgress status image");
        assert!(
            tombstone_at < status_at,
            "RENAME tombstone must precede status"
        );
        assert!(
            snapshots.iter().any(|image| {
                image
                    .iter()
                    .any(|(stored, _)| stored.as_ref() == key.as_ref())
                    && !image
                        .iter()
                        .any(|(stored, _)| stored.as_ref() == status_key.as_ref())
            }),
            "RENAME must persist its tombstone before the status row"
        );
        assert!(
            snapshots.iter().any(|image| {
                image
                    .iter()
                    .any(|(stored, _)| stored.as_ref() == key.as_ref())
                    && image
                        .iter()
                        .any(|(stored, _)| stored.as_ref() == status_key.as_ref())
            }),
            "status snapshot must preserve the tombstone"
        );
        drop(table);
        for image in snapshots {
            let has_tombstone = image
                .iter()
                .any(|(stored, _)| stored.as_ref() == key.as_ref());
            let status_key = ddl_op_log::op_status_key(&op_id);
            let has_status = image
                .iter()
                .any(|(stored, _)| stored.as_ref() == status_key.as_ref());
            let info = Stores::snapshot_store(&image).await;
            let (reopened, _gate) = stores.open_with_info(Arc::clone(&info)).await;
            let old_exists = family.exists(&reopened, "old").await;
            let new_exists = family.exists(&reopened, "new").await;
            let status = ddl_op_log::read_op_status(&info, &op_id)
                .await
                .unwrap()
                .map(|row| row.state);
            if has_tombstone {
                assert!(!old_exists && new_exists, "{family:?}: recovered catalogue");
                if has_status || !matches!(family, Family::Sorted) {
                    assert!(
                        matches!(status, Some(DdlOpState::SucceededViaCrashRecovery { .. })),
                        "{family:?}: {status:?}"
                    );
                } else {
                    assert!(status.is_none(), "{family:?}: unexpected status {status:?}");
                }
            } else {
                assert!(
                    old_exists && !new_exists,
                    "{family:?}: pre-tombstone catalogue changed"
                );
                assert!(
                    status.is_none(),
                    "{family:?}: pre-tombstone status {status:?}"
                );
            }
            drop(reopened);
        }
    }
}

/// Sorted tombstone ordering is verified from the observed store images, not a
/// clock. Reopen the last real image and confirm recovery completes the rename.
#[tokio::test]
async fn sorted_rename_tombstone_precedes_in_progress_and_recovers_after_reopen() {
    let stores = Stores::new();
    let (table, _gate) = stores.open().await;
    let interner = table.interner().get().await.unwrap();
    let mut row = new_map();
    row.insert(
        interner.touch_ind("n").unwrap().into_key(),
        InnerValue::Int(1),
    );
    table.insert(&InnerValue::Map(row)).await.unwrap();
    table.create_sorted_index("old", &["n"]).await.unwrap();
    interner.touch_ind("new").unwrap();
    let op_id = RecordId::new();
    let hook = Arc::new(BackfillPauseHook::new());
    table
        .sorted_indexes_for_test()
        .set_rename_rekey_pause_hook(Some(Arc::clone(&hook)));
    stores.begin_snapshot_capture().await;
    tokio::select! {
        result = table.rename_index("old", "new", Some(op_id)) => panic!("sorted rename passed its pause: {result:?}"),
        _ = hook.wait_until_parked() => {}
    }
    let images = stores.end_snapshot_capture();
    let tombstone = RecordId::system("sidx_ren").to_bytes();
    let status_key = ddl_op_log::op_status_key(&op_id);
    let tombstone_at =
        Stores::snapshot_position(&images, tombstone.as_ref()).expect("tombstone snapshot");
    let status_at =
        Stores::snapshot_position(&images, status_key.as_ref()).expect("status snapshot");
    assert!(tombstone_at < status_at);
    assert!(
        images.iter().any(|image| {
            image
                .iter()
                .any(|(stored, _)| stored.as_ref() == tombstone.as_ref())
                && !image
                    .iter()
                    .any(|(stored, _)| stored.as_ref() == status_key.as_ref())
        }),
        "sorted RENAME tombstone must be durable before InProgress"
    );
    drop(table);
    let info = Stores::snapshot_store(images.last().expect("captured sorted rename image")).await;
    let (reopened, _gate) = stores.open_with_info(Arc::clone(&info)).await;
    assert!(!reopened.sorted_index_exists("old").await);
    assert!(reopened.sorted_index_exists("new").await);
    assert!(matches!(
        ddl_op_log::read_op_status(&info, &op_id)
            .await
            .unwrap()
            .map(|row| row.state),
        Some(DdlOpState::SucceededViaCrashRecovery { .. })
    ));
}

/// Interrupt a real regular online CREATE at P-1060's Phase B seam. Base-family
/// builds remain Building after open and need explicit repair. Their operation
/// status is still InProgress; CREATE reconciliation is outside this recovery.
#[tokio::test]
async fn interrupted_real_online_regular_build_remains_building_after_reopen() {
    let stores = Stores::new();
    let (table, _gate) = stores.open().await;
    let interner = table.interner().get().await.unwrap();
    let name = match interner.touch_ind("idx_name").unwrap() {
        TouchInd::Exists(key) | TouchInd::New(key) => key.id(),
    };
    let field = match interner.touch_ind("name").unwrap() {
        TouchInd::Exists(key) | TouchInd::New(key) => key.id(),
    };
    table.interner().persist().await.unwrap();
    let mut row = new_map();
    row.insert(
        interner.touch_ind("name").unwrap().into_key(),
        InnerValue::Str("one".into()),
    );
    table.insert(&InnerValue::Map(row)).await.unwrap();
    let op_id = RecordId::new();
    let permit = table.write_domain.admit().await.unwrap();
    table
        .write_ddl_op_status_admitted(
            &DdlOpStatus {
                op_id,
                kind: DdlOpKind::CreateHashIndex {
                    index_name: "idx_name".into(),
                    table_name: "t".into(),
                },
                state: DdlOpState::InProgress,
            },
            &permit,
        )
        .await
        .unwrap();
    let definition = IndexDefinition {
        name_interned: name,
        paths: vec![IndexInfoItem::new(vec![field])],
        state: IndexState::Building,
        instance_epoch: 0,
    };
    let hook = Arc::new(Index2BackfillPauseHook::new());
    table.set_phase_b_pause_hook(Some(Arc::clone(&hook)));
    let task_table = table.clone();
    let task_definition = definition;
    tokio::select! {
        _ = task_table.phase_b_a_backfill("idx_name", task_definition, 1000, &permit) => {
            panic!("phase_b_a_backfill completed before the pause hook fired");
        }
        _ = hook.wait_until_parked() => {
            // Parked: Building durably persisted, in-flight marked, barrier still held.
        }
    }
    drop(task_table);
    drop(permit);
    drop(table);
    let (reopened, _gate) = stores.open().await;
    let definition = reopened
        .index_manager_ref()
        .iter_indexes()
        .find(|d| d.name_interned == name)
        .expect("interrupted index persists");
    assert_eq!(definition.state, IndexState::Building);
    assert!(reopened
        .index_manager_ref()
        .iter_indexes_ready()
        .next()
        .is_none());
    assert_eq!(stores.state(op_id).await, Some(DdlOpState::InProgress));
}
