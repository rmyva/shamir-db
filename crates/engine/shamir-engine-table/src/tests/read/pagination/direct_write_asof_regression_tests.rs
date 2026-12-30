use super::*;
use crate::support::test_seams::write_barrier_hooks::DirectWritePostingsPauseHook;

/// Direct write around publication preserves sorted AS-OF keyset parity.
async fn direct_write_asof_window(kind: &'static str) {
    let (tbl, mvcc, gate) = make_mvcc_score_table().await;
    for score in [10, 20, 40, 50] {
        let _ = insert_score(&tbl, &mvcc, score, &format!("r{score}")).await;
    }
    let row = insert_score(&tbl, &mvcc, 30, "r30").await.0;
    let pinned = pinned_at(&gate);
    let interner = tbl.interner().get().await.unwrap();
    let mut moved = new_map();
    moved.insert(
        interner.touch_ind("score").unwrap().into_key(),
        InnerValue::Int(45),
    );
    moved.insert(
        interner.touch_ind("label").unwrap().into_key(),
        InnerValue::Str("r30-moved".to_owned()),
    );
    let moved = InnerValue::Map(moved);

    let hook = Arc::new(DirectWritePostingsPauseHook::default());
    tbl.set_direct_write_postings_pause_hook(Some(Arc::clone(&hook)));
    let writer_table = tbl.clone();
    let write = tokio::spawn(async move {
        match kind {
            "insert" => {
                let new_row = {
                    let interner = writer_table.interner().get().await.unwrap();
                    let mut map = new_map();
                    map.insert(
                        interner.touch_ind("score").unwrap().into_key(),
                        InnerValue::Int(25),
                    );
                    map.insert(
                        interner.touch_ind("label").unwrap().into_key(),
                        InnerValue::Str("late25".to_owned()),
                    );
                    writer_table.interner().persist().await.unwrap();
                    InnerValue::Map(map)
                };
                let _id = writer_table.insert(&new_row).await.unwrap();
            }
            "set" => {
                let _updated = writer_table.set(row, &moved).await.unwrap();
            }
            "delete" => {
                let _deleted = writer_table.delete(row).await.unwrap();
            }
            _ => unreachable!(),
        }
    });
    hook.wait_until_parked().await;
    assert_eq!(gate.visible_floor(), pinned);

    let refs = new_map();
    let ctx = FilterContext::new(interner, &refs);
    let keyset = seek_query_asc(interner, i64::MIN, 10, pinned, None);
    let scan = baseline_asc_page(interner, i64::MIN, 10, pinned);
    let during = tbl.read(&keyset, &ctx).await.unwrap();
    let during_scan = tbl.read(&scan, &ctx).await.unwrap();
    assert_eq!(baseline_scores(&during), baseline_scores(&during_scan));
    assert_eq!(baseline_scores(&during), [10, 20, 30, 40, 50]);
    assert_seek_path(&during);

    hook.release();
    write.await.unwrap();
    let new_pin = pinned_at(&gate);
    assert!(new_pin > pinned);
    let after_old_keyset = tbl.read(&keyset, &ctx).await.unwrap();
    let after_old_scan = tbl.read(&scan, &ctx).await.unwrap();
    assert_fullscan_path(&after_old_keyset);
    assert_eq!(
        baseline_scores(&after_old_keyset),
        baseline_scores(&after_old_scan)
    );
    assert_eq!(baseline_scores(&after_old_keyset), [10, 20, 30, 40, 50]);

    let new_keyset = seek_query_asc(interner, i64::MIN, 10, new_pin, None);
    let new_scan = baseline_asc_page(interner, i64::MIN, 10, new_pin);
    let after_new_keyset = tbl.read(&new_keyset, &ctx).await.unwrap();
    let after_new_scan = tbl.read(&new_scan, &ctx).await.unwrap();
    assert_eq!(
        baseline_scores(&after_new_keyset),
        baseline_scores(&after_new_scan)
    );
    match kind {
        "insert" => assert_eq!(baseline_scores(&after_new_keyset), [10, 20, 25, 30, 40, 50]),
        "set" => assert_eq!(baseline_scores(&after_new_keyset), [10, 20, 40, 45, 50]),
        "delete" => assert_eq!(baseline_scores(&after_new_keyset), [10, 20, 40, 50]),
        _ => unreachable!(),
    }
}

#[tokio::test]
async fn asof_keyset_matches_full_scan_around_direct_write_publish() {
    for kind in ["insert", "set", "delete"] {
        direct_write_asof_window(kind).await;
    }
}
