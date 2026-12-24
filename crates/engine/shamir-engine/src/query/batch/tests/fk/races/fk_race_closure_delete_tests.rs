//! F-28 Step 5 (S3-C) — deterministic end-to-end race-closure tests.
//!
//! Unlike the Step 3 spike's low-level harness (which hand-set
//! `footprint_tokens`/`IsolationLevel::Serializable` directly on a
//! manually-driven `TxContext`), these tests drive the REAL production
//! wiring through `execute_batch` — the same entry point a real client
//! request uses — with:
//!
//! - the parent-side isolation upgrade
//!   (`query_runner.rs::implicit_tx_isolation_for_fk_parent`, gated on
//!   `FkReverseCache::is_fk_parent_with_delete_action` for the DELETE arm
//!   and `is_fk_parent_with_update_action` for the UPDATE arm — F-35 split
//!   the old single `is_fk_parent_with_action`, which only ever consulted
//!   the cached `on_delete` field, so an `on_delete = NoAction, on_update =
//!   Restrict/Cascade/SetNull` FK never got the Serializable upgrade on its
//!   UPDATE path),
//! - the child-side footprint widening
//!   (`query_runner.rs::require_footprint_if_fk_child`, gated on
//!   `FkReverseCache::is_fk_child`),
//! - the bounded retry wrapper (`query_runner.rs::retry_on_tx_conflict`).
//!
//! ## The injection seam
//!
//! Mirrors `GateBarrierResolver`
//! (`executor_tests/ssi_tests.rs` ~line 20-67): a concurrent writer
//! transaction is run to FULL commitment at an exact program point, with no
//! sleeps and no timing dependence. The natural `TableResolver::resolve`
//! hook (used by `GateBarrierResolver`) does NOT land in the correct window
//! here — traced precisely for this production code path:
//!
//! - `resolver.resolve()` is called exactly twice for an implicit
//!   RESTRICT-shaped delete: once on the parent (before the tx even
//!   begins) and once on the child, immediately BEFORE
//!   `child_has_reference`'s scan (`fk_restrict.rs`) — i.e. the resolve on
//!   the child happens strictly BEFORE the SSI predicate is recorded, not
//!   after.
//! - `resolver.resolve_repo()` is called FOUR times per successful (no
//!   retry) attempt, in order: (1) the Delete arm itself
//!   (`query_runner.rs`), (2) `implicit_tx_isolation_for_fk_parent`, (3)
//!   `fk_restrict.rs::discover_restrict_refs` (inside `check_fk_restrict`,
//!   which ALSO runs `child_has_reference`'s scan — call #3 straddles the
//!   scan), (4) `fk_actions.rs::discover_action_refs` (inside
//!   `plan_cascade`, which runs strictly AFTER `check_fk_restrict` has
//!   fully completed, including its scan).
//!
//! So hooking `resolve_repo`'s 4th invocation is exactly the after-scan,
//! before-commit window: the SSI `TableScan` predicate is already recorded
//! (from call #3's `check_fk_restrict`), and the delete has not yet staged
//! or committed. Firing a complete concurrent writer transaction there
//! reproduces the exact race the brief describes.
//!
//! Two independently-counted resolver wrappers are used — one for the
//! outer delete, one for the inner concurrent writer — so the writer's own
//! `resolve_repo`/`resolve` calls (its own insert's
//! `require_footprint_if_fk_child` hook) never interfere with the outer
//! delete's call-counting.
use shamir_collections::new_map;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::filter;
use shamir_query_builder::write;
use shamir_query_builder::write::doc;
use shamir_query_types::admin::FkAction;
use shamir_query_types::read::FieldId;
use shamir_query_types::write::DVal;
use shamir_tx::predicate_set::PredicateDep;
use shamir_tx::IsolationLevel;
use shamir_types::access::Actor;

use super::support::{
    assert_never_interned_and_first_unused_id, make_scope, row_count, setup_race_test,
    setup_race_test_never_interned, InjectedWriter, TxTestResolver,
};
use crate::query::batch::execute_batch_unchecked as execute_batch;
use crate::query::batch::tests::executor::common::test_repo_scope;

