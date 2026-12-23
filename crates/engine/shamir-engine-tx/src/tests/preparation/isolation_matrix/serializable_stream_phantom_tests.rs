//! Serializable streaming-range phantom schedule — proven cause attribution.
//!
//! `filter_stream_tx` under Serializable records a PRECISE `IndexRange`
//! predicate dep (via `predicate_to_index_range_in_ctx` over the table's
//! sorted index) and the yielded keys' read-set entries; Phase 2-bis
//! (`tx/preparation/pre_commit/locked.rs`) validates those deps against the
//! commit window at commit time.
//!
//! The documented limitation is therefore NOT "streams install no predicate":
//! with a concurrent Serializable writer (which publishes a footprint with
//! `inserted_index_keys` at commit — `build_footprint_from_tx`) the phantom
//! insert IS detected and the reader aborts with `PhantomConflict`. The
//! phantom only materializes when the concurrent writer is Snapshot-isolated
//! and publishes NO footprint — proven here against the streaming path AND
//! a matching non-streaming index range read (`lookup_range_tx`, same
//! Serializable-writer shape), so the difference is attributable to the
//! missing writer footprint, not to streaming.
//!
//! NOTE (UNVERIFIED): the previously documented "streaming range phantoms
//! slip through" limitation cell is NOT verified by this suite. Docs and
//! code conflict: `filter_stream_tx` records a precise `IndexRange`
//! predicate dep and the Serializable writer's footprint IS validated
//! against it (Phase 2-bis) — the code does not distinguish streaming from
//! non-streaming range reads. Covered cells: streaming + Serializable
//! writer => `PhantomConflict`; streaming + Snapshot (footprint-less)
//! writer => commits; non-streaming control with the SAME Serializable
//! writer shape => `PhantomConflict`, making the streaming/non-streaming
//! pair results equivalent.

use shamir_query_types::filter::{Filter, FilterValue};
use shamir_query_types::read::{FieldId, FieldTarget, IdPath};
use shamir_tx::IsolationLevel;
use shamir_types::core::interner::TouchInd;
use shamir_types::types::common::new_map_wc;
use shamir_types::types::value::InnerValue;

use crate::query::filter::eval_context::FilterContext;
use crate::table::table_manager::table_token_for;
use crate::table::TableConfig;
use crate::tx::CommitError;

use super::support::{bounded, collect_stream_bounded, make_repo};

/// Interned id of the sorted index `name` (matches the `index_id` recorded
/// in `PredicateDep::IndexRange` — `predicate_handle_one` uses
/// `def.name_interned`).
async fn index_name_id(tbl: &crate::table::table_manager::TableManager, name: &str) -> u64 {
    let interner = tbl.interner().get().await.unwrap();
    match interner.touch_ind(name).unwrap() {
        TouchInd::Exists(k) | TouchInd::New(k) => k.id(),
    }
}

/// Interned id of the `age` field (the map key the records use).
async fn age_field_id(tbl: &crate::table::table_manager::TableManager) -> u64 {
    let interner = tbl.interner().get().await.unwrap();
    match interner.touch_ind("age").unwrap() {
        TouchInd::Exists(k) | TouchInd::New(k) => k.id(),
    }
}

/// `{age: n}` map record under the pre-interned `age` field id.
fn age_record(age_field: u64, age: i64) -> InnerValue {
    let mut m = new_map_wc(1);
    m.insert(
        shamir_types::core::interner::InternerKey::new(age_field),
        InnerValue::Int(age),
    );
    InnerValue::Map(m)
}

/// Table fixture shared by all three schedules: table "t" with a sorted
/// index on the `age` field so a `Gte` filter maps to a precise `IndexRange`.
async fn make_indexed_table(
    repo: &crate::repo::repo_instance::RepoInstance,
) -> crate::table::table_manager::TableManager {
    repo.add_table_for_test(TableConfig::new("t"));
    let tbl = repo.get_table("t").await.unwrap();
    tbl.create_sorted_index("by_age", &["age"]).await.unwrap();
    tbl
}

fn gte_age_filter(age_field: u64, lo: i64) -> crate::query::filter::Filter {
    crate::query::filter::Filter::Gte {
        field: FieldTarget::Source(IdPath::new(vec![FieldId::new(age_field).unwrap()]).unwrap()),
        value: crate::query::filter::FilterValue::Int(lo),
    }
}

