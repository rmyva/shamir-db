//! Cursor identity-removal regressions for final-page and legacy cancellation paths.
use std::sync::Arc;
use std::time::Duration;

use shamir_connect::common::types::{BindingMode, TransportKind};
use shamir_connect::server::conn_services::ConnectionServices;
use shamir_connect::server::dispatch::RequestHandler;
use shamir_connect::server::session::{Session, SessionPermissions};
use shamir_db::access::{principal64, Actor};
use shamir_db::engine::repo::{BoxRepoFactory, RepoConfig};
use shamir_db::engine::table::TableConfig;
use shamir_db::ShamirDb;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::{doc, write};
use shamir_query_types::read::ReadQuery;
use shamir_query_types::wire::{CursorId, DbRequest, DbResponse};
use shamir_tx::RepoTxGate;
use shamir_types::access::ResourceMeta;
use shamir_types::types::common::new_map;
use shamir_types::types::value::QueryValue;

use crate::cursor_registry::{Cursor, PaginationMode};
use crate::db_handler::handler::ShamirDbHandler;

const TIMEOUT: Duration = Duration::from_secs(120);

fn session(user: u8, sid: u8) -> Session {
    let mut session = Session::new(
        [user; 16],
        format!("user-{user}"),
        SessionPermissions::new(false, false, Vec::new()),
        TransportKind::Tcp,
        BindingMode::None,
        [0; 32],
        1_000,
    );
    session.session_id = [sid; 32];
    session
}

async fn fixture() -> (Arc<ShamirDb>, ShamirDbHandler, Actor) {
    let owner = Actor::User(principal64([1; 16]));
    let db = ShamirDb::init_memory().await.unwrap();
    db.create_db_as("app", owner.clone()).await.unwrap();
    db.add_repo_as(
        "app",
        RepoConfig::new("main", BoxRepoFactory::in_memory()).add_table(TableConfig::new("items")),
        owner.clone(),
    )
    .await
    .unwrap();
    let db = Arc::new(db);
    let handler = ShamirDbHandler::new(Arc::clone(&db));
    (db, handler, owner)
}

async fn wire(handler: &ShamirDbHandler, who: &Session, request: DbRequest) -> DbResponse {
    let bytes = rmp_serde::to_vec_named(&request).unwrap();
    let reply = handler
        .handle(who, &bytes, &ConnectionServices::without_push(0))
        .await
        .unwrap();
    rmp_serde::from_slice(&reply).unwrap()
}

fn execute(batch: shamir_query_builder::BatchRequest) -> DbRequest {
    DbRequest::Execute {
        query_version: crate::version::CURRENT_QUERY_LANG_VERSION,
        db: "app".into(),
        batch,
    }
}

async fn seed_rows(handler: &ShamirDbHandler, owner: &Session) {
    let mut batch = Batch::new();
    batch.id("seed");
    batch.insert(
        "rows",
        write::insert("items").rows((0..11).map(|n| doc! { "n" => n })),
    );
    assert!(
        matches!(
            wire(handler, owner, execute(batch.build())).await,
            DbResponse::Batch { .. }
        ),
        "fixture insert must be authorized and succeed"
    );
}

