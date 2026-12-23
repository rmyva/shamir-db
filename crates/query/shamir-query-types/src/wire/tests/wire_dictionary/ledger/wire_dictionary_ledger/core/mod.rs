mod adapter_lint;
mod container_coverage;
mod detector;
mod named_only;
mod shard_checks;
mod status;

pub(in crate::wire::tests::wire_dictionary) use adapter_lint::{
    adapter_lint_test_records, adapter_lint_workspace,
};
pub(in crate::wire::tests::wire_dictionary) use container_coverage::{
    check, computed_hooks, is_covered, report,
};
pub(in crate::wire::tests::wire_dictionary) use detector::{
    converted_types, converted_types_from_source, converted_types_from_sources,
};
pub(in crate::wire::tests::wire_dictionary) use named_only::{
    validate_named_only_helper_source, validate_named_only_helper_state,
    validate_plain_struct_drift_proof_evidence, validate_plain_struct_drift_proofs_for,
    validate_plain_unit_enum_drift_proof_evidence, validate_plain_unit_enum_drift_proof_source,
    validate_plain_unit_enum_drift_proofs_for,
};
pub(in crate::wire::tests::wire_dictionary) use shard_checks::{
    expected_hooks, parse_hook_inventory, statuses, statuses_from_shards,
    statuses_from_shards_classified, validate_hook_sets,
};
pub(in crate::wire::tests::wire_dictionary) use status::{
    validate_named_set, validate_stale_pending, Status,
};
