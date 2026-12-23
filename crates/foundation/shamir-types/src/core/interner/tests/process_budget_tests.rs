use crate::core::interner::{
    process_interner_budget, process_resident_bytes, resident_name_cost, Interner, InternerError,
    InternerKey, InternerQuota, InternerQuotaKind, ProcessBudgetUsage, ProcessInternerBudget,
    ProcessInternerQuota, TouchInd, UserKey, DEFAULT_PROCESS_MAX_NAMES,
    DEFAULT_PROCESS_MAX_NAME_BYTES, INTERNER_NAME_COPIES, INTERNER_PER_NAME_OVERHEAD_BYTES,
};
use std::sync::{Arc, Barrier};
use std::thread;

#[test]
fn process_default_limits_are_finite_m2_2() {
    assert_eq!(DEFAULT_PROCESS_MAX_NAMES, 4_000_000);
    assert_eq!(DEFAULT_PROCESS_MAX_NAME_BYTES, 256 * 1024 * 1024);
    assert_eq!(
        process_interner_budget().quota(),
        ProcessInternerQuota::new(DEFAULT_PROCESS_MAX_NAMES, DEFAULT_PROCESS_MAX_NAME_BYTES)
    );
}

#[test]
fn resident_cost_counts_both_copies_and_overhead() {
    assert_eq!(
        resident_name_cost(5),
        5 * INTERNER_NAME_COPIES + INTERNER_PER_NAME_OVERHEAD_BYTES
    );
    assert_eq!(
        process_resident_bytes(3, 10),
        10 * INTERNER_NAME_COPIES + 3 * INTERNER_PER_NAME_OVERHEAD_BYTES
    );

    let budget = Arc::new(ProcessInternerBudget::new(ProcessInternerQuota::new(
        10, 1_024,
    )));
    let interner = Interner::with_process_budget(Arc::clone(&budget));
    assert!(matches!(interner.touch_ind("abc"), Ok(TouchInd::New(_))));
    assert_eq!(budget.names(), 1);
    assert_eq!(budget.logical_bytes(), 3);
    assert_eq!(budget.resident_bytes(), resident_name_cost(3));
}

#[test]
fn admission_under_at_and_over_budget_refuses_without_partial_state() {
    let limit_bytes = 6; // logical UTF-8 bytes of the three 3-byte names
    let budget = Arc::new(ProcessInternerBudget::new(ProcessInternerQuota::new(
        2,
        limit_bytes,
    )));
    let interner = Interner::with_process_budget(Arc::clone(&budget));

    assert!(matches!(interner.touch_ind("one"), Ok(TouchInd::New(_))));
    assert!(matches!(interner.touch_ind("two"), Ok(TouchInd::New(_))));
    assert_eq!(
        budget.usage(),
        ProcessBudgetUsage {
            names: 2,
            logical_bytes: 6,
            resident_bytes: 2 * resident_name_cost(3),
            max_names: 2,
            max_bytes: limit_bytes,
            rejections: 0,
        }
    );

    let generation = interner.generation();
    assert_eq!(
        interner.touch_ind("tri"),
        Err(InternerError::QuotaExceeded {
            label: String::new(),
            kind: InternerQuotaKind::Names,
            limit: 2,
        })
    );
    assert_eq!(interner.len(), 2);
    assert_eq!(interner.generation(), generation);
    assert_eq!(interner.get_ind("tri"), None);
    assert_eq!(interner.quota_usage(), (2, 6));
    assert_eq!(
        budget.usage(),
        ProcessBudgetUsage {
            names: 2,
            logical_bytes: 6,
            resident_bytes: 2 * resident_name_cost(3),
            max_names: 2,
            max_bytes: limit_bytes,
            rejections: 1,
        }
    );

    let touched = interner.touch_ind("one").unwrap();
    assert!(matches!(&touched, TouchInd::Exists(_)));
    assert!(!touched.is_new());
    assert_eq!(interner.len(), 2);
    assert_eq!(interner.generation(), generation);
    assert_eq!(interner.quota_usage(), (2, 6));
    assert_eq!(
        budget.usage(),
        ProcessBudgetUsage {
            names: 2,
            logical_bytes: 6,
            resident_bytes: 2 * resident_name_cost(3),
            max_names: 2,
            max_bytes: limit_bytes,
            rejections: 1,
        }
    );

    let byte_budget = Arc::new(ProcessInternerBudget::new(ProcessInternerQuota::new(
        10,
        limit_bytes,
    )));
    let byte_interner = Interner::with_process_budget(Arc::clone(&byte_budget));
    assert!(byte_interner.touch_ind("one").is_ok());
    assert!(byte_interner.touch_ind("two").is_ok());
    assert_eq!(
        byte_interner.touch_ind("tri"),
        Err(InternerError::QuotaExceeded {
            label: String::new(),
            kind: InternerQuotaKind::Bytes,
            limit: limit_bytes,
        })
    );
    assert_eq!(byte_interner.len(), 2);
    assert_eq!(byte_interner.get_ind("tri"), None);
    assert_eq!(byte_interner.quota_usage(), (2, 6));
    assert_eq!(
        byte_budget.usage(),
        ProcessBudgetUsage {
            names: 2,
            logical_bytes: 6,
            resident_bytes: 2 * resident_name_cost(3),
            max_names: 10,
            max_bytes: limit_bytes,
            rejections: 1,
        }
    );
}