/// A 10-row create page over 11 seeded rows has `has_more=true`, registering
/// the cursor; the terminal fetch returns one row and pauses before removal.
/// An id-only removal followed by same-ID replacement must preserve the
/// replacement, while the losing terminal fetch must not return the old page.
#[tokio::test]
async fn final_page_fetch_preserves_replacement_cursor() {
    tokio::time::timeout(TIMEOUT, async {
        let (_db, handler, _) = fixture().await;
        let owner = session(1, 1);
        seed_rows(&handler, &owner).await;
        let replacement_owner = session(2, 2);
        let cursor_id = match handler
            .create_cursor(
                &owner,
                crate::version::CURRENT_QUERY_LANG_VERSION,
                "app",
                ReadQuery::with_repo("main", "items"),
                10,
            )
            .await
        {
            DbResponse::CursorPage { cursor_id, .. } => cursor_id,
            other => panic!("create cursor: {other:?}"),
        };
        let reached = Arc::new(tokio::sync::Barrier::new(2));
        let resume = Arc::new(tokio::sync::Barrier::new(2));
        let handler = handler.with_cursor_remove_pause(
            cursor_id.0,
            Arc::clone(&reached),
            Arc::clone(&resume),
        );
        let task_owner = session(1, 1);
        let (fetch_result, _) = tokio::join!(
            async { handler.fetch_next(&task_owner, cursor_id, Some(10)).await },
            async {
                tokio::time::timeout(TIMEOUT, reached.wait())
                    .await
                    .expect("fetch removal seam not reached");
                drop(
                    handler
                        .cursor_registry()
                        .remove(cursor_id.0)
                        .expect("remove selected cursor"),
                );
                let snapshot = RepoTxGate::new(0, 12).open_snapshot().await;
                let replacement = Cursor::new(
                    ReadQuery::new("items"),
                    PaginationMode::Offset,
                    snapshot,
                    0,
                    10,
                    replacement_owner.session_id,
                    "app".into(),
                    "main".into(),
                );
                handler
                    .cursor_registry()
                    .register(cursor_id.0, replacement_owner.session_id, replacement, 4)
                    .unwrap();
                tokio::time::timeout(TIMEOUT, resume.wait())
                    .await
                    .expect("resume within bound");
            },
        );
        assert!(matches!(
            fetch_result,
            DbResponse::Error { code, .. } if code == "cursor_not_found"
        ));
        assert!(handler
            .cursor_registry()
            .get_owned(cursor_id.0, &replacement_owner.session_id)
            .is_ok());
    })
    .await
    .expect("final-page fetch scenario timed out");
}

/// Legacy CancelCursor handler removal is identity-checked across same-ID reuse.
#[tokio::test]
async fn legacy_cancel_handler_preserves_replacement_cursor() {
    tokio::time::timeout(TIMEOUT, async {
        let (_db, handler, _) = fixture().await;
        let owner = session(1, 1);
        let replacement_owner = session(2, 2);
        let snapshot = RepoTxGate::new(0, 21).open_snapshot().await;
        let old = Cursor::new(
            ReadQuery::new("items"),
            PaginationMode::Offset,
            snapshot,
            0,
            10,
            owner.session_id,
            "app".into(),
            "main".into(),
        );
        handler
            .cursor_registry()
            .register(821, owner.session_id, old, 4)
            .unwrap();
        let reached = Arc::new(tokio::sync::Barrier::new(2));
        let resume = Arc::new(tokio::sync::Barrier::new(2));
        let handler =
            handler.with_cursor_remove_pause(821, Arc::clone(&reached), Arc::clone(&resume));
        let task_handler = handler.clone();
        let task_owner = session(1, 1);
        let task =
            tokio::spawn(
                async move { task_handler.cancel_cursor(&task_owner, CursorId(821)).await },
            );
        tokio::time::timeout(TIMEOUT, reached.wait())
            .await
            .expect("cancel removal seam not reached");
        drop(
            handler
                .cursor_registry()
                .remove(821)
                .expect("remove selected cursor"),
        );
        let snapshot = RepoTxGate::new(0, 22).open_snapshot().await;
        let replacement = Cursor::new(
            ReadQuery::new("items"),
            PaginationMode::Offset,
            snapshot,
            0,
            10,
            replacement_owner.session_id,
            "app".into(),
            "main".into(),
        );
        handler
            .cursor_registry()
            .register(821, replacement_owner.session_id, replacement, 4)
            .unwrap();
        resume.wait().await;
        assert!(matches!(
            task.await.unwrap(),
            DbResponse::CursorClosed {
                cursor_id: CursorId(821)
            }
        ));
        assert!(handler
            .cursor_registry()
            .get_owned(821, &replacement_owner.session_id)
            .is_ok());
    })
    .await
    .expect("legacy cancel scenario timed out");
}

