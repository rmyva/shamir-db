//! Coverage ledger tying the `shamir` language to the OQL/DDL `BatchOp`
//! enum. The ledger data lives in the shared `ledger` module (includable
//! from other crates' tests); these tests compile the probes and pin the
//! ledger's totality.
//!
//! Evidence: guest gateway `db_gateway.rs` — `execute` refuses only
//! `BatchOp::Call` and scope-binds Read/Insert/Update/Set/Delete; every
//! other op passes through to `execute_as` under the actor's rights.

mod ledger;

use ledger::{all_variants, classify, variant_index, variant_name, Classification, VARIANT_COUNT};
use shamir_lang::{compile, CompileOptions, Stage};

fn probe_options() -> CompileOptions {
    CompileOptions {
        stage: Stage::Procedures,
        ..CompileOptions::default()
    }
}

#[test]
fn every_exposed_builtin_probe_compiles() {
    let options = probe_options();
    for op in all_variants() {
        let Classification::Exposed { builtins, probe } = classify(&op) else {
            continue;
        };
        let name = variant_name(&op);
        assert!(
            !builtins.is_empty(),
            "BatchOp::{name}: Exposed must name at least one builtin"
        );
        for builtin in builtins {
            assert!(
                probe.contains(&format!("{builtin}(")),
                "BatchOp::{name}: probe does not exercise builtin {builtin}"
            );
        }
        if let Err(error) = compile(probe, &options) {
            panic!(
                "classify BatchOp::{name} for shamir: expose it through a builtin, \
                 or declare it NotExposed with a reason; probe refused: {error:?}"
            );
        }
    }
}

#[test]
fn every_notexposed_reason_is_substantive() {
    for op in all_variants() {
        let name = variant_name(&op);
        match classify(&op) {
            Classification::Exposed { probe, .. } => {
                assert!(
                    !probe.is_empty(),
                    "BatchOp::{name}: Exposed must carry a probe source"
                );
            }
            Classification::NotExposed(reason)
            | Classification::NotExposedGatewayAccepts(reason) => {
                assert!(
                    reason.len() >= 20,
                    "BatchOp::{name}: reason must be a substantive sentence"
                );
            }
        }
    }
}

#[test]
fn classification_is_total() {
    let ledger = all_variants();
    assert_eq!(
        ledger.len(),
        VARIANT_COUNT,
        "all_variants() must list every BatchOp variant: a variant added to          the enum and to variant_index but missing from the list fails here"
    );
    let mut indices: Vec<usize> = ledger.iter().map(variant_index).collect();
    indices.sort_unstable();
    let expected: Vec<usize> = (0..VARIANT_COUNT).collect();
    assert_eq!(
        indices, expected,
        "all_variants() must cover every BatchOp variant exactly once          (second exhaustive match in variant_index)"
    );
}