// ============================================================================
// Streaming path.
// ============================================================================

/// Streaming range scan + concurrent SERIALIZABLE writer. The writer emits a
/// footprint (its insert's sorted-index posting lands in
/// `inserted_index_keys`), so Phase 2-bis must detect the range phantom and
/// abort the reader with exactly `PhantomConflict` naming the IndexRange dep.
/// This is the cell's ACTUAL behavior: streaming records a precise predicate;
/// detection fails only when the writer has no footprint.
#[tokio::test]
async fn serializable_stream_range_phantom_detected_with_serializable_writer_footprint() {
    let repo = make_repo();
    let tbl = make_indexed_table(&repo).await;
    let token = table_token_for("t");
    let age_field = age_field_id(&tbl).await;

    // Seed one row OUTSIDE the scanned range (age >= 10).
    let outside = tbl.insert(&age_record(age_field, 5)).await.unwrap();

    // T1 (Serializable) streams the filtered range: age >= 10.
    let (t1, _g1) = repo.begin_tx(IsolationLevel::Serializable).await.unwrap();
    let interner = tbl.interner().get().await.unwrap();
    let refs = shamir_types::types::common::new_map();
    let ctx = crate::query::filter::eval_context::FilterContext::new(interner, &refs);
    let filter = gte_age_filter(age_field, 10);
    let stream = tbl
        .filter_stream_tx(Some(&t1), 10, &filter, &ctx)
        .await
        .unwrap();
    let seen = collect_stream_bounded(stream).await;
    assert!(
        seen.is_empty(),
        "range age >= 10 must not match the age=5 seed; got {seen:?}"
    );

    // Non-vacuous: the precise IndexRange dep was recorded (NOT a coarse
    // TableScan) — this is what makes the footprint comparison meaningful.
    let mut found_index_range = false;
    t1.predicate_set.with_iter(|dep| {
        if let shamir_tx::predicate_set::PredicateDep::IndexRange { table_token: t, .. } = dep {
            if *t == token {
                found_index_range = true;
            }
        }
    });
    assert!(
        found_index_range,
        "filter_stream_tx with Gte on the sorted-indexed age field must record an IndexRange dep"
    );

    // T2 (Serializable — publishes a footprint) concurrently inserts a
    // phantom row INTO the scanned range and commits.
    let (mut t2, _g2) = repo.begin_tx(IsolationLevel::Serializable).await.unwrap();
    let phantom = tbl
        .insert_tx(&age_record(age_field, 35), Some(&mut t2))
        .await
        .unwrap();
    let t2_out = bounded("T2 commit", repo.commit_tx(t2))
        .await
        .expect("the Serializable phantom writer must commit");
    assert!(t2_out.commit_version > t1.snapshot_version);
    assert_ne!(phantom, outside);

    // T1 writes its own (range-external) row and commits: the phantom must
    // abort it via Phase 2-bis, exactly with `PhantomConflict`.
    let mut t1 = t1;
    tbl.insert_tx(&age_record(age_field, 1), Some(&mut t1))
        .await
        .unwrap();
    let t1_commit = bounded("T1 commit", repo.commit_tx(t1)).await;
    match t1_commit {
        Err(CommitError::PhantomConflict { dep }) => {
            assert!(
                dep.contains("IndexRange"),
                "the conflicting dep must be the recorded IndexRange: {dep}"
            );
        }
        other => panic!(
            "streaming range reader must abort with PhantomConflict once the concurrent \
             Serializable writer's footprint lands inside the range; got {:?}",
            other.map(|_| "Ok").unwrap_or("Err(other)")
        ),
    }
}