#[tokio::test]
async fn restrict_race_closed_end_to_end_via_execute_batch() {
    let (resolver, repo) = setup_race_test(FkAction::Restrict).await;
    let wire_scope = test_repo_scope(&repo, "main").await;
    let (scope, _) = make_scope(&resolver, "parent", &["id", "name", "parent_id", "label"]).await;

    // Seed the parent row (plain autocommit insert).
    let mut b = Batch::new();
    b.id(1);
    b.try_insert(
        "ins_parent",
        write::insert("parent").row(doc().set("id", 1).unwrap().set("name", "Alice").unwrap()),
        scope.as_ref(),
    )
    .unwrap();
    execute_batch(
        &{
            b.scopes([wire_scope.clone()]);
            b.build()
        },
        &resolver,
        None,
        None,
        Actor::System,
        "test",
    )
    .await
    .unwrap();

    // Arm the injected writer: a concurrent autocommit insert of a NEW
    // child row referencing the SAME parent, fired at the exact
    // after-scan/before-commit seam (see module doc).
    let mut wb = Batch::new();
    wb.id(0_u64);
    wb.try_insert(
        "ins_child_race",
        write::insert("child").row(
            doc()
                .set("parent_id", 1)
                .unwrap()
                .set("label", "race")
                .unwrap(),
        ),
        scope.as_ref(),
    )
    .unwrap();
    *resolver.writer.lock().await = Some(InjectedWriter {
        req: {
            wb.scopes([wire_scope.clone()]);
            wb.build()
        },
        fields_to_intern: Vec::new(),
        resolver: TxTestResolver { repo: repo.clone() },
    });
    // Reset the ordinal counter so `INJECT_AT_RESOLVE_REPO_CALL` counts only
    // `resolve_repo` calls made by the delete op below (see
    // `RaceInjectingResolver::reset_counter`'s doc).
    resolver.reset_counter();

    // Delete the parent. Under the OLD (pre-Step-5) mechanism this would
    // always commit cleanly (Snapshot never aborts, and the RESTRICT scan
    // ran before the race window opened) — silently leaving the raced-in
    // child row referencing a deleted parent (a dangling reference). Under
    // S3-C, the delete's implicit tx is upgraded to Serializable (parent
    // is FK-parent-with-Restrict), the RESTRICT scan records a real SSI
    // predicate, and the concurrent writer's insert (flagged as an FK
    // child) publishes a footprint for it — so the delete's FIRST attempt
    // MUST detect the conflict at commit time (`tx_conflict`).
    //
    // `retry_on_tx_conflict` then transparently retries the WHOLE attempt
    // (re-plan against a fresh snapshot). By the retry, the raced-in child
    // row is genuinely committed — so the retry's OWN fresh RESTRICT scan
    // correctly (and legitimately) sees it and rejects with plain
    // `fk_restrict`, not another `tx_conflict`. Both outcomes are
    // acceptable per this test's invariant: the delete must NEVER commit
    // silently past the race (leaving a dangling reference). Whether the
    // terminal error is `tx_conflict` (retries exhausted without the
    // retry's own scan settling) or `fk_restrict` (a retry's fresh scan
    // legitimately caught it) is an internal retry-count/timing detail, not
    // the invariant under test.
    let mut b = Batch::new();
    b.id(2);
    b.try_delete(
        "del_parent",
        write::delete("parent").where_(filter::eq(scope.as_ref(), "id", 1_i64).unwrap()),
    )
    .unwrap();
    let resp = execute_batch(
        &{
            b.scopes([wire_scope.clone()]);
            b.build()
        },
        &resolver,
        None,
        None,
        Actor::System,
        "test",
    )
    .await;

    // Verify the injected writer actually ran (the race genuinely fired).
    assert!(
        resolver.writer.lock().await.is_none(),
        "injected writer must have been consumed (race window must have fired)"
    );

    match resp {
        Err(e) => match e.code() {
            Some("tx_conflict") => {}
            Some("fk_restrict") => {
                let diag = format!("{e:?}");
                assert!(
                    diag.contains("row is still referenced"),
                    "a legitimate fk_restrict outcome must carry the target-\
                     specific 'row is still referenced' diagnostic (a bare \
                     code could also be a discovery/scan failure): {diag:?}"
                );
            }
            other => panic!(
                "delete must reject the race via a coded SSI conflict OR a \
                 legitimate fk_restrict, got code {other:?}: {e:?}"
            ),
        },
        Ok(_) => panic!(
            "delete must NOT commit silently past a racing child insert — \
             this would be the exact 'dangling reference' bug S3-C closes"
        ),
    }

    // Invariant: parent still exists (delete aborted/rejected), and the
    // raced-in child row still exists — no orphan, no silent data-loss, no
    // dangling reference. Verify via a fresh read through the SAME repo.
    // (This test seeds only the parent up front — the single child row
    // present here is the one the injected writer raced in.)
    let parent_table = repo.get_table("parent").await.unwrap();
    let child_table = repo.get_table("child").await.unwrap();
    assert_eq!(
        row_count(&parent_table).await,
        1,
        "parent must still exist post-abort"
    );
    assert_eq!(
        row_count(&child_table).await,
        1,
        "the raced-in child row must still exist post-abort"
    );
}

