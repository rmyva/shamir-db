use std::collections::{BTreeMap, BTreeSet};

pub(in crate::wire::tests::wire_dictionary) const TERMINALS: &[&str] = &[
    "QueryValue",
    "RecordId",
    "SecretString",
    "ChangesSinceResponse",
];

pub(in crate::wire::tests::wire_dictionary) const NAMED_ONLY_HELPERS: &[(&str, &str)] =
    &[("FieldRuleWire", "FieldRuleDto")];

pub(in crate::wire::tests::wire_dictionary) const PLAIN_STRUCT_DRIFT_PROOFS: &[(&str, &str)] = &[
    (
        "ChangesSinceEvent",
        "crates/query/shamir-query-types/src/read/tests/core/reply_family_drift_tests.rs",
    ),
    (
        "ChangesSinceRecordChange",
        "crates/query/shamir-query-types/src/read/tests/core/reply_family_drift_tests.rs",
    ),
    (
        "SchemaMigrationAppliedEntry",
        "crates/query/shamir-query-types/src/read/tests/core/reply_family_drift_tests.rs",
    ),
    (
        "SchemaMigrationApplyResult",
        "crates/query/shamir-query-types/src/read/tests/core/reply_family_drift_tests.rs",
    ),
    (
        "SchemaMigrationInFlight",
        "crates/query/shamir-query-types/src/read/tests/core/reply_family_drift_tests.rs",
    ),
    (
        "SchemaMigrationPlanResult",
        "crates/query/shamir-query-types/src/read/tests/core/reply_family_drift_tests.rs",
    ),
    (
        "SchemaMigrationPlannedOperation",
        "crates/query/shamir-query-types/src/read/tests/core/reply_family_drift_tests.rs",
    ),
    (
        "SchemaMigrationStatusResult",
        "crates/query/shamir-query-types/src/read/tests/core/reply_family_drift_tests.rs",
    ),
    (
        "TransactionInfo",
        "crates/query/shamir-query-types/src/wire/codec/tests/derive/converted/batch_side/transaction_info_tests.rs",
    ),
    // S8 graduation: the legacy replication-status DTO left the pending
    // shard once the real producer AND every reader were covered. It stays
    // named-only compatibility (unreachable from the live roots including
    // the reply-record ID 8 slot); the wire round-trip + slot-refusal test
    // is its classification evidence.
    (
        "SeedRepositoryStatus",
        "crates/query/shamir-query-types/src/wire/tests/seed_subscription/wire_tests.rs",
    ),
];

pub(in crate::wire::tests::wire_dictionary) const PLAIN_UNIT_ENUM_DRIFT_PROOFS: &[(&str, &str)] =
    &[
        (
            "ChangeOpKind",
            "crates/query/shamir-query-types/src/wire/tests/wire_dictionary/step7_leaf_tests/change_op_kind_tests.rs",
        ),
    ];

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::wire::tests::wire_dictionary) enum Status {
    Pending { step: u8, shard: String },
    Converted,
    Classified,
}

