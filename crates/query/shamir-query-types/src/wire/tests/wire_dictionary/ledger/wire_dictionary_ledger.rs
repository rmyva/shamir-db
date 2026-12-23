mod core;

pub(in crate::wire::tests::wire_dictionary) mod removal_register;

mod round11_fixture_tests;
mod round12_fixture_tests;
mod round13_fixture_tests;
mod round14_fixture_tests;
mod round15_fixture_tests;

pub(in crate::wire::tests::wire_dictionary) use core::{
    adapter_lint_test_records, adapter_lint_workspace, check, computed_hooks, converted_types,
    converted_types_from_source, converted_types_from_sources, expected_hooks, is_covered,
    parse_hook_inventory, report, statuses, statuses_from_shards, statuses_from_shards_classified,
    validate_hook_sets, validate_named_only_helper_source, validate_named_only_helper_state,
    validate_named_set, validate_plain_struct_drift_proof_evidence,
    validate_plain_struct_drift_proofs_for, validate_plain_unit_enum_drift_proof_evidence,
    validate_plain_unit_enum_drift_proof_source, validate_plain_unit_enum_drift_proofs_for,
    validate_stale_pending, Status,
};