// ============================================================================
// 2. End-to-end race closure — CASCADE (action-agnostic proof).
//
// Same race shape, but with an ON DELETE CASCADE action instead of RESTRICT
// — proving the mechanism protects any Serializable scan of the child
// table regardless of what the caller does with the result (delete-reject
// vs. cascade-delete).
// ============================================================================

#[tokio::test]
async fn cascade_race_closed_end_to_end_via_execute_batch() {
    let (resolver, repo) = setup_race_test(FkAction::Cascade).await;
    let wire_scope = test_repo_scope(&repo, "main").await;
    let (scope, _) = make_scope(&resolver, "parent", &["id", "name", "parent_id", "label"]).await;

    let mut b = Batch::new();
    b.id(1);
    b.try_insert(
        "ins_parent",
        write::insert("parent").row(doc().set("id", 1).unwrap().set("name", "Alice").unwrap()),
        scope.as_ref(),
    )
    .unwrap();
    execute_batch(
        &{
            b.scopes([wire_scope.clone()]);
            b.build()
        },
        &resolver,
        None,
        None,
        Actor::System,
        "test",
    )
    .await
    .unwrap();

    let mut wb = Batch::new();
    wb.id(0_u64);
    wb.try_insert(
        "ins_child_race",
        write::insert("child").row(
            doc()
                .set("parent_id", 1)
                .unwrap()
                .set("label", "race")
                .unwrap(),
        ),
        scope.as_ref(),
    )
    .unwrap();
    *resolver.writer.lock().await = Some(InjectedWriter {
        req: {
            wb.scopes([wire_scope.clone()]);
            wb.build()
        },
        fields_to_intern: Vec::new(),
        resolver: TxTestResolver { repo: repo.clone() },
    });
    // Reset the ordinal counter so `INJECT_AT_RESOLVE_REPO_CALL` counts only
    // `resolve_repo` calls made by the delete op below (see
    // `RaceInjectingResolver::reset_counter`'s doc).
    resolver.reset_counter();

    let mut b = Batch::new();
    b.id(2);
    b.try_delete(
        "del_parent",
        write::delete("parent").where_(filter::eq(scope.as_ref(), "id", 1_i64).unwrap()),
    )
    .unwrap();
    let resp = execute_batch(
        &{
            b.scopes([wire_scope.clone()]);
            b.build()
        },
        &resolver,
        None,
        None,
        Actor::System,
        "test",
    )
    .await;

    assert!(
        resolver.writer.lock().await.is_none(),
        "injected writer must have been consumed (race window must have fired)"
    );

    let parent_table = repo.get_table("parent").await.unwrap();
    let child_table = repo.get_table("child").await.unwrap();

    match resp {
        Err(e) => {
            assert_eq!(
                e.code(),
                Some("tx_conflict"),
                "cascade delete must abort with the coded SSI conflict, got: {e:?}"
            );
            // Parent survives an aborted delete; the raced-in child row
            // must NOT have been silently orphaned by a cascade that ran
            // against a stale (pre-race) snapshot.
            assert_eq!(row_count(&parent_table).await, 1);
            assert_eq!(
                row_count(&child_table).await,
                1,
                "the raced-in child row must still exist post-abort"
            );
        }
        Ok(_) => {
            // The delete won the race and committed: its cascade plan must
            // then have been built AFTER the race (impossible with the
            // deterministic single-shot injection above, since the writer
            // only ever fires once, before commit) — so this arm should be
            // unreachable in practice. If it ever is reached, the correct
            // invariant is still checkable: no orphan may exist.
            assert_eq!(row_count(&parent_table).await, 0, "parent was deleted");
            assert_eq!(
                row_count(&child_table).await,
                0,
                "if the delete committed, CASCADE must have removed the raced-in \
                 child row too — an orphan here would be silent data corruption"
            );
        }
    }
}

