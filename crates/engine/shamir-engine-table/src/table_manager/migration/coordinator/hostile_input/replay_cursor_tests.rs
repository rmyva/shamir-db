//! Replay-cursor test for the migration shadow log (inventory row I:264
//! companion, task #325 continuation, review point 5): `drain_shadow_log`
//! must ACTUALLY advance the coordinator's replay cursor
//! (coordinator.rs:424-429) and expose the update through the existing
//! public `state()`/`shadow_lag()` API — no private state reached, no
//! visibility widened. Also proves the hostile direction: a corrupt
//! shadow-log entry must refuse the drain (`DbError::Codec`) and leave the
//! cursor UNCHANGED, so a damaged entry can never silently advance replay.

use bytes::Bytes;
use shamir_storage::error::DbError;
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::Store;
use shamir_types::types::record_id::RecordId;
use std::sync::Arc;

use super::prng::hex_head;
use super::watchdog::run_case;
use crate::table_manager::migration::coordinator::{
    MigrationCoordinator, MigrationPhase, MigrationState,
};
use crate::table_manager::migration::shadow_key::ShadowKey;
use crate::table_manager::migration::shadow_log::{MigrationShadowLog, ShadowOp};

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("current-thread runtime")
}

/// Control + cursor oracle: seed two real shadow entries through the
/// `#[cfg(test)]` producer path (`append_batch`), then drain through the
/// production `drain_shadow_log` (pub(crate), same crate) and assert the
/// public state cursor moved to the last applied LSN and the lag fell to
/// zero. The destination store must hold the replayed value.
#[test]
fn drain_advances_public_replay_cursor() {
    run_case("cursor_control", &[], move || {
        let rt = runtime();
        rt.block_on(async move {
            let store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
            let shadow = Arc::new(MigrationShadowLog::new(
                "hostile-cursor".into(),
                Arc::clone(&store),
            ));
            let mut state = MigrationState::new(
                "hostile-cursor".into(),
                "t1".into(),
                "src".into(),
                "dst".into(),
                "memory".into(),
                None,
            );
            state.snapshot_lsn = shadow.current_lsn();
            state.phase = MigrationPhase::Draining;
            let coordinator = MigrationCoordinator::new(
                state,
                Arc::clone(&shadow),
                Arc::clone(&store),
                Arc::clone(&store),
                None,
            );
            let value = vec![9u8; 4];
            let lsns = shadow
                .append_batch(vec![
                    ShadowOp::Put {
                        record_id: RecordId([1u8; 16]),
                        value: value.clone(),
                    },
                    ShadowOp::Delete {
                        record_id: RecordId([1u8; 16]),
                    },
                ])
                .await
                .expect("producer append_batch");
            assert_eq!(lsns, [1, 2], "producer must assign LSNs 1 and 2");
            let applied = coordinator.drain_shadow_log().await.expect("drain");
            assert_eq!(applied, 2, "both entries must be applied");
            // THE CURSOR ORACLE (coordinator.rs:424-429): the public state
            // snapshot must show the last applied LSN after the drain.
            let after = coordinator.state().await;
            assert_eq!(
                after.last_lsn_applied, 2,
                "drain_shadow_log must advance the public replay cursor"
            );
            assert_eq!(
                coordinator.shadow_lag().await,
                0,
                "lag must fall to zero once the cursor is advanced"
            );
            // Replay must really land in the destination store: the Put was
            // applied and then the Delete removed it (net effect empty), so
            // a further drained entry is observable instead: append one more
            // Put and confirm the cursor and the destination value.
            let lsns = shadow
                .append_batch(vec![ShadowOp::Put {
                    record_id: RecordId([2u8; 16]),
                    value: vec![7u8; 3],
                }])
                .await
                .expect("append after drain");
            assert_eq!(lsns, [3]);
            let applied = coordinator.drain_shadow_log().await.expect("second drain");
            assert_eq!(applied, 1);
            let after = coordinator.state().await;
            assert_eq!(
                after.last_lsn_applied, 3,
                "second drain must advance the cursor to LSN 3"
            );
            let _row = store
                .get(shamir_storage::types::RecordKey::from(vec![2u8; 16]))
                .await
                .expect("replayed Put row must exist in dst store");
        });
    });
}

fn shadow_entry_key(migration_id: &str, lsn: u64) -> shamir_storage::types::RecordKey {
    ShadowKey::new(migration_id, lsn).to_record_key()
}

