//! Replacement publication-order regressions.

use std::sync::atomic::Ordering;
use std::sync::Arc;

use super::super::{replace_account_with_limit, JackIndex, JackKeyHint};

fn inactive_hint(user_id: [u8; 16], kid: &str, revoked_at_ns: u64) -> JackKeyHint {
    JackKeyHint {
        user_id,
        kid: kid.to_string(),
        public_key: [kid.as_bytes()[0]; 32],
        user_name: Arc::from(format!("user-{}", user_id[0])),
        active: false,
        revoked_at_ns: Some(revoked_at_ns),
    }
}

fn active_hint(user_id: [u8; 16], kid: &str) -> JackKeyHint {
    JackKeyHint {
        user_id,
        kid: kid.to_string(),
        public_key: [kid.as_bytes()[0]; 32],
        user_name: Arc::from(format!("user-{}", user_id[0])),
        active: true,
        revoked_at_ns: None,
    }
}

#[test]
fn full_index_replacement_publishes_decreases_before_growth() {
    let index = JackIndex::new();
    let displaced_user = [1; 16];
    let replaced_user = [2; 16];
    let limit = 4;

    replace_account_with_limit(
        &index,
        &displaced_user,
        vec![
            (
                "z-old-unrelated".into(),
                inactive_hint(displaced_user, "z-old-unrelated", 1),
            ),
            (
                "active-stable".into(),
                active_hint(displaced_user, "active-stable"),
            ),
        ],
        limit,
    );
    replace_account_with_limit(
        &index,
        &replaced_user,
        (2..=4)
            .map(|timestamp| {
                let kid = format!("z-old-target-{timestamp}");
                (kid.clone(), inactive_hint(replaced_user, &kid, timestamp))
            })
            .collect(),
        limit,
    );
    assert_eq!(
        index.published_inactive_hint_count.load(Ordering::Relaxed),
        limit
    );

    // Observe this replacement alone. The counters are updated by store_key_entry
    // after each entry publication, without rescanning the index per store.
    index
        .published_inactive_hint_peak
        .store(limit, Ordering::Relaxed);
    replace_account_with_limit(
        &index,
        &replaced_user,
        (10..=13)
            .map(|timestamp| {
                let kid = format!("a-new-target-{timestamp}");
                (kid.clone(), inactive_hint(replaced_user, &kid, timestamp))
            })
            .collect(),
        limit,
    );

    assert_eq!(
        index.published_inactive_hint_peak.load(Ordering::Relaxed),
        limit,
        "published inactive-hint count must never overshoot the cap"
    );
    assert_eq!(
        index.published_inactive_hint_count.load(Ordering::Relaxed),
        limit
    );
    assert!(index
        .by_key_id
        .peek_with("z-old-unrelated", |_, _| ())
        .is_none());
    assert!(index
        .by_key_id
        .peek_with("active-stable", |_, entry| entry
            .hints
            .iter()
            .any(|hint| hint.user_id == displaced_user && hint.active))
        .unwrap_or(false));
    assert!((2..=4).all(|timestamp| {
        index
            .by_key_id
            .peek_with(&format!("z-old-target-{timestamp}"), |_, _| ())
            .is_none()
    }));
    assert!((10..=13).all(|timestamp| {
        index
            .by_key_id
            .peek_with(&format!("a-new-target-{timestamp}"), |_, _| ())
            .is_some()
    }));
    let displaced_ids = index
        .by_user_id
        .read_sync(&displaced_user, |_, ids| ids.clone())
        .expect("unrelated account active membership remains");
    assert_eq!(displaced_ids, vec!["active-stable"]);
    let target_ids = index
        .by_user_id
        .read_sync(&replaced_user, |_, ids| ids.clone())
        .expect("replacement account membership");
    assert_eq!(target_ids.len(), limit);
    assert!(target_ids
        .iter()
        .all(|key_id| key_id.starts_with("a-new-target-")));
}

#[test]
fn bulk_displacement_filters_each_account_membership_once() {
    let index = JackIndex::new();
    let displaced_user = [3; 16];
    let replacing_user = [4; 16];
    let limit = 4;
    let displaced_count = 4;

    let mut displaced_entries = (0..displaced_count)
        .map(|number| {
            let kid = format!("z-displaced-{number}");
            (
                kid.clone(),
                inactive_hint(displaced_user, &kid, number as u64 + 1),
            )
        })
        .collect::<Vec<_>>();
    displaced_entries.push((
        "active-stable".into(),
        active_hint(displaced_user, "active-stable"),
    ));
    replace_account_with_limit(&index, &displaced_user, displaced_entries, limit);

    index
        .removed_membership_filter_count
        .store(0, Ordering::Relaxed);
    replace_account_with_limit(
        &index,
        &replacing_user,
        (0..displaced_count)
            .map(|number| {
                let kid = format!("a-replacing-{number}");
                (
                    kid.clone(),
                    inactive_hint(replacing_user, &kid, 10 + number as u64),
                )
            })
            .collect(),
        limit,
    );

    assert_eq!(
        index
            .removed_membership_filter_count
            .load(Ordering::Relaxed),
        1,
        "all removed key ids for one displaced account must be filtered in one pass"
    );
    assert_eq!(
        index
            .by_user_id
            .read_sync(&displaced_user, |_, ids| ids.clone())
            .expect("active membership remains"),
        vec!["active-stable"]
    );
    assert!((0..displaced_count).all(|number| {
        index
            .by_key_id
            .peek_with(&format!("z-displaced-{number}"), |_, _| ())
            .is_none()
    }));
}
