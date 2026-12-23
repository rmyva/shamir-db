//! Round-14 fixtures: a named-only owner references its helper from its own
//! impl body; `cfg(test)` arms and blocks do not count, and a module named by
//! the retired `named_with` attribute is not owner evidence. Every independent
//! case is recorded into one aggregate message and every rejection asserts the
//! exact production error text.

use crate::wire::tests::wire_dictionary::ledger::wire_dictionary_ledger::validate_named_only_helper_source;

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
    expected: &str,
) {
    match outcome {
        Ok(_) => failures.push(format!("{label}: unexpectedly accepted")),
        Err(error) => {
            if error != expected {
                failures.push(format!(
                    "{label}: error {error:?} is not exactly {expected:?}"
                ));
            }
        }
    }
}

/// Exact production strings of
/// `core/named_only/helper_checks.rs::validate_named_only_helper_source`.
const NO_OWNER_REFERENCE: &str =
    "named-only owner BatchOp does not reference helper CancelRequestWire";
const HELPER_SERIALIZES: &str = "named-only helper CancelRequestWire must not derive Serialize";

const HELPER: &str = "CancelRequestWire";
const OWNER: &str = "BatchOp";

const HELPER_SOURCE: &str = "#[derive(Deserialize)] struct CancelRequestWire;";

const OWNER_IMPL: &str = r#"
    #[derive(WireCodec)]
    enum BatchOp { Read(u8) }

    impl Deserialize for BatchOp {
        fn deserialize(value: u8) -> u8 { CancelRequestWire::deserialize(value) }
    }
"#;

fn check(owner_source: &str) -> Result<(), String> {
    validate_named_only_helper_source(HELPER, OWNER, HELPER_SOURCE, owner_source)
}

#[test]
fn owner_impl_mention_is_accepted_and_preserved_rejections_hold() {
    let mut failures = Vec::new();

    record(
        &mut failures,
        "owner impl mentioning the helper is accepted",
        &check(OWNER_IMPL),
    );

    record_rejection(
        &mut failures,
        "a module named by the retired named_with attribute is not owner evidence",
        check(
            r#"
        #[derive(WireCodec)]
        #[wire_codec(named_with = "named_form")]
        enum BatchOp { Read(u8) }

        mod named_form {
            use super::*;
            fn decode(value: u8) -> u8 { CancelRequestWire::deserialize(value) }
        }
    "#,
        ),
        NO_OWNER_REFERENCE,
    );

    record_rejection(
        &mut failures,
        "an owner impl inside a cfg(test) module is rejected",
        check(
            r#"
        enum BatchOp { Read(u8) }

        #[cfg(test)]
        mod hidden {
            use super::*;
            impl Deserialize for BatchOp {
                fn deserialize(value: u8) -> u8 { CancelRequestWire::deserialize(value) }
            }
        }
    "#,
        ),
        NO_OWNER_REFERENCE,
    );

    record_rejection(
        &mut failures,
        "helper deriving Serialize is rejected even when the owner impl mentions it",
        validate_named_only_helper_source(
            HELPER,
            OWNER,
            "#[derive(Deserialize, Serialize)] struct CancelRequestWire;",
            OWNER_IMPL,
        ),
        HELPER_SERIALIZES,
    );

    assert!(
        failures.is_empty(),
        "round-14 owner-reference fixture failures:\n{}",
        failures.join("\n")
    );
}

#[test]
fn owner_impl_mention_skips_cfg_test_arms_and_blocks() {
    let mut failures = Vec::new();

    record(
        &mut failures,
        "the same match arm without cfg(test) is accepted",
        &check(
            r#"
        impl Deserialize for BatchOp {
            fn deserialize(value: u8) -> u8 {
                match value {
                    1 => CancelRequestWire::deserialize(value),
                    _ => value,
                }
            }
        }
    "#,
        ),
    );

    record_rejection(
        &mut failures,
        "helper mention only on a cfg(test) match arm is rejected",
        check(
            r#"
        impl Deserialize for BatchOp {
            fn deserialize(value: u8) -> u8 {
                match value {
                    #[cfg(test)]
                    1 => CancelRequestWire::deserialize(value),
                    _ => value,
                }
            }
        }
    "#,
        ),
        NO_OWNER_REFERENCE,
    );

    record_rejection(
        &mut failures,
        "helper mention only in a cfg(test)-attributed block expression is rejected",
        check(
            r#"
        impl Deserialize for BatchOp {
            fn deserialize(value: u8) -> u8 {
                match value {
                    1 => #[cfg(test)] { CancelRequestWire::deserialize(value) },
                    _ => value,
                }
            }
        }
    "#,
        ),
        NO_OWNER_REFERENCE,
    );

    assert!(
        failures.is_empty(),
        "round-14 cfg(test) fixture failures:\n{}",
        failures.join("\n")
    );
}
