//! Round-11 fixtures, rewritten so that every independent case is recorded
//! into one aggregate message instead of stopping at the first failure.

use crate::wire::tests::wire_dictionary::ledger::wire_dictionary_ledger::{
    converted_types_from_sources, statuses_from_shards_classified,
    validate_named_only_helper_source, validate_named_only_helper_state,
    validate_plain_struct_drift_proof_evidence, validate_plain_struct_drift_proofs_for, Status,
};
use crate::wire::tests::wire_dictionary::scan::wire_dictionary_scan_tests::corpus;
use crate::wire::tests::wire_dictionary::scan::wire_dictionary_scan_typegraph::{
    source_impl_kind_from_source, SourceImplKind,
};
use std::collections::{BTreeMap, BTreeSet};

/// Aggregate every independent fixture outcome into one message: a failure is
/// only a recorded `String`, never an early panic.
fn record(failures: &mut Vec<String>, label: &str, outcome: &Result<(), String>) {
    if let Err(error) = outcome {
        failures.push(format!("{label}: {error}"));
    }
}

fn record_rejection<T>(
    failures: &mut Vec<String>,
    label: &str,
    outcome: Result<T, String>,
    needle: &str,
) {
    match outcome {
        Ok(_) => failures.push(format!("{label}: unexpectedly accepted")),
        Err(error) => {
            if !error.contains(needle) {
                failures.push(format!(
                    "{label}: error {error:?} does not mention {needle:?}"
                ));
            }
        }
    }
}

#[test]
fn secret_string_terminal_is_named_and_cannot_remain_pending() {
    let mut failures = Vec::new();
    let named = BTreeSet::from(["SecretString".to_string()]);

    match statuses_from_shards_classified(&[], &["SecretString"], &[], &[], &[], &named) {
        Ok(state) => {
            if !state.contains_key("SecretString") {
                failures.push("named terminal SecretString is not in its state map".into());
            }
        }
        Err(error) => failures.push(format!("named terminal: {error}")),
    }

    record_rejection(
        &mut failures,
        "terminal cannot also be pending",
        statuses_from_shards_classified(
            &[("step_5", &["SecretString"])],
            &["SecretString"],
            &[],
            &[],
            &[],
            &named,
        ),
        "step_5.txt",
    );

    record_rejection(
        &mut failures,
        "terminal must name a snapshot type",
        statuses_from_shards_classified(&[], &["SecretString"], &[], &[], &[], &BTreeSet::new()),
        "not a named snapshot type",
    );

    assert!(
        failures.is_empty(),
        "terminal naming fixture failures:\n{}",
        failures.join("\n")
    );
}

#[test]
fn named_only_helper_rejects_serialize_owner_omission_and_ledger_overlap() {
    let mut failures = Vec::new();
    let owner = "impl Deserialize for BatchOp { fn deserialize(&self) { CancelRequestWire::deserialize(); } }";
    let source = "#[derive(Deserialize)] struct CancelRequestWire;";

    record(
        &mut failures,
        "valid helper/owner source is accepted",
        &validate_named_only_helper_source("CancelRequestWire", "BatchOp", source, owner),
    );

    record_rejection(
        &mut failures,
        "Serialize-derived helper is rejected",
        validate_named_only_helper_source(
            "CancelRequestWire",
            "BatchOp",
            "#[derive(Deserialize, Serialize)] struct CancelRequestWire;",
            owner,
        ),
        "must not derive Serialize",
    );

    record_rejection(
        &mut failures,
        "owner omits helper",
        validate_named_only_helper_source(
            "CancelRequestWire",
            "BatchOp",
            source,
            "impl Deserialize for BatchOp {}",
        ),
        "does not reference helper",
    );

    record_rejection(
        &mut failures,
        "owner helper mention only under cfg(test)",
        validate_named_only_helper_source(
            "CancelRequestWire",
            "BatchOp",
            source,
            "impl Deserialize for BatchOp { fn deserialize(&self) { #[cfg(test)] { CancelRequestWire::deserialize(); } } }",
        ),
        "does not reference helper",
    );

    record_rejection(
        &mut failures,
        "helper definition only in cfg(test) module is not production evidence",
        validate_named_only_helper_source(
            "CancelRequestWire",
            "BatchOp",
            r#"
        #[cfg(test)]
        mod tests {
            #[derive(Deserialize, Serialize)]
            struct CancelRequestWire;
        }
    "#,
            owner,
        ),
        "must have exactly one definition",
    );

    record_rejection(
        &mut failures,
        "owner helper mention only in cfg(test) module",
        validate_named_only_helper_source(
            "CancelRequestWire",
            "BatchOp",
            source,
            r#"
        impl Deserialize for BatchOp {
            fn deserialize(&self) {}
        }
        #[cfg(test)]
        mod tests {
            impl Deserialize for BatchOp {
                fn deserialize(&self) { CancelRequestWire::deserialize(); }
            }
        }
    "#,
        ),
        "does not reference helper",
    );

    record_rejection(
        &mut failures,
        "helper cannot overlap pending",
        statuses_from_shards_classified(
            &[("step_4", &["CancelRequestWire"])],
            &[],
            &[("CancelRequestWire", "BatchOp")],
            &[],
            &[],
            &BTreeSet::from(["CancelRequestWire".to_string()]),
        ),
        "step_4.txt",
    );

    record_rejection(
        &mut failures,
        "helper cannot overlap converted",
        validate_named_only_helper_state(
            "CancelRequestWire",
            &BTreeMap::from([("CancelRequestWire".to_string(), Status::Classified)]),
            &BTreeSet::from(["CancelRequestWire".to_string()]),
        ),
        "also detected as converted",
    );

    assert!(
        failures.is_empty(),
        "named-only helper fixture failures:\n{}",
        failures.join("\n")
    );
}