/// Streaming range scan + concurrent SNAPSHOT writer — the documented
/// limitation cell. The Snapshot writer publishes no footprint
/// (`build_footprint_from_tx` is empty off Serializable), so Phase 2-bis has
/// nothing to conflict against and the reader commits despite the phantom.
/// Same schedule shape as the Serializable-writer test above; only the
/// writer's isolation (and therefore its footprint) differs.
// Allowed: docs/guide-docs/KNOWN_LIMITATIONS.md §SSI streaming-range — the footprint-less Snapshot writer publishes nothing for Phase 2-bis, so the range phantom commits (see module note: docs vs code conflict; this cell isolates the missing writer footprint, not streaming).
#[tokio::test]
async fn serializable_stream_range_phantom_commits_against_snapshot_writer_no_footprint() {
    let repo = make_repo();
    let tbl = make_indexed_table(&repo).await;
    let age_field = age_field_id(&tbl).await;

    let outside = tbl.insert(&age_record(age_field, 5)).await.unwrap();

    let (t1, _g1) = repo.begin_tx(IsolationLevel::Serializable).await.unwrap();
    let interner = tbl.interner().get().await.unwrap();
    let refs = shamir_types::types::common::new_map();
    let ctx = crate::query::filter::eval_context::FilterContext::new(interner, &refs);
    let filter = gte_age_filter(age_field, 10);
    let stream = tbl
        .filter_stream_tx(Some(&t1), 10, &filter, &ctx)
        .await
        .unwrap();
    let seen = collect_stream_bounded(stream).await;
    assert!(seen.is_empty());

    // T2 (Snapshot — publishes NO footprint) inserts into the range.
    let (mut t2, _g2) = repo.begin_tx(IsolationLevel::Snapshot).await.unwrap();
    let phantom = tbl
        .insert_tx(&age_record(age_field, 35), Some(&mut t2))
        .await
        .unwrap();
    let t2_out = bounded("T2 commit", repo.commit_tx(t2))
        .await
        .expect("the Snapshot phantom writer must commit");
    assert!(t2_out.commit_version > t1.snapshot_version);
    assert_ne!(phantom, outside);

    // T1 commits: the phantom is invisible to Phase 2-bis (no writer
    // footprint in the commit window) — the documented limitation.
    let mut t1 = t1;
    tbl.insert_tx(&age_record(age_field, 1), Some(&mut t1))
        .await
        .unwrap();
    let t1_out = bounded("T1 commit", repo.commit_tx(t1)).await.expect(
        "the range phantom against a footprint-less Snapshot writer is the documented \
             SSI limitation; T1 must commit",
    );
    assert!(t1_out.commit_version > t2_out.commit_version);

    // Non-vacuous: the phantom really is committed and outside T1's view —
    // a fresh reader sees it, T1's stream did not.
    let after = collect_stream_bounded(tbl.list_stream_tx(None, 10)).await;
    assert_eq!(after.len(), 3);
    assert!(after.iter().any(|(rid, _)| *rid == phantom));
}

// ============================================================================
// Non-streaming control (same shape, indexed range read — `lookup_range_tx`).
// ============================================================================