#[test]
fn every_admission_path_charges_and_rolls_back() {
    let budget = Arc::new(ProcessInternerBudget::new(ProcessInternerQuota::new(
        10, 1_000_000,
    )));
    let interner = Interner::with_process_budget(Arc::clone(&budget));

    assert!(interner.touch_ind_unmetered("seed").is_ok());
    assert_eq!(budget.names(), 1);
    assert_eq!(budget.logical_bytes(), 4);
    assert_eq!(budget.resident_bytes(), resident_name_cost(4));

    assert_eq!(interner.touch_with_id("explicit", 7), Ok(()));
    assert_eq!(budget.names(), 2);
    assert_eq!(budget.logical_bytes(), 12);
    assert_eq!(
        budget.resident_bytes(),
        resident_name_cost(4) + resident_name_cost(8)
    );

    let charged = budget.usage();
    assert_eq!(interner.touch_with_id("explicit", 7), Ok(()));
    assert_eq!(budget.usage(), charged);

    let rollback_budget = Arc::new(ProcessInternerBudget::new(ProcessInternerQuota::new(
        10, 1_000_000,
    )));
    let rollback = Interner::with_process_budget(Arc::clone(&rollback_budget));
    let quota_before = rollback.quota_usage();
    let budget_before = rollback_budget.usage();
    assert_eq!(quota_before, (0, 0));
    assert_eq!(budget_before.names, 0);

    Interner::fail_next_reverse_set_for_test();
    assert!(matches!(
        rollback.touch_ind("x"),
        Err(InternerError::IdCollision { .. })
    ));
    assert_eq!(rollback.quota_usage(), quota_before);
    assert_eq!(rollback_budget.usage(), budget_before);
    assert_eq!(rollback.get_ind("x"), None);

    Interner::fail_next_reverse_set_for_test();
    assert!(matches!(
        rollback.touch_with_id("y", 5),
        Err(InternerError::IdCollision { .. })
    ));
    assert_eq!(rollback.quota_usage(), quota_before);
    assert_eq!(rollback_budget.usage(), budget_before);
    assert_eq!(rollback.get_ind("y"), None);

    let tight_budget = Arc::new(ProcessInternerBudget::new(ProcessInternerQuota::new(
        1, 1_000_000,
    )));
    let tight = Interner::with_process_budget(Arc::clone(&tight_budget));
    assert!(tight.touch_ind_unmetered("first").is_ok());
    let limit_err = tight.touch_ind_unmetered("second").unwrap_err();
    assert!(matches!(
        limit_err,
        InternerError::QuotaExceeded {
            kind: InternerQuotaKind::Names,
            limit: 1,
            ..
        }
    ));
    assert_eq!(tight.len(), 1);
    assert_eq!(tight.get_ind("second"), None);
    assert_eq!(tight.quota_usage(), (1, 5));
    assert_eq!(tight_budget.names(), 1);
    assert_eq!(tight_budget.logical_bytes(), 5);
    assert_eq!(tight_budget.resident_bytes(), resident_name_cost(5));
    assert_eq!(tight_budget.rejections(), 1);
}