#[test]
fn plain_struct_drift_proof_requires_struct_plain_derive_and_textual_test_evidence() {
    let mut failures = Vec::new();
    let source = "#[derive(Serialize, Deserialize)] struct Synthetic { field: u8 }";

    let kind = match source_impl_kind_from_source(source, "Synthetic") {
        Ok(kind) => {
            if kind != SourceImplKind::PlainDerived {
                failures.push(format!(
                    "plain derived struct classified as {kind:?}, not PlainDerived"
                ));
            }
            kind
        }
        Err(error) => {
            // Record the classification failure, but keep running the other
            // independent cases with a conservative fallback kind.
            failures.push(format!("source classification: {error}"));
            SourceImplKind::Mixed
        }
    };

    record(
        &mut failures,
        "valid struct evidence is accepted",
        &validate_plain_struct_drift_proof_evidence(
            "Synthetic",
            "wire/tests/synthetic.rs",
            "struct",
            kind,
            true,
            Some(
                "fn check(value: Synthetic) { let _ = wire_encode(&value); let _ = wire_decode::<Synthetic>(&[]); }",
            ),
            Some(source),
        ),
    );

    record_rejection(
        &mut failures,
        "missing active test path",
        validate_plain_struct_drift_proof_evidence(
            "Synthetic",
            "missing.rs",
            "struct",
            kind,
            false,
            None,
            Some(source),
        ),
        "missing",
    );

    for (label, text) in [
        (
            "missing the type name",
            "fn check(v: u8) { let _ = wire_encode(&v); let _ = wire_decode::<u8>(&[]); }",
        ),
        (
            "missing wire_decode call",
            "fn check(value: Synthetic) { let _ = wire_decode::<Synthetic>(&[]); }",
        ),
        (
            "missing wire_encode call",
            "fn check(value: Synthetic) { let _ = wire_encode(&value); }",
        ),
    ] {
        let outcome = validate_plain_struct_drift_proof_evidence(
            "Synthetic",
            "wire/tests/synthetic.rs",
            "struct",
            kind,
            true,
            Some(text),
            Some(source),
        );
        if outcome.is_ok() {
            failures.push(format!("{label}: unexpectedly accepted"));
        }
    }

    let enum_kind = match source_impl_kind_from_source(
        "#[derive(Serialize, Deserialize)] enum Synthetic { A }",
        "Synthetic",
    ) {
        Ok(enum_kind) => Some(enum_kind),
        Err(error) => {
            failures.push(format!("enum classification: {error}"));
            None
        }
    };
    if let Some(enum_kind) = enum_kind {
        record_rejection(
            &mut failures,
            "enum cannot be listed as struct proof",
            validate_plain_struct_drift_proof_evidence(
                "Synthetic",
                "wire/tests/synthetic.rs",
                "enum",
                enum_kind,
                true,
                Some(
                    "fn check(value: Synthetic) { let _ = wire_encode(&value); let _ = wire_decode::<Synthetic>(&[]); }",
                ),
                None,
            ),
            "snapshot kind struct",
        );
    }

    record_rejection(
        &mut failures,
        "malformed test text fails closed",
        validate_plain_struct_drift_proof_evidence(
            "Synthetic",
            "wire/tests/synthetic.rs",
            "struct",
            kind,
            true,
            Some("fn broken() {"),
            Some(source),
        ),
        "test file does not parse as Rust",
    );

    assert!(
        failures.is_empty(),
        "plain-struct evidence fixture failures:\n{}",
        failures.join("\n")
    );
}

#[test]
fn wire_mode_manual_proof_ignores_nested_cfg_test_and_keeps_production() {
    let mut failures = Vec::new();
    let selected = "src/ops/example.rs";
    let fixtures = [
        ("impl Serialize for Synthetic { #[cfg(test)] fn serialize(&self) { is_wire_mode(); } } impl Deserialize for Synthetic { fn deserialize(&self) {} }", false),
        ("impl Serialize for Synthetic { fn serialize(&self) { is_wire_mode(); } } impl Deserialize for Synthetic { fn deserialize(&self) { is_wire_mode(); } }", true),
        ("impl Serialize for Synthetic { fn serialize(&self) { #[cfg(not(test))] { is_wire_mode(); } } } impl Deserialize for Synthetic { fn deserialize(&self) { #[cfg(not(test))] { is_wire_mode(); } } }", true),
        ("impl Serialize for Synthetic { fn serialize(&self) { #[cfg(test)] { is_wire_mode(); } } } impl Deserialize for Synthetic { fn deserialize(&self) { #[cfg(test)] { is_wire_mode(); } } }", false),
        ("impl Serialize for Synthetic { fn serialize(&self) { let _ = { #[cfg(test)] is_wire_mode() }; } } impl Deserialize for Synthetic { fn deserialize(&self) {} }", false),
    ];
    for (source, expected) in fixtures {
        match converted_types_from_sources(&[(selected, source)], selected, "Synthetic") {
            Ok(converted) => {
                if converted != expected {
                    failures.push(format!(
                        "wire-mode detection for {source:?}: got {converted}, expected {expected}"
                    ));
                }
            }
            Err(error) => failures.push(format!("wire-mode detection for {source:?}: {error}")),
        }
    }
    assert!(
        failures.is_empty(),
        "wire-mode detection fixture failures:\n{}",
        failures.join("\n")
    );
}

#[test]
fn inactive_proof_list_does_not_require_sibling_test_file() {
    validate_plain_struct_drift_proofs_for(corpus(), &[])
        .expect("empty/inactive proof list does not resolve a sibling path");
}