// ============================================================================
// 3. Quiescent-DB non-regression — no concurrent writer at all.
//
// An FK-parent delete with NO concurrent writer must NOT spuriously abort.
// Mirrors the spike's 50-trial quiescent test.
// ============================================================================

#[tokio::test]
async fn quiescent_restrict_delete_does_not_spuriously_abort() {
    for trial in 0..50 {
        let (resolver, repo) = setup_race_test(FkAction::Restrict).await;
        let wire_scope = test_repo_scope(&repo, "main").await;
        let (scope, _) =
            make_scope(&resolver, "parent", &["id", "name", "parent_id", "label"]).await;

        let mut b = Batch::new();
        b.id(1);
        b.try_insert(
            "ins_parent",
            write::insert("parent").row(doc().set("id", 1).unwrap().set("name", "Alice").unwrap()),
            scope.as_ref(),
        )
        .unwrap();
        execute_batch(
            &{
                b.scopes([wire_scope.clone()]);
                b.build()
            },
            &resolver,
            None,
            None,
            Actor::System,
            "test",
        )
        .await
        .unwrap();

        // No writer armed — `resolver.writer` stays `None`, so the
        // `resolve_repo` hook is a pure no-op observer.
        let mut b = Batch::new();
        b.id(2);
        b.try_delete(
            "del_parent",
            write::delete("parent").where_(filter::eq(scope.as_ref(), "id", 1_i64).unwrap()),
        )
        .unwrap();
        let resp = execute_batch(
            &{
                b.scopes([wire_scope.clone()]);
                b.build()
            },
            &resolver,
            None,
            None,
            Actor::System,
            "test",
        )
        .await;
        assert!(
            resp.is_ok(),
            "trial {trial}: quiescent FK-parent delete (no concurrent writer, \
             no matching child) must NOT spuriously abort under the Serializable \
             upgrade, got: {resp:?}"
        );
    }
}

// ============================================================================
// 4. Retry policy — a resolved race does not surface as a client error.
//
// The injected writer fires on the delete's FIRST attempt (as in test 1),
// but this time the writer's insert is immediately followed by a DELETE of
// that same raced-in row (still inside the SAME writer batch, committed
// before the outer delete's commit) — so by the time the outer delete
// retries, the conflicting row is already gone and the retry succeeds
// cleanly. This proves `retry_on_tx_conflict` swallows an already-resolved
// race instead of surfacing `tx_conflict` to the caller.
// ============================================================================

#[tokio::test]
async fn resolved_race_retried_transparently_no_client_visible_error() {
    let (resolver, repo) = setup_race_test(FkAction::Restrict).await;
    let wire_scope = test_repo_scope(&repo, "main").await;
    let (scope, _) = make_scope(&resolver, "parent", &["id", "name", "parent_id", "label"]).await;

    let mut b = Batch::new();
    b.id(1);
    b.try_insert(
        "ins_parent",
        write::insert("parent").row(doc().set("id", 1).unwrap().set("name", "Alice").unwrap()),
        scope.as_ref(),
    )
    .unwrap();
    execute_batch(
        &{
            b.scopes([wire_scope.clone()]);
            b.build()
        },
        &resolver,
        None,
        None,
        Actor::System,
        "test",
    )
    .await
    .unwrap();

    // Writer: insert a racing child reference, then immediately remove it
    // again — same batch (autocommit ops run sequentially), so by the time
    // the outer delete's SECOND attempt runs, no child row exists at all.
    // The FIRST attempt still aborts (its predicate conflicts with the
    // writer's insert — an insert-then-delete in the SAME repo still
    // publishes a footprint for the table, which is what the conflict scan
    // sees), but the retry re-plans against the now-quiescent state and
    // must succeed.
    let mut wb = Batch::new();
    wb.id(0_u64);
    wb.try_insert(
        "ins_child_race",
        write::insert("child").row(
            doc()
                .set("parent_id", 1)
                .unwrap()
                .set("label", "race")
                .unwrap(),
        ),
        scope.as_ref(),
    )
    .unwrap();
    wb.try_delete(
        "del_child_race",
        write::delete("child").where_(filter::eq(scope.as_ref(), "label", "race").unwrap()),
    )
    .unwrap();
    *resolver.writer.lock().await = Some(InjectedWriter {
        req: {
            wb.scopes([wire_scope.clone()]);
            wb.build()
        },
        fields_to_intern: Vec::new(),
        resolver: TxTestResolver { repo: repo.clone() },
    });
    // Reset the ordinal counter so `INJECT_AT_RESOLVE_REPO_CALL` counts only
    // `resolve_repo` calls made by the delete op below (see
    // `RaceInjectingResolver::reset_counter`'s doc).
    resolver.reset_counter();

    let mut b = Batch::new();
    b.id(2);
    b.try_delete(
        "del_parent",
        write::delete("parent").where_(filter::eq(scope.as_ref(), "id", 1_i64).unwrap()),
    )
    .unwrap();
    let resp = execute_batch(
        &{
            b.scopes([wire_scope.clone()]);
            b.build()
        },
        &resolver,
        None,
        None,
        Actor::System,
        "test",
    )
    .await;

    assert!(
        resp.is_ok(),
        "an already-resolved race (writer's conflicting change is gone by the \
         retry) must NOT surface tx_conflict to the caller — retry_on_tx_conflict \
         should have absorbed it transparently, got: {resp:?}"
    );

    let parent_table = repo.get_table("parent").await.unwrap();
    assert_eq!(
        row_count(&parent_table).await,
        0,
        "the retried delete must have actually committed"
    );
}