#[test]
fn drop_releases_full_charge_for_rebuild() {
    let cost = resident_name_cost(4);
    let budget = Arc::new(ProcessInternerBudget::new(ProcessInternerQuota::new(
        3, 12, // logical bytes: three 4-byte names
    )));
    {
        let interner = Interner::with_process_budget(Arc::clone(&budget));
        assert!(interner.touch_ind("aaaa").is_ok());
        assert!(interner.touch_ind("bbbb").is_ok());
        assert_eq!(budget.names(), 2);
    }
    assert_eq!(
        budget.usage(),
        ProcessBudgetUsage {
            names: 0,
            logical_bytes: 0,
            resident_bytes: 0,
            max_names: 3,
            max_bytes: 12,
            rejections: 0,
        }
    );

    let rebuilt = Interner::with_process_budget(Arc::clone(&budget));
    for name in ["cccc", "dddd", "eeee"] {
        assert!(rebuilt.touch_ind(name).is_ok());
    }
    assert_eq!(budget.names(), 3);
    assert_eq!(budget.resident_bytes(), 3 * cost);
}

#[test]
fn shared_budget_counts_all_repositories_and_releases_per_drop() {
    let budget = Arc::new(ProcessInternerBudget::new(ProcessInternerQuota::new(
        2, 1_024,
    )));
    let first = Interner::with_process_budget(Arc::clone(&budget));
    let second = Interner::with_process_budget(Arc::clone(&budget));

    assert!(first.touch_ind("alpha").is_ok());
    assert!(second.touch_ind("beta").is_ok());
    assert_eq!(budget.names(), 2);

    let err = second.touch_ind("gamma").unwrap_err();
    assert!(matches!(
        err,
        InternerError::QuotaExceeded {
            kind: InternerQuotaKind::Names,
            ..
        }
    ));
    assert_eq!(second.get_ind("gamma"), None);

    drop(first);
    assert_eq!(budget.names(), 1);
    assert_eq!(budget.logical_bytes(), 4);

    assert!(second.touch_ind("gamma").is_ok());
    assert!(second.get_ind("gamma").is_some());
    assert_eq!(budget.names(), 2);
}

#[test]
fn boot_recovery_charges_distinct_names_and_refuses_over_budget() {
    let initial = || {
        vec![
            (InternerKey::new(1), UserKey::from_str("alpha")),
            (InternerKey::new(1), UserKey::from_str("alpha")),
            (InternerKey::new(2), UserKey::from_str("beta")),
        ]
    };
    let resident = process_resident_bytes(2, 9);

    let budget = Arc::new(ProcessInternerBudget::new(ProcessInternerQuota::new(2, 9)));
    {
        let interner =
            Interner::with_state_and_process_budget(initial(), Arc::clone(&budget)).unwrap();
        assert_eq!(interner.quota_usage(), (2, 9));
        assert_eq!(
            budget.usage(),
            ProcessBudgetUsage {
                names: 2,
                logical_bytes: 9,
                resident_bytes: resident,
                max_names: 2,
                max_bytes: 9,
                rejections: 0,
            }
        );
    }
    assert_eq!(
        budget.usage(),
        ProcessBudgetUsage {
            names: 0,
            logical_bytes: 0,
            resident_bytes: 0,
            max_names: 2,
            max_bytes: 9,
            rejections: 0,
        }
    );

    let names_budget = Arc::new(ProcessInternerBudget::new(ProcessInternerQuota::new(1, 9)));
    assert_eq!(
        Interner::with_state_and_process_budget(initial(), Arc::clone(&names_budget)).map(|_| ()),
        Err(InternerError::QuotaExceeded {
            label: String::new(),
            kind: InternerQuotaKind::Names,
            limit: 1,
        })
    );
    assert_eq!(
        names_budget.usage(),
        ProcessBudgetUsage {
            names: 0,
            logical_bytes: 0,
            resident_bytes: 0,
            max_names: 1,
            max_bytes: 9,
            rejections: 1,
        }
    );

    let bytes_budget = Arc::new(ProcessInternerBudget::new(ProcessInternerQuota::new(10, 8)));
    assert_eq!(
        Interner::with_labeled_quota_and_process_budget(
            initial(),
            InternerQuota {
                max_names: 1_000,
                max_bytes: 1_000_000,
            },
            "repo-a".to_string(),
            Arc::clone(&bytes_budget),
        )
        .map(|_| ()),
        Err(InternerError::QuotaExceeded {
            label: "repo-a".to_string(),
            kind: InternerQuotaKind::Bytes,
            limit: 8,
        })
    );
    assert_eq!(
        bytes_budget.usage(),
        ProcessBudgetUsage {
            names: 0,
            logical_bytes: 0,
            resident_bytes: 0,
            max_names: 10,
            max_bytes: 8,
            rejections: 1,
        }
    );
}