/// Non-streaming control, same shape as the streaming Serializable-writer
/// test: T1 arms the SAME IndexRange predicate via the indexed range read
/// `SortedIndexManager::lookup_range_tx` (no stream), and a concurrent
/// SERIALIZABLE writer — which, like the streaming test's writer, publishes
/// a footprint with `inserted_index_keys` — inserts into the range. The
/// reader must abort with exactly `CommitError::PhantomConflict`, matching
/// the streaming cell: streaming vs non-streaming predicate capture is
/// equivalent once the writer has a footprint.
#[tokio::test]
async fn serializable_index_range_read_control_phantom_conflict_with_serializable_writer_footprint()
{
    let repo = make_repo();
    let tbl = make_indexed_table(&repo).await;
    let token = table_token_for("t");
    let idx_id = index_name_id(&tbl, "by_age").await;
    let age_field = age_field_id(&tbl).await;

    let inside = tbl.insert(&age_record(age_field, 15)).await.unwrap();

    // T1 (Serializable) reads the range age >= 10 through the sorted index —
    // NOT through a stream.
    let (t1, _g1) = repo.begin_tx(IsolationLevel::Serializable).await.unwrap();
    let mut lo = Vec::new();
    shamir_types::core::sort_codec::encode_i64(&mut lo, 10);
    let rids = tbl
        .sorted_indexes()
        .lookup_range_tx(token, idx_id, Some(&lo), None, Some(&t1))
        .await
        .unwrap();
    assert_eq!(
        rids,
        vec![inside],
        "range age >= 10 must match the age=15 seed"
    );

    // Same precise IndexRange dep as the streaming path.
    let mut found_index_range = false;
    t1.predicate_set.with_iter(|dep| {
        if let shamir_tx::predicate_set::PredicateDep::IndexRange { table_token: t, .. } = dep {
            if *t == token {
                found_index_range = true;
            }
        }
    });
    assert!(
        found_index_range,
        "lookup_range_tx must record an IndexRange dep"
    );

    // Serializable writer inserts into the range and commits — publishes a
    // footprint (its sorted-index posting lands in `inserted_index_keys`),
    // exactly like the streaming test's Serializable writer.
    let (mut t2, _g2) = repo.begin_tx(IsolationLevel::Serializable).await.unwrap();
    let phantom = tbl
        .insert_tx(&age_record(age_field, 20), Some(&mut t2))
        .await
        .unwrap();
    let t2_out = bounded("T2 commit", repo.commit_tx(t2))
        .await
        .expect("the Serializable phantom writer must commit");
    assert!(t2_out.commit_version > t1.snapshot_version);

    // T1 commits: same outcome as the streaming cell — the footprint lands
    // inside the recorded IndexRange, so Phase 2-bis aborts T1 exactly with
    // `PhantomConflict` naming the IndexRange dep. The streaming and
    // non-streaming cells are equivalent; any residual "streaming range"
    // limitation documented elsewhere is UNVERIFIED by this suite.
    let mut t1 = t1;
    tbl.insert_tx(&age_record(age_field, 1), Some(&mut t1))
        .await
        .unwrap();
    let t1_commit = bounded("T1 commit", repo.commit_tx(t1)).await;
    match t1_commit {
        Err(CommitError::PhantomConflict { dep }) => {
            assert!(
                dep.contains("IndexRange"),
                "the conflicting dep must be the recorded IndexRange: {dep}"
            );
        }
        other => panic!(
            "non-streaming range reader must abort with PhantomConflict once the concurrent \
             Serializable writer's footprint lands inside the range, matching the streaming \
             cell; got {:?}",
            other.map(|_| "Ok").unwrap_or("Err(other)")
        ),
    }
    assert_ne!(phantom, inside);
}

// ============================================================================
// Numbers of the other type.
// ============================================================================

/// A range over a sorted field covers integers and floats alike: a
/// Serializable reader with a float bound meets an inserted integer, one with
/// an integer bound an inserted float. A Snapshot reader records nothing.
#[tokio::test]
async fn a_range_phantom_of_the_other_numeric_type_is_detected() {
    let cases = [
        (FilterValue::Float(1.5), InnerValue::Int(10)),
        (FilterValue::Int(1), InnerValue::F64(10.5)),
    ];
    for isolation in [IsolationLevel::Serializable, IsolationLevel::Snapshot] {
        for (bound, inserted) in cases.clone() {
            let repo = make_repo();
            let tbl = make_indexed_table(&repo).await;
            let age_field = age_field_id(&tbl).await;
            let mut filter = gte_age_filter(age_field, 0);
            if let Filter::Gte { value, .. } = &mut filter {
                *value = bound.clone();
            }

            let (mut reader, _g1) = repo.begin_tx(isolation).await.unwrap();
            let interner = tbl.interner().get().await.unwrap();
            let refs = shamir_types::types::common::new_map();
            let ctx = FilterContext::new(interner, &refs);
            let stream = tbl
                .filter_stream_tx(Some(&reader), 10, &filter, &ctx)
                .await
                .unwrap();
            assert!(collect_stream_bounded(stream).await.is_empty());

            let (mut writer, _g2) = repo.begin_tx(IsolationLevel::Serializable).await.unwrap();
            let mut record = new_map_wc(1);
            record.insert(
                shamir_types::core::interner::InternerKey::new(age_field),
                inserted,
            );
            tbl.insert_tx(&InnerValue::Map(record), Some(&mut writer))
                .await
                .unwrap();
            bounded("writer commit", repo.commit_tx(writer))
                .await
                .expect("the writer commits");

            tbl.insert_tx(&age_record(age_field, -100), Some(&mut reader))
                .await
                .unwrap();
            let outcome = bounded("reader commit", repo.commit_tx(reader)).await;
            if isolation == IsolationLevel::Serializable {
                assert!(
                    matches!(outcome, Err(CommitError::PhantomConflict { .. })),
                    "bound {bound:?} must see the insert"
                );
            } else {
                assert!(outcome.is_ok(), "a Snapshot reader has no predicates");
            }
        }
    }
}