// ============================================================================
// 5. Never-yet-interned FK field — the scan must still run (and record its
// predicate) even when the child table's FK field was never interned.
//
// A brand-new child table (no row ever written, so "parent_id" has never
// been interned) races a concurrent insert. Confirms the fix in
// `fk_restrict.rs::child_has_reference` (F-28 Step 5 / memo §2.4): the
// field-id lookup gate must never sit in front of the `list_stream_tx`
// call in a way that skips the scan (and its SSI predicate recording)
// entirely.
// ============================================================================

#[tokio::test]
async fn never_interned_child_field_still_records_predicate_and_catches_race() {
    // Dedicated setup: unlike `setup_race_test` (which `intern_field_ids`es
    // child `parent_id` and would void this test's never-interned
    // precondition), this helper publishes only parent "id"/"name" and
    // derives the FK candidate id as `max_published_id() + 1` — the SAME id
    // the child schema path uses and the writer later publishes via
    // `fields_to_intern` (review-conflict resolution: schema path and
    // writer-exposed id must be exactly one id).
    let (resolver, repo, fk_field_id) = setup_race_test_never_interned(FkAction::Restrict).await;
    let wire_scope = test_repo_scope(&repo, "main").await;
    let (scope, _) = make_scope(&resolver, "parent", &["id", "name"]).await;

    // Seed the parent WITHOUT ever writing a row to `child` — so `child`'s
    // "parent_id" field has never been interned at the time the delete's
    // RESTRICT scan runs. Assert that precondition authoritatively with the
    // lookup-only probe, and pick field ids for the racing child row that
    // are guaranteed never interned (nothing above `max_published_id()`).
    let unused_base =
        assert_never_interned_and_first_unused_id(&repo, "child", &["parent_id", "label"]).await;
    // The schema's FK candidate id must be exactly the live first-unused id.
    assert_eq!(
        unused_base,
        fk_field_id.get(),
        "FK candidate id (schema path & writer) must equal max_published_id()+1"
    );
    let parent_id_fid = fk_field_id;
    let label_fid = FieldId::new(
        parent_id_fid
            .get()
            .checked_add(1)
            .expect("field id overflow"),
    )
    .expect("nonzero id");
    let mut b = Batch::new();
    b.id(1);
    b.try_insert(
        "ins_parent",
        write::insert("parent").row(doc().set("id", 1).unwrap().set("name", "Alice").unwrap()),
        scope.as_ref(),
    )
    .unwrap();
    execute_batch(
        &{
            b.scopes([wire_scope.clone()]);
            b.build()
        },
        &resolver,
        None,
        None,
        Actor::System,
        "test",
    )
    .await
    .unwrap();

    assert_eq!(
        assert_never_interned_and_first_unused_id(&repo, "child", &["parent_id", "label"]).await,
        unused_base,
        "seeding the parent must not intern the child's FK field before the race"
    );

    // Confirm the precondition: child table has zero rows, so "parent_id"
    // is genuinely never-interned at this point.
    let child_table_pre = repo.get_table("child").await.unwrap();
    assert_eq!(row_count(&child_table_pre).await, 0);

    // ------------------------------------------------------------------
    // Independent predicate-set oracle — direct `check_fk_restrict` probe.
    //
    // The end-to-end assertions below can only observe the IMPLICIT tx that
    // `execute_batch` hides. This oracle is deliberately separate: it calls
    // the production RESTRICT gate directly on a manually-created
    // Serializable `TxContext`, while the child FK field spelling is still
    // unpublished, and inspects `tx.predicate_set` itself. If the F-28 Step
    // 5 fix in `child_has_reference` (the unconditional `list_stream_tx`
    // construction) ever reverts, the scan short-circuits before recording
    // the `TableScan` predicate — but the RI barrier (recorded at
    // `any_child_references` ENTRY, before the field-id gate) would still
    // fire. Asserting BOTH, as distinct sets, catches exactly that
    // reversion shape.
    //
    // Re-run the lookup-only probe immediately before the call — this both
    // re-asserts the never-interned precondition and guarantees no child
    // `parent_id` interning happened since seeding (setup here never arms a
    // writer or touches `fields_to_intern`, so nothing could have).
    assert_never_interned_and_first_unused_id(&repo, "child", &["parent_id"]).await;
    let parent_table = repo.get_table("parent").await.unwrap();
    let child_token = child_table_pre.table_token();
    // Scope BOTH the probe tx and the snapshot guard (returned by
    // `begin_tx`) to this block: the guard owns the Serializable
    // registration, so dropping only `probe_tx` would leak the
    // registration into the race below and change its outcome.
    {
        let (probe_tx, _probe_snapshot) =
            repo.begin_tx(IsolationLevel::Serializable).await.unwrap();
        // Control: the predicate set must be empty BEFORE the probe call, so a
        // hit afterwards is attributable to the call itself.
        assert!(
            probe_tx.predicate_set.is_empty(),
            "control: predicate_set must be empty before the direct probe"
        );
        assert!(
            probe_tx.ri_barrier_tokens_is_empty(),
            "control: ri_barrier_tokens must be empty before the direct probe"
        );
        let info = parent_table.info_store_read_view();
        let refs = new_map();
        let ctx = info.filter_context(&refs).await.unwrap();
        let condition = filter::eq(scope.as_ref(), "id", 1_i64).unwrap();
        let rows = parent_table
            .select_rows_for_write(Some(&condition), &ctx, &probe_tx)
            .await
            .unwrap();
        assert_eq!(rows.len(), 1, "control: the parent row is there");
        crate::query::batch::fk_restrict::check_fk_restrict(
            &resolver,
            &crate::query::TableRef::with_repo("default", "parent"),
            &rows,
            "probe",
            &probe_tx,
        )
        .await
        .expect(
            "direct RESTRICT probe must pass — no child row exists to reference \
             the parent",
        );

        // The scan must have recorded a TableScan predicate on the CHILD table
        // despite the unresolved field id.
        let mut table_scan_tokens = Vec::new();
        probe_tx.predicate_set.with_iter(|dep| {
            if let PredicateDep::TableScan { table_token } = dep {
                table_scan_tokens.push(*table_token);
            }
        });
        assert!(
            table_scan_tokens.contains(&child_token),
            "RESTRICT scan must record a TableScan predicate on the child table \
             even though its FK field was never interned, got: {table_scan_tokens:?}"
        );
        // The RI barrier is recorded by the SAME call but into a DIFFERENT set
        // (`ri_barrier_tokens`) — assert it separately, so the oracle catches a
        // reversion where the barrier still fires but the scan/predicate no
        // longer does.
        let mut ri_tokens = Vec::new();
        probe_tx.ri_barrier_tokens.iter_sync(|&token| {
            ri_tokens.push(token);
            true
        });
        assert!(
            ri_tokens.contains(&child_token),
            "the same probe call must record the RI barrier on the child table, \
             got: {ri_tokens:?}"
        );
    }
    // End of predicate-set oracle — the precondition (never-interned FK
    // field, zero child rows) is preserved; the end-to-end race continues
    // below with the same setup.
    // ------------------------------------------------------------------

    // Re-run the lookup-only absence check immediately before arming the
    // writer — the direct probe must not have interned anything either.
    assert_eq!(
        assert_never_interned_and_first_unused_id(&repo, "child", &["parent_id", "label"]).await,
        unused_base,
        "the direct probe must not intern the child's FK field before the writer is armed"
    );
    // Arm the injected writer: the FIRST EVER row in `child`, referencing
    // the parent — this is exactly the moment "parent_id" gets interned,
    // racing the outer delete's scan.
    //
    // The row is supplied as a pre-lowered numeric `DVal::Map` (`row_dval`),
    // keyed by the never-interned `FieldId`s chosen above. The dictionary
    // route (`doc().set("parent_id", ..)` + a scope) is FORBIDDEN here: the
    // builder lowers textual keys via `touch_ind` on the shared interner,
    // which would intern "parent_id"/"label" before the race and void the
    // precondition. `row_dval` never consults the interner.
    let mut child_row = new_map::<FieldId, DVal>();
    child_row.insert(parent_id_fid, DVal::Int(1));
    child_row.insert(label_fid, DVal::String("first".to_string()));
    let mut wb = Batch::new();
    wb.id(0_u64);
    wb.try_insert(
        "ins_child_first_ever",
        write::insert("child").row_dval(DVal::Map(child_row)),
        scope.as_ref(),
    )
    .unwrap();
    *resolver.writer.lock().await = Some(InjectedWriter {
        req: {
            wb.scopes([wire_scope.clone()]);
            wb.build()
        },
        fields_to_intern: vec![
            ("parent_id".to_string(), parent_id_fid.get()),
            ("label".to_string(), label_fid.get()),
        ],
        resolver: TxTestResolver { repo: repo.clone() },
    });
    // Reset the ordinal counter so `INJECT_AT_RESOLVE_REPO_CALL` counts only
    // `resolve_repo` calls made by the delete op below (see
    // `RaceInjectingResolver::reset_counter`'s doc).
    resolver.reset_counter();

    let mut b = Batch::new();
    b.id(2);
    b.try_delete(
        "del_parent",
        write::delete("parent").where_(filter::eq(scope.as_ref(), "id", 1_i64).unwrap()),
    )
    .unwrap();
    let resp = execute_batch(
        &{
            b.scopes([wire_scope.clone()]);
            b.build()
        },
        &resolver,
        None,
        None,
        Actor::System,
        "test",
    )
    .await;

    assert!(
        resolver.writer.lock().await.is_none(),
        "injected writer must have been consumed (race window must have fired)"
    );

    // The race MUST be caught: if the never-interned-field gap were still
    // open, `child_has_reference` would short-circuit to `Ok(false)` BEFORE
    // ever constructing `list_stream_tx` — no predicate recorded — and this
    // delete would commit cleanly despite the race, leaving the freshly
    // inserted child row dangling.
    //
    // Either terminal error is acceptable (see the identical rationale in
    // `restrict_race_closed_end_to_end_via_execute_batch`): the FIRST
    // attempt catches the SSI conflict (`tx_conflict`), or
    // `retry_on_tx_conflict`'s retry re-scans against the now-committed
    // race and legitimately rejects with `fk_restrict`. Only a silent `Ok`
    // (the gap reopened) is the bug this test guards against.
    match resp {
        Err(e) => match e.code() {
            Some("tx_conflict") => {}
            Some("fk_restrict") => {
                let diag = format!("{e:?}");
                assert!(
                    diag.contains("row is still referenced"),
                    "a legitimate fk_restrict outcome must carry the target-\
                     specific 'row is still referenced' diagnostic (a bare \
                     code could also be a discovery/scan failure): {diag:?}"
                );
            }
            other => panic!(
                "must reject the race via a coded SSI conflict OR a legitimate \
                 fk_restrict, got code {other:?}: {e:?}"
            ),
        },
        Ok(_) => panic!(
            "the never-interned-FK-field gap must be closed: the scan (and its \
             predicate recording) must run even when the field id can't be \
             resolved at scan-construction time"
        ),
    }

    let parent_table = repo.get_table("parent").await.unwrap();
    let child_table = repo.get_table("child").await.unwrap();
    assert_eq!(row_count(&parent_table).await, 1, "parent must still exist");
    assert_eq!(
        row_count(&child_table).await,
        1,
        "the raced-in first-ever child row must still exist post-abort"
    );
}

// ============================================================================
// F-35 — on_update race closure.
//