fn statuses_from_shards_classified_inner(
    shards: &[(&str, &[&str])],
    terminals: &[&str],
    named_helpers: &[(&str, &str)],
    drift_proofs: &[(&str, &str)],
    enum_drift_proofs: &[(&str, &str)],
    named: &BTreeSet<String>,
) -> Result<BTreeMap<String, Status>, String> {
    let mut states = BTreeMap::new();
    for (shard, names) in shards {
        let step = shard
            .strip_prefix("step_")
            .and_then(|s| s.parse::<u8>().ok())
            .filter(|step| (3..=7).contains(step))
            .ok_or_else(|| {
                format!("invalid conversion shard name {shard}; expected step_3 through step_7")
            })?;
        if names.is_empty() {
            return Err(format!("pending shard {shard}.txt is empty"));
        }
        let mut local = BTreeSet::new();
        for name in *names {
            if name.is_empty() {
                return Err(format!("empty type name in shard {shard}.txt"));
            }
            if !local.insert(*name) {
                return Err(format!(
                    "duplicate pending type {name} in shard {shard}.txt"
                ));
            }
            if states
                .insert(
                    (*name).to_string(),
                    Status::Pending {
                        step,
                        shard: format!("{shard}.txt"),
                    },
                )
                .is_some()
            {
                return Err(format!(
                    "duplicate pending type {name} across shards (including {shard}.txt)"
                ));
            }
        }
    }
    for (name, _) in named_helpers {
        if !named.contains(*name) {
            return Err(format!(
                "named-only helper {name} is not a named snapshot type"
            ));
        }
        if let Some(previous) = states.insert((*name).to_string(), Status::Classified) {
            return match previous {
                Status::Pending { shard, .. } => Err(format!(
                    "named-only helper {name} is also pending in shard file {shard}"
                )),
                _ => Err(format!("named-only helper {name} is also pending")),
            };
        }
    }
    for (name, _) in drift_proofs {
        if !named.contains(*name) {
            return Err(format!(
                "plain-struct drift proof {name} is not a named snapshot type"
            ));
        }
        if let Some(previous) = states.insert((*name).to_string(), Status::Classified) {
            return match previous {
                Status::Pending { shard, .. } => Err(format!(
                    "plain-struct drift proof {name} is also pending in shard file {shard}"
                )),
                _ => Err(format!("plain-struct drift proof {name} is also pending")),
            };
        }
    }
    for (name, _) in enum_drift_proofs {
        if !named.contains(*name) {
            return Err(format!(
                "plain-unit-enum drift proof {name} is not a named snapshot type"
            ));
        }
        if let Some(previous) = states.insert((*name).to_string(), Status::Classified) {
            return match previous {
                Status::Pending { shard, .. } => Err(format!(
                    "plain-unit-enum drift proof {name} is also pending in shard file {shard}"
                )),
                _ => Err(format!(
                    "plain-unit-enum drift proof {name} is also pending"
                )),
            };
        }
    }
    for name in terminals {
        if !named.contains(*name) {
            return Err(format!(
                "classified terminal {name} is not a named snapshot type"
            ));
        }
        if let Some(previous) = states.insert((*name).to_string(), Status::Classified) {
            return match previous {
                Status::Pending { shard, .. } => Err(format!(
                    "classified terminal {name} is also pending in shard file {shard}"
                )),
                _ => Err(format!("classified terminal {name} is also pending")),
            };
        }
    }
    for (name, status) in &states {
        if !named.contains(name) {
            return match status {
                Status::Pending { shard, .. } => Err(format!(
                    "ledger entry {name} in shard file {shard} is not a named snapshot type"
                )),
                _ => Err(format!("ledger entry {name} is not a named snapshot type")),
            };
        }
    }
    Ok(states)
}

pub(in crate::wire::tests::wire_dictionary) fn statuses_from_shards_classified(
    shards: &[(&str, &[&str])],
    terminals: &[&str],
    named_helpers: &[(&str, &str)],
    drift_proofs: &[(&str, &str)],
    enum_drift_proofs: &[(&str, &str)],
    named: &BTreeSet<String>,
) -> Result<BTreeMap<String, Status>, String> {
    statuses_from_shards_classified_inner(
        shards,
        terminals,
        named_helpers,
        drift_proofs,
        enum_drift_proofs,
        named,
    )
}

pub(in crate::wire::tests::wire_dictionary) fn validate_named_set(
    named: &BTreeSet<String>,
    states: &BTreeMap<String, Status>,
) -> Result<(), String> {
    for name in named {
        if !states.contains_key(name) {
            return Err(format!("named snapshot type {name} is unlisted in every conversion shard and terminal classification"));
        }
    }
    for name in states.keys() {
        if !named.contains(name) {
            return Err(format!("ledger entry {name} is not a named snapshot type"));
        }
    }
    Ok(())
}

pub(in crate::wire::tests::wire_dictionary) fn validate_stale_pending(
    states: &BTreeMap<String, Status>,
    converted: &BTreeSet<String>,
) -> Result<(), String> {
    for name in converted {
        match states.get(name) {
            Some(Status::Pending { shard, .. }) => {
                return Err(format!(
                    "stale pending entry for converted type {name} in shard file {shard}"
                ));
            }
            // A terminal never has a wire conversion; a detected one means the two states clash.
            Some(Status::Classified) => {
                return Err(format!(
                    "classified terminal {name} is also detected as converted"
                ));
            }
            _ => {}
        }
    }
    Ok(())
}

pub(in crate::wire::tests::wire_dictionary) fn pending_counts(
    states: &BTreeMap<String, Status>,
) -> BTreeMap<u8, usize> {
    let mut counts = BTreeMap::new();
    for status in states.values() {
        if let Status::Pending { step, .. } = status {
            *counts.entry(*step).or_insert(0) += 1;
        }
    }
    counts
}