/// Hostile direction: a corrupt raw entry at the next LSN must refuse the
/// drain with the typed `DbError::Codec` and leave the replay cursor
/// EXACTLY where it was (a damaged entry must never advance replay).
/// Producer-seed rule: the corrupt bytes are DERIVED FROM REAL PRODUCER
/// OUTPUT at the SAME LSN — `append_batch` writes the LSN 2 entry, its raw
/// stored bytes are captured from the store (embedded `ShadowEntry.lsn == 2`,
/// so the repaired drain advances the cursor to exactly 2), and exactly ONE
/// producer-derived byte (the leading version byte) is rewritten; the
/// untouched producer bytes are replayed for the same-instance repair
/// (lesson 14). LSN 1 is applied in an explicit successful drain FIRST, so
/// the refused drain reads only the damaged LSN 2 page.
#[test]
fn corrupt_entry_refuses_and_keeps_cursor() {
    run_case("cursor_corrupt", &[], move || {
        let rt = runtime();
        rt.block_on(async move {
            let store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
            let shadow = Arc::new(MigrationShadowLog::new(
                "hostile-cursor".into(),
                Arc::clone(&store),
            ));
            let mut state = MigrationState::new(
                "hostile-cursor".into(),
                "t1".into(),
                "src".into(),
                "dst".into(),
                "memory".into(),
                None,
            );
            state.snapshot_lsn = shadow.current_lsn();
            state.phase = MigrationPhase::Draining;
            let coordinator = MigrationCoordinator::new(
                state,
                Arc::clone(&shadow),
                Arc::clone(&store),
                Arc::clone(&store),
                None,
            );
            // Producer seed LSN 1, then a SUCCESSFUL drain applies it: the
            // cursor becomes 1 (coordinator.rs:424-429), so the damaged read
            // below reads only the LSN 2 page.
            shadow
                .append_batch(vec![ShadowOp::Put {
                    record_id: RecordId([1u8; 16]),
                    value: vec![5u8; 2],
                }])
                .await
                .expect("producer entry LSN 1");
            let applied = coordinator.drain_shadow_log().await.expect("clean drain");
            assert_eq!(applied, 1, "the clean drain must apply LSN 1");
            let before = coordinator.state().await.last_lsn_applied;
            assert_eq!(before, 1, "cursor must be 1 after the clean drain");
            // Producer seed LSN 2, then capture its raw PRODUCER bytes
            // (embedded lsn == 2) and derive the corrupt twin: same producer
            // frame, only the version byte rewritten.
            shadow
                .append_batch(vec![ShadowOp::Put {
                    record_id: RecordId([1u8; 16]),
                    value: vec![6u8; 2],
                }])
                .await
                .expect("producer entry LSN 2");
            let producer_bytes_lsn2 = store
                .get(shadow_entry_key("hostile-cursor", 2))
                .await
                .expect("read producer row")
                .to_vec();
            assert_eq!(
                producer_bytes_lsn2[0], 0x02,
                "captured producer bytes must carry the Postcard-generation shadow-log version byte"
            );
            let mut corrupt = producer_bytes_lsn2.clone();
            corrupt[0] = 0x7f; // one producer-derived byte: unrecognized version
                               // Damaged raw entry over the SAME LSN 2 key.
            store
                .set(
                    shadow_entry_key("hostile-cursor", 2),
                    Bytes::from(corrupt.clone()),
                )
                .await
                .expect("write corrupt raw entry");
            match coordinator.drain_shadow_log().await {
                Err(DbError::Codec(_)) => {}
                Err(other) => panic!(
                    "wrong refusal variant {other}; input hex(head)={}",
                    hex_head(&corrupt)
                ),
                Ok(applied) => panic!(
                    "corrupt shadow entry must not be silently drained (applied {applied}); \
                     input hex(head)={}",
                    hex_head(&corrupt)
                ),
            }
            let after = coordinator.state().await;
            assert_eq!(
                after.last_lsn_applied, before,
                "a refused drain must leave the replay cursor unchanged"
            );
            // Same instance repair: replay the ORIGINAL captured LSN 2
            // producer bytes (embedded lsn == 2) over the same key; the
            // drain must apply exactly that page and move the cursor to 2
            // (lesson 14).
            store
                .set(
                    shadow_entry_key("hostile-cursor", 2),
                    Bytes::from(producer_bytes_lsn2.clone()),
                )
                .await
                .expect("repair with original producer bytes");
            let applied = coordinator
                .drain_shadow_log()
                .await
                .expect("repaired drain");
            assert_eq!(
                applied, 1,
                "the repaired drain must apply only the LSN 2 page"
            );
            let after = coordinator.state().await;
            assert_eq!(
                after.last_lsn_applied, 2,
                "repaired drain must advance the cursor to LSN 2"
            );
        });
    });
}