#[tokio::test]
/// Round1 CancelCursorAdmin removed activity identity directly without a
/// terminal claim; a gated fetch could still publish/advance. This oracle must
/// fail that old code.
async fn admin_cancel_race_serializes_terminal_claim() {
    let (db, handler, _) = fixture().await;
    let target = session(2, 2);
    let caller = session(3, 3);
    let manage = ResourceMeta::owned_enforced(Actor::User(principal64(caller.user_id)));
    let mut setting = new_map();
    setting.insert(
        "key".to_owned(),
        QueryValue::Str("activity_view_meta".to_owned()),
    );
    let mut record = QueryValue::Map(setting);
    manage.inject_into(&mut record);
    db.system_store()
        .save_setting("activity_view_meta", &record)
        .await
        .expect("grant ActivityView Manage to the caller");

    let cursor_id = 932u64;
    let snapshot = RepoTxGate::new(0, cursor_id).open_snapshot().await;
    let version = snapshot.version();
    let cursor = Cursor::new(
        ReadQuery::new("items"),
        PaginationMode::Offset,
        snapshot,
        version,
        10,
        target.session_id,
        "app".into(),
        "main".into(),
    )
    .with_activity(crate::cursor_registry::CursorActivity {
        session_handle: target.activity_handle(),
        user_id: target.user_id,
        username: target.username.clone(),
        db: "app".into(),
        table: "items".into(),
        pinned_version: version,
        created: std::time::Instant::now(),
    });
    handler
        .cursor_registry()
        .register(cursor_id, target.session_id, cursor, 4)
        .unwrap();

    let reached = Arc::new(tokio::sync::Barrier::new(2));
    let resume = Arc::new(tokio::sync::Barrier::new(2));
    let handler =
        handler.with_cursor_remove_pause(cursor_id, Arc::clone(&reached), Arc::clone(&resume));
    let admin_handler = handler.clone();
    let admin_caller = session(3, 3);
    let winner = tokio::spawn(async move {
        admin_handler
            .cancel_cursor_admin(&admin_caller, CursorId(cursor_id))
            .await
    });
    let winner_reached = tokio::time::timeout(TIMEOUT, reached.wait()).await.is_ok();
    let contender_handler = handler.clone();
    let contender_caller = session(3, 3);
    let contender = tokio::spawn(async move {
        contender_handler
            .cancel_cursor_admin(&contender_caller, CursorId(cursor_id))
            .await
    });
    let winner_state = handler
        .cursor_registry()
        .get_owned(cursor_id, &target.session_id)
        .expect("cursor remains registered until cleanup");
    let contender_lost_claim = tokio::time::timeout(TIMEOUT, async {
        while winner_state.terminal_close_losers() == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .is_ok();
    // Always release the winner before assertions, so a failed oracle cannot
    // strand the spawned cancellation task.
    tokio::time::timeout(TIMEOUT, resume.wait())
        .await
        .expect("resume winner within bound");
    let winner_result = tokio::time::timeout(TIMEOUT, winner)
        .await
        .expect("winner task timed out")
        .unwrap();
    let contender_result = tokio::time::timeout(TIMEOUT, contender)
        .await
        .expect("contender task timed out")
        .unwrap();
    assert!(winner_reached, "admin claim reaches cleanup seam");
    assert!(contender_lost_claim, "contender loses terminal claim");
    assert!(matches!(
        winner_result,
        DbResponse::CancelOutcome {
            outcome: shamir_query_types::admin::activity::CancelOutcome::Cancelled
        }
    ));
    assert!(matches!(
        contender_result,
        DbResponse::CancelOutcome {
            outcome: shamir_query_types::admin::activity::CancelOutcome::AlreadyFinished
        }
    ));
}

/// Round-1 admin deletion removed activity identity without claiming terminal
/// state, so it would let this true nonfinal page publish and advance the offset.
/// Create the cursor through the owner path so its snapshot uses the DB repo gate.
#[tokio::test]
async fn cross_user_admin_cancel_blocks_nonfinal_page_publication() {
    let (_db, handler, _) = fixture().await;
    let target = session(1, 1);
    seed_rows(&handler, &target).await;
    let caller = session(3, 3);
    let manage = ResourceMeta::owned_enforced(Actor::User(principal64(caller.user_id)));
    let mut setting = new_map();
    setting.insert(
        "key".to_owned(),
        QueryValue::Str("activity_view_meta".to_owned()),
    );
    let mut record = QueryValue::Map(setting);
    manage.inject_into(&mut record);
    _db.system_store()
        .save_setting("activity_view_meta", &record)
        .await
        .expect("grant ActivityView Manage to caller");

    let (cursor_id, has_more) = match handler
        .create_cursor(
            &target,
            crate::version::CURRENT_QUERY_LANG_VERSION,
            "app",
            ReadQuery::with_repo("main", "items"),
            1,
        )
        .await
    {
        DbResponse::CursorPage {
            cursor_id,
            has_more,
            ..
        } => (cursor_id, has_more),
        other => panic!("create cursor: {other:?}"),
    };
    assert!(has_more, "cursor creation must produce a nonfinal page");
    let cursor = handler
        .cursor_registry()
        .get_owned(cursor_id.0, &target.session_id)
        .expect("owner-created cursor is registered");
    let before_offset = cursor.state().lock().await.offset;
    let reached = Arc::new(tokio::sync::Barrier::new(2));
    let resume = Arc::new(tokio::sync::Barrier::new(2));
    let handler =
        handler.with_fetch_before_publish_pause(Arc::clone(&reached), Arc::clone(&resume));
    let fetch_handler = handler.clone();
    let fetch_owner = session(1, 1);
    let fetch = tokio::spawn(async move {
        fetch_handler
            .fetch_next(&fetch_owner, cursor_id, Some(1))
            .await
    });
    let page_built = tokio::time::timeout(TIMEOUT, reached.wait()).await.is_ok();
    let admin = if page_built {
        let admin_handler = handler.clone();
        let admin_caller = session(3, 3);
        Some(tokio::spawn(async move {
            admin_handler
                .cancel_cursor_admin(&admin_caller, cursor_id)
                .await
        }))
    } else {
        None
    };
    let terminal_claimed = if page_built {
        tokio::time::timeout(TIMEOUT, async {
            while !cursor.is_terminal() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .is_ok()
    } else {
        false
    };
    // Always release the page gate before making assertions, even if an oracle fails.
    let resumed = tokio::time::timeout(TIMEOUT, resume.wait()).await.is_ok();
    let fetch_result = tokio::time::timeout(TIMEOUT, fetch)
        .await
        .expect("fetch timed out")
        .expect("fetch task");
    let admin_result = match admin {
        Some(admin) => Some(
            tokio::time::timeout(TIMEOUT, admin)
                .await
                .expect("admin timed out")
                .expect("admin task"),
        ),
        None => None,
    };
    assert!(page_built, "nonfinal fetch reaches page publication gate");
    assert!(
        terminal_claimed,
        "cross-user admin cancellation claims terminal state"
    );
    assert!(resumed, "page publication gate resumes within deadline");
    assert!(matches!(fetch_result,
        DbResponse::Error { code, .. } if code == "cursor_not_found"));
    assert!(matches!(
        admin_result.expect("admin ran after page was built"),
        DbResponse::CancelOutcome {
            outcome: shamir_query_types::admin::activity::CancelOutcome::Cancelled
        }
    ));
    assert_eq!(
        cursor.state().lock().await.offset,
        before_offset,
        "losing page cannot advance cursor"
    );
    assert!(handler
        .cursor_registry()
        .get_owned(cursor_id.0, &target.session_id)
        .is_err());
}

#[cfg(test)]
mod refused_read_coalescing_round2 {
    use std::sync::{Arc, Condvar, Mutex};
    use std::time::{Duration, Instant};

    use crate::db_handler::repo_audit::{
        enqueue_refused_read_audit, CancelRefusalAudit, CANCEL_AUDIT_PRINCIPAL_SHARE,
    };
    use shamir_connect::common::types::{BindingMode, TransportKind};
    use shamir_connect::server::audit_chain::{
        AuditAppender, AuditChain, AuditChainWriter, AuditEntry,
    };
    use shamir_connect::server::session::{Session, SessionPermissions};
    const TIMEOUT: Duration = Duration::from_secs(120);
    fn session(name: &str, sid: u8) -> Session {
        let mut session = Session::new(
            [sid; 16],
            name.to_owned(),
            SessionPermissions::new(false, false, Vec::new()),
            TransportKind::Tcp,
            BindingMode::None,
            [0; 32],
            1_000,
        );
        session.session_id = [sid; 32];
        session
    }

    #[derive(Default)]
    struct GatedAppender {
        gate: Mutex<GateState>,
        release: Condvar,
        recorded: Mutex<Vec<AuditEntry>>,
    }

    #[derive(Default)]
    struct GateState {
        entered: usize,
        released: bool,
    }

    impl GatedAppender {
        /// Unblock every parked `append_entry`, including future calls.
        fn release_all(&self) {
            self.gate.lock().unwrap().released = true;
            self.release.notify_all();
        }

        fn recorded(&self) -> Vec<AuditEntry> {
            self.recorded.lock().unwrap().clone()
        }
    }

    impl AuditAppender for GatedAppender {
        fn append_entry(&self, entry: &AuditEntry) -> Result<(), std::io::Error> {
            // Synchronous by trait: this runs inside the blocking audit job, so
            // the guard never crosses an `.await`.
            let mut gate = self.gate.lock().unwrap();
            gate.entered += 1;
            self.release.notify_all();
            while !gate.released {
                let (next, waited) = self
                    .release
                    .wait_timeout(gate, TIMEOUT)
                    .map_err(|_| std::io::Error::other("gated appender mutex poisoned"))?;
                gate = next;
                if waited.timed_out() && !gate.released {
                    return Err(std::io::Error::other("gated appender release timed out"));
                }
            }
            drop(gate);
            self.recorded.lock().unwrap().push(entry.clone());
            Ok(())
        }

        fn checkpoint(&self, _: u64, _: &[u8; 32]) -> Result<(), std::io::Error> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn refused_read_rollover_emits_carried_repeat_count() {
        // Round 1 suppressed only before queue submission and advanced the window
        // before admission; saturated queue rejection poisoned this key, and
        // rollover rejection discarded repeats. Here rejected first/rollover jobs
        // must leave the first-event window and carried count available.
        let appender = Arc::new(GatedAppender::default());
        appender.release_all();
        let writer = Arc::new(AuditChainWriter::new_with_shared(
            Arc::new(AuditChain::new([31; 32])),
            appender.clone(),
        ));
        let queue = Arc::new(CancelRefusalAudit::default());
        let alice = session("rollover", 12);
        assert_eq!(queue.refused_read_window_for_test(), Duration::from_secs(3));
        let start = Instant::now();
        queue.set_refused_read_clock_for_test(start);
        let first = enqueue_refused_read_audit(
            &queue,
            &writer,
            &alice,
            "get_record",
            ("app", "repo", "table"),
            "denied",
        );
        if let Some(first) = first {
            tokio::time::timeout(TIMEOUT, first)
                .await
                .expect("first rollover append timed out")
                .unwrap();
        }
        let repeat_one = enqueue_refused_read_audit(
            &queue,
            &writer,
            &alice,
            "get_record",
            ("app", "repo", "table"),
            "denied",
        );
        let repeat_two = enqueue_refused_read_audit(
            &queue,
            &writer,
            &alice,
            "get_record",
            ("app", "repo", "table"),
            "denied",
        );
        queue.set_refused_read_clock_for_test(start + queue.refused_read_window_for_test());
        let rollover = enqueue_refused_read_audit(
            &queue,
            &writer,
            &alice,
            "get_record",
            ("app", "repo", "table"),
            "denied",
        );
        let all_admitted = rollover.is_some();
        appender.release_all();
        if let Some(rollover) = rollover {
            tokio::time::timeout(TIMEOUT, rollover)
                .await
                .expect("rollover job timed out")
                .unwrap();
        }
        assert!(repeat_one.is_none() && repeat_two.is_none());
        assert!(
            all_admitted,
            "first and rollover append must both be admitted"
        );
        let recorded = appender.recorded();
        assert_eq!(recorded.len(), 2);
        let details: serde_json::Value =
            rmp_serde::from_slice(&recorded[1].details_canonical_msgpack)
                .expect("rollover details");
        assert_eq!(details["repeated"], 2);
    }

    #[tokio::test]
    async fn refused_read_rejected_first_and_rollover_admission_preserve_state() {
        // Broken round-1 code mutates before bounded queue admission: the first retry
        // would be suppressed, and a rejected rollover would discard its carried count.
        let appender = Arc::new(GatedAppender::default());
        appender.release_all();
        let writer = Arc::new(AuditChainWriter::new_with_shared(
            Arc::new(AuditChain::new([43; 32])),
            appender.clone(),
        ));
        let queue = Arc::new(CancelRefusalAudit::default());
        let user = session("retry", 14);
        let start = Instant::now();
        queue.set_refused_read_clock_for_test(start);

        let mut held = queue.seed_reservations_for_test("full-0", CANCEL_AUDIT_PRINCIPAL_SHARE);
        for index in 1..8 {
            held.append(queue.seed_reservations_for_test(
                &format!("full-{index}"),
                CANCEL_AUDIT_PRINCIPAL_SHARE,
            ));
        }
        assert_eq!(
            queue.global_held_for_test(),
            CancelRefusalAudit::global_capacity_for_test()
        );
        let rejected = enqueue_refused_read_audit(
            &queue,
            &writer,
            &user,
            "get_record",
            ("app", "repo", "first"),
            "denied",
        );
        drop(held);
        let first = enqueue_refused_read_audit(
            &queue,
            &writer,
            &user,
            "get_record",
            ("app", "repo", "first"),
            "denied",
        );
        let first_ok = first.is_some();
        if let Some(job) = first {
            tokio::time::timeout(TIMEOUT, job)
                .await
                .expect("first retry timed out")
                .unwrap();
        }
        assert!(rejected.is_none());
        assert!(
            first_ok,
            "queue rejection must not poison the suppression window"
        );

        let initial = enqueue_refused_read_audit(
            &queue,
            &writer,
            &user,
            "get_record",
            ("app", "repo", "rollover"),
            "denied",
        );
        if let Some(job) = initial {
            tokio::time::timeout(TIMEOUT, job)
                .await
                .expect("initial event timed out")
                .unwrap();
        }
        for _ in 0..2 {
            assert!(enqueue_refused_read_audit(
                &queue,
                &writer,
                &user,
                "get_record",
                ("app", "repo", "rollover"),
                "denied"
            )
            .is_none());
        }
        queue.set_refused_read_clock_for_test(start + queue.refused_read_window_for_test());
        let mut held = queue.seed_reservations_for_test("full-0", CANCEL_AUDIT_PRINCIPAL_SHARE);
        for index in 1..8 {
            held.append(queue.seed_reservations_for_test(
                &format!("full-{index}"),
                CANCEL_AUDIT_PRINCIPAL_SHARE,
            ));
        }
        let rejected_rollover = enqueue_refused_read_audit(
            &queue,
            &writer,
            &user,
            "get_record",
            ("app", "repo", "rollover"),
            "denied",
        );
        drop(held);
        let rollover = enqueue_refused_read_audit(
            &queue,
            &writer,
            &user,
            "get_record",
            ("app", "repo", "rollover"),
            "denied",
        );
        let rollover_ok = rollover.is_some();
        if let Some(job) = rollover {
            tokio::time::timeout(TIMEOUT, job)
                .await
                .expect("rollover retry timed out")
                .unwrap();
        }
        assert!(rejected_rollover.is_none());
        assert!(
            rollover_ok,
            "rejected rollover must preserve old window and repeat count"
        );
        let details = appender
            .recorded()
            .into_iter()
            .filter_map(|entry| {
                rmp_serde::from_slice::<serde_json::Value>(&entry.details_canonical_msgpack).ok()
            })
            .find(|details| details["table"] == "rollover" && details.get("repeated").is_some())
            .expect("rollover record");
        assert_eq!(details["repeated"], 2);
    }

    #[tokio::test]
    async fn refused_read_key_table_evicts_lru_and_contention_does_not_block() {
        // Round 1 shares a global coalescer mutex, and this worker's bounded receive
        // catches a regression to blocking lock without hanging the test thread.
        // The appender stays released so LRU cardinality is independent of queue share.
        let appender = Arc::new(GatedAppender::default());
        appender.release_all();
        let writer = Arc::new(AuditChainWriter::new_with_shared(
            Arc::new(AuditChain::new([37; 32])),
            appender.clone(),
        ));
        let queue = Arc::new(CancelRefusalAudit::default());
        let alice = session("bounded-coalescer", 13);
        let key_cap = queue.refused_read_key_cap_for_test();
        let start = Instant::now();
        queue.set_refused_read_clock_for_test(start);
        let mut appended = 0;
        for index in 0..key_cap {
            let table = format!("table-{index}");
            let job = enqueue_refused_read_audit(
                &queue,
                &writer,
                &alice,
                "get_record",
                ("app", "repo", &table),
                "denied",
            );
            let completed = match job {
                Some(job) => tokio::time::timeout(TIMEOUT, job)
                    .await
                    .is_ok_and(|result| result.is_ok()),
                None => false,
            };
            appended += usize::from(completed);
            assert!(
                completed,
                "key-table fill append {index} completes before next admission"
            );
        }
        assert_eq!(appended, key_cap);
        assert_eq!(queue.refused_read_key_cap_for_test(), key_cap);
        assert_eq!(queue.refused_read_window_for_test(), Duration::from_secs(3));
        assert_eq!(
            queue.refused_read_key_count_for_test(&alice.username),
            queue.refused_read_key_cap_for_test()
        );
        assert_eq!(queue.refused_read_principal_count_for_test(), 1);

        // The initial insertion touched keys 0..63 in order; fill an additional
        // key to evict the actual LRU key-0, then prove key-1 remains in-window
        // before re-emitting key-0 to prove it was evicted.
        let overflow_job = enqueue_refused_read_audit(
            &queue,
            &writer,
            &alice,
            "get_record",
            ("app", "repo", "table-overflow"),
            "denied",
        );
        let overflow_admitted = overflow_job.is_some();
        let overflow_completed = match overflow_job {
            Some(job) => tokio::time::timeout(TIMEOUT, job)
                .await
                .is_ok_and(|result| result.is_ok()),
            None => false,
        };
        let retained = enqueue_refused_read_audit(
            &queue,
            &writer,
            &alice,
            "get_record",
            ("app", "repo", "table-1"),
            "denied",
        );
        let retained_was_coalesced = retained.is_none();
        let retained_completed = match retained {
            Some(job) => tokio::time::timeout(TIMEOUT, job)
                .await
                .is_ok_and(|result| result.is_ok()),
            None => true,
        };
        let evicted = enqueue_refused_read_audit(
            &queue,
            &writer,
            &alice,
            "get_record",
            ("app", "repo", "table-0"),
            "denied",
        );
        let evicted_admitted = evicted.is_some();
        let evicted_completed = match evicted {
            Some(job) => tokio::time::timeout(TIMEOUT, job)
                .await
                .is_ok_and(|result| result.is_ok()),
            None => false,
        };
        assert!(overflow_admitted && overflow_completed && evicted_admitted && evicted_completed);
        assert!(
            retained_was_coalesced && retained_completed,
            "non-LRU key retains its original window"
        );
        assert_eq!(
            queue.refused_read_key_count_for_test(&alice.username),
            queue.refused_read_key_cap_for_test()
        );
        assert_eq!(queue.refused_read_principal_count_for_test(), 1);
        assert_eq!(
            appender.recorded().len(),
            queue.refused_read_key_cap_for_test() + 2
        );

        // Fill all principal slots. Touch principal-0 again so it is newest;
        // principal-1 is now the LRU and must be the one evicted by principal-256.
        let principal_cap = queue.refused_read_principal_cap_for_test();
        let names_before_overflow = principal_cap - 1; // Alice already owns one slot.
        for index in 0..names_before_overflow {
            let principal = session(&format!("principal-{index}"), (index % 251) as u8);
            let job = enqueue_refused_read_audit(
                &queue,
                &writer,
                &principal,
                "get_record",
                ("app", "repo", "table"),
                "denied",
            );
            let completed = match job {
                Some(job) => tokio::time::timeout(TIMEOUT, job)
                    .await
                    .is_ok_and(|result| result.is_ok()),
                None => false,
            };
            assert!(
                completed,
                "principal fill append {index} completes before next admission"
            );
        }
        // Touch Alice after the fill so principal-0 is newer and principal-1 is
        // the least-recently-touched principal before the overflow insertion.
        let alice_repeat = enqueue_refused_read_audit(
            &queue,
            &writer,
            &alice,
            "get_record",
            ("app", "repo", "table-1"),
            "denied",
        );
        assert!(alice_repeat.is_none());
        let touched = session("principal-0", 90);
        let touched_repeat = enqueue_refused_read_audit(
            &queue,
            &writer,
            &touched,
            "get_record",
            ("app", "repo", "table"),
            "denied",
        );
        let touched_was_coalesced = touched_repeat.is_none();
        let new_principal = session("principal-overflow", 91);
        let principal_eviction = enqueue_refused_read_audit(
            &queue,
            &writer,
            &new_principal,
            "get_record",
            ("app", "repo", "table"),
            "denied",
        );
        let principal_eviction_admitted = principal_eviction.is_some();
        let principal_eviction_completed = match principal_eviction {
            Some(job) => tokio::time::timeout(TIMEOUT, job)
                .await
                .is_ok_and(|result| result.is_ok()),
            None => false,
        };
        assert!(touched_was_coalesced);
        assert!(principal_eviction_admitted && principal_eviction_completed);
        assert_eq!(queue.refused_read_principal_count_for_test(), principal_cap);
        assert_eq!(
            appender.recorded().len(),
            principal_cap + queue.refused_read_key_cap_for_test() + 2
        );
        assert!(queue.refused_read_principal_contains_for_test("principal-0"));
        assert!(!queue.refused_read_principal_contains_for_test("principal-1"));
        assert!(queue.refused_read_principal_contains_for_test("principal-overflow"));

        queue.lock_refused_read_state_for_test(&alice.username, || {
            let (done_tx, done_rx) = std::sync::mpsc::sync_channel(0);
            let worker_queue = Arc::clone(&queue);
            let worker_writer = Arc::clone(&writer);
            let worker_alice = session(&alice.username, 10);
            std::thread::spawn(move || {
                let _ = done_tx.send(
                    enqueue_refused_read_audit(
                        &worker_queue,
                        &worker_writer,
                        &worker_alice,
                        "get_record",
                        ("app", "repo", "blocked"),
                        "denied",
                    )
                    .is_some(),
                );
            });
            assert_eq!(
                done_rx.recv_timeout(Duration::from_secs(1)).ok(),
                Some(false),
                "same-principal contention must be refused nonblocking while its lock is held"
            );
        });
        let independent = enqueue_refused_read_audit(
            &queue,
            &writer,
            &session("contention-outsider", 15),
            "get_record",
            ("app", "repo", "blocked"),
            "denied",
        );
        assert!(
            independent.is_some(),
            "one principal's lock contention cannot affect another principal"
        );
        if let Some(job) = independent {
            tokio::time::timeout(TIMEOUT, job)
                .await
                .expect("independent job timed out")
                .unwrap();
        }
        assert_eq!(queue.dropped_count(), 1);
        assert_eq!(
            queue.refused_read_principal_count_for_test(),
            principal_cap,
            "contention does not create or evict a principal"
        );
        assert_eq!(
            queue.refused_read_key_count_for_test(&alice.username),
            queue.refused_read_key_cap_for_test()
        );
        assert_eq!(
            appender.recorded().len(),
            principal_cap + queue.refused_read_key_cap_for_test() + 3
        );
        assert!(
            queue.drain().await,
            "coalescer contention path leaves audit queue drained"
        );
    }
}