#[test]
fn concurrent_admissions_never_exceed_budget() {
    const THREADS: usize = 16;
    const LIMIT: u64 = 3;
    let budget = Arc::new(ProcessInternerBudget::new(ProcessInternerQuota::new(
        LIMIT,
        LIMIT * 4,
    )));
    let interner = Arc::new(Interner::with_process_budget(Arc::clone(&budget)));
    let barrier = Arc::new(Barrier::new(THREADS));
    let handles: Vec<_> = (0..THREADS)
        .map(|n| {
            let interner = Arc::clone(&interner);
            let barrier = Arc::clone(&barrier);
            thread::spawn(move || {
                barrier.wait();
                interner.touch_ind(format!("f{n:03}"))
            })
        })
        .collect();
    let results: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();

    assert_eq!(
        results
            .iter()
            .filter(|r| matches!(r, Ok(TouchInd::New(_))))
            .count(),
        LIMIT as usize
    );
    assert_eq!(
        results.iter().filter(|r| r.is_err()).count(),
        THREADS - LIMIT as usize
    );
    assert_eq!(interner.len(), LIMIT as usize);
    assert_eq!(budget.names(), LIMIT);
    assert_eq!(budget.logical_bytes(), LIMIT * 4);
    assert_eq!(budget.resident_bytes(), LIMIT * resident_name_cost(4));
    assert_eq!(budget.rejections(), THREADS as u64 - LIMIT);
}

#[test]
fn filled_repository_leaves_room_for_three_more_under_four_times_budget() {
    let quota = InternerQuota {
        max_names: 8,
        max_bytes: 64,
    };
    let budget = Arc::new(ProcessInternerBudget::new(ProcessInternerQuota::new(
        100,
        4 * 64,
    )));
    let mut repos = Vec::new();
    for repo in 0..4u64 {
        let interner = Interner::with_labeled_quota_and_process_budget(
            Vec::new(),
            quota,
            format!("repo-{repo:02}"),
            Arc::clone(&budget),
        )
        .expect("interner");
        for n in 0..8u64 {
            assert!(matches!(
                interner.touch_ind(format!("{repo:02}{n:02}xxxx")),
                Ok(TouchInd::New(_))
            ));
        }
        assert_eq!(interner.quota_usage(), (8, 64));
        repos.push(interner);
    }
    assert_eq!(budget.names(), 32);
    assert_eq!(budget.logical_bytes(), 256);
    assert_eq!(budget.resident_bytes(), process_resident_bytes(32, 256));

    let fifth = Interner::with_labeled_quota_and_process_budget(
        Vec::new(),
        quota,
        "repo-04".to_string(),
        Arc::clone(&budget),
    )
    .expect("interner");
    assert!(matches!(
        fifth.touch_ind("0400xxxx"),
        Err(InternerError::QuotaExceeded {
            kind: InternerQuotaKind::Bytes,
            limit: 256,
            ..
        })
    ));
}
