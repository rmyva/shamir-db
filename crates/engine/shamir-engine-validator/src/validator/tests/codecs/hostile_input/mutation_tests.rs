//! Byte-level mutation coverage over real canonical encodings produced by
//! `validation_to_query_value` + `QueryValue::to_bytes`. No handwritten
//! byte strings: every base input is producer output; mutations are
//! applied to positions in the actual bytes.
//!
//! Four producer-made seeds cover the accepted surface:
//! a passing (empty) result, a one-error result, an error with a nested
//! field path, and a retained multi-error stop result. For every seed the
//! suite runs: the empty input, every proper prefix, byte replacements
//! 00/ff/7f/80 at every offset (skipped when the byte is unchanged),
//! trailing appended data, and fixed-seed xorshift pseudo-random buffers.
//! The case counts are fixed constants, so the suite is deterministic and
//! stays within a few seconds of wall-clock runtime.
//!
//! The wrong-kind substitution matrix (substituting every `QueryValue`
//! kind into every semantic value slot of the ABI) also lives in this
//! file, in the second half, below the byte-mutation tests.
use shamir_collections::new_set;
use shamir_query_types::wire::WireFaultCode;
use shamir_types::types::value::QueryValue;

use crate::validator::{
    decode_validation_result, validation_to_query_value, Validation, ValidatorDecodeError,
};

use super::harness::{
    check_bytes, check_tree_stable, guard_case, hpath, resolve_hostile, spell_hostile, CaseCtx,
    CheckOutcome, RejectClass, XorShift, HOSTILE_REPO,
};
use crate::validator::encode::RULE_FAULT;

use ExpectedErr as E;

// ---------------------------- byte mutations --------------------------------

/// Deterministic seed set. Order is part of the PRNG seeding contract
/// below (each test derives fixed per-seed xorshift seeds from the index).
fn seeds() -> Vec<(&'static str, Validation)> {
    let pass = Validation::accept();
    let mut one_error = Validation::accept();
    one_error.error(WireFaultCode::Validation);
    let mut nested_path = Validation::accept();
    nested_path.field_error(HOSTILE_REPO, &hpath(&["a", "b"]), RULE_FAULT);
    let mut multi_stop = Validation::accept();
    multi_stop.field_error(HOSTILE_REPO, &hpath(&["address"]), RULE_FAULT);
    multi_stop.error(WireFaultCode::Validation);
    multi_stop.stop();
    vec![
        ("pass", pass),
        ("one_error", one_error),
        ("nested_path", nested_path),
        ("multi_stop", multi_stop),
    ]
}

fn encoded(seed: &Validation) -> Vec<u8> {
    validation_to_query_value(seed, HOSTILE_REPO, &spell_hostile)
        .expect("encode")
        .to_bytes()
        .expect("encode")
        .to_vec()
}

/// Replacement byte alphabet for single-byte substitutions.
const REPLACEMENTS: [u8; 4] = [0x00, 0xff, 0x7f, 0x80];

/// Number of pseudo-random buffers per seed (fixed => deterministic N).
const RANDOM_BUFFERS_PER_SEED: usize = 32;

/// Length of each pseudo-random buffer, in bytes.
const RANDOM_BUFFER_LEN: usize = 64;

/// Trailing-tail lengths appended to each seed encoding.
const TAIL_LENGTHS: [usize; 4] = [1, 2, 8, 64];

/// Assert one byte-mutation outcome: the exhaustive `CheckOutcome` match
/// names `AcceptedStable` and every `RejectClass` variant explicitly (no
/// wildcard), so a future harness variant is a compile error here rather
/// than a silently discarded result. Every documented mutation outcome —
/// a stable accepted value or any classified refusal — is `Ok`.
fn assert_documented_mutation_outcome(outcome: CheckOutcome) -> Result<(), String> {
    match outcome {
        CheckOutcome::AcceptedStable => Ok(()),
        CheckOutcome::Refused(class) => match class {
            RejectClass::MsgPackDecodeWrapped => Ok(()),
            RejectClass::MsgPackDecodeDirect => Ok(()),
            RejectClass::UnexpectedRootType => Ok(()),
            RejectClass::BadItemType => Ok(()),
            RejectClass::MissingCode => Ok(()),
            RejectClass::NonStringCode => Ok(()),
            RejectClass::BadFieldType => Ok(()),
            RejectClass::BadStopType => Ok(()),
            RejectClass::UnresolvedField => Ok(()),
            RejectClass::UnrepresentableFault => Ok(()),
        },
    }
}

/// The empty input and every proper prefix of every seed encoding must
/// yield a typed decoder error or a stable accepted value.
#[test]
fn every_proper_prefix_is_typed_error_or_stable() {
    for (idx, (seed_name, seed)) in seeds().into_iter().enumerate() {
        let bytes = encoded(&seed);
        for len in 0..bytes.len() {
            let prefix = bytes[..len].to_vec();
            let ctx = CaseCtx::new(format!("prefix_{seed_name}_{idx}_len_{len}"), &prefix);
            guard_case(ctx, move || {
                check_bytes(&prefix).and_then(assert_documented_mutation_outcome)
            });
        }
    }
}

/// Every single-byte replacement 00/ff/7f/80 at every offset of every
/// seed encoding (skipped when the byte is unchanged) must yield a typed
/// decoder error or a stable accepted value.
#[test]
fn single_byte_replacements_are_typed_error_or_stable() {
    for (idx, (seed_name, seed)) in seeds().into_iter().enumerate() {
        let bytes = encoded(&seed);
        for pos in 0..bytes.len() {
            for b in REPLACEMENTS {
                if bytes[pos] == b {
                    continue; // replacement would not change the byte
                }
                let mut m = bytes.clone();
                m[pos] = b;
                let ctx = CaseCtx::at_byte(
                    format!("subst_{seed_name}_{idx}_pos_{pos}_byte_{b:#04x}"),
                    &m,
                    pos,
                    b,
                );
                guard_case(ctx, move || {
                    check_bytes(&m).and_then(assert_documented_mutation_outcome)
                });
            }
        }
    }
}

/// Trailing data appended to every seed encoding (deterministic xorshift
/// fill at fixed tail lengths) must yield a typed decoder error or a
/// stable accepted value.
#[test]
fn trailing_data_is_typed_error_or_stable() {
    for (idx, (seed_name, seed)) in seeds().into_iter().enumerate() {
        let bytes = encoded(&seed);
        let mut rng = XorShift::new(0x5EED_1234_ABCD_0000 ^ (idx as u64).wrapping_mul(0x9E37));
        for tail_len in TAIL_LENGTHS {
            let mut m = bytes.clone();
            let mut tail = vec![0u8; tail_len];
            rng.fill_bytes(&mut tail);
            m.extend_from_slice(&tail);
            let ctx = CaseCtx::new(format!("trailing_{seed_name}_{idx}_len_{tail_len}"), &m);
            guard_case(ctx, move || {
                check_bytes(&m).and_then(assert_documented_mutation_outcome)
            });
        }
    }
}

/// Fixed-seed xorshift pseudo-random buffers (deterministic N per seed)
/// must yield a typed decoder error or a stable accepted value.
#[test]
fn xorshift_random_buffers_are_typed_error_or_stable() {
    for (idx, (seed_name, _)) in seeds().into_iter().enumerate() {
        let mut rng = XorShift::new(0x0DDB_1A5E_0000_0000 ^ (idx as u64).wrapping_mul(0xD1B5_4A32));
        for i in 0..RANDOM_BUFFERS_PER_SEED {
            let mut buf = vec![0u8; RANDOM_BUFFER_LEN];
            rng.fill_bytes(&mut buf);
            let ctx = CaseCtx::new(format!("random_{seed_name}_{idx}_{i}"), &buf);
            guard_case(ctx, move || {
                check_bytes(&buf).and_then(assert_documented_mutation_outcome)
            });
        }
    }
}

// --------------------- wrong-kind substitution matrix -----------------------
//
// Structurally built (std-only, QueryValue constructors, no byte
// literals): every `QueryValue` kind is substituted into each semantic
// value slot of the validator ABI (`codecs/decode.rs:31-122`) and the
// exact documented error is asserted for invalid kinds, documented
// accepted values for permitted kinds. Slots mirror the decoder
// projection: root (`decode.rs:32-71`), the "errors" value
// (`decode.rs:54-57`), each error item (`decode.rs:85-121`), the "code"
// value (`decode.rs:95-99`), the "field" value (`decode.rs:102-115`),
// each field-path segment (`decode.rs:106-111`), and "stop"
// (`decode.rs:61-65`). Every substitution runs under the 2 s / 32 MiB
// watchdog.

/// Test-only expectation for matrix cases: the exact `ValidatorDecodeError`
/// variant the decoder must return. Matching is on the variant itself, not
/// on `Display` strings — no message oracle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ExpectedErr {
    UnexpectedRootType,
    BadItemType,
    MissingCode,
    NonStringCode,
    BadFieldType,
    BadStopType,
}

/// One representative value of every `QueryValue` kind, labeled.
fn kinds() -> Vec<(&'static str, QueryValue)> {
    let mut set = new_set();
    set.insert(QueryValue::Int(1));
    let mut m = shamir_types::types::common::new_map();
    m.insert("k".to_string(), QueryValue::Str("v".into()));
    vec![
        ("Null", QueryValue::Null),
        ("Bool", QueryValue::Bool(true)),
        ("Int", QueryValue::Int(42)),
        ("F64", QueryValue::F64(1.5)),
        ("Dec", QueryValue::Dec(rust_decimal::Decimal::new(15, 1))),
        (
            "Big",
            QueryValue::Big(num_bigint::BigInt::from(123456789i64)),
        ),
        ("Str", QueryValue::Str("s".into())),
        ("Bin", QueryValue::Bin(vec![1, 2, 3])),
        ("List", QueryValue::List(vec![QueryValue::Str("x".into())])),
        ("Set", QueryValue::Set(set)),
        ("Map", QueryValue::Map(m)),
    ]
}

fn error_item_with(field: Option<QueryValue>, code: QueryValue) -> QueryValue {
    let mut m = shamir_types::types::common::new_map();
    if let Some(f) = field {
        m.insert("field".to_string(), f);
    }
    m.insert("code".to_string(), code);
    QueryValue::Map(m)
}

/// Producer-encoded diagnostic bytes for a decoded tree (`QueryValue
/// ::to_bytes`, `shamir-types/src/types/value.rs:50`); empty when the
/// tree cannot be encoded. Used so every matrix assertion carries the
/// real byte image of the tree in its watchdog failure context.
fn tree_bytes(tree: &QueryValue) -> Vec<u8> {
    tree.to_bytes().map(|b| b.to_vec()).unwrap_or_default()
}

/// Shared check: exactly one decoded error with code "x".
fn require_one_x_error(out: &crate::validator::ValidationOutcome) -> Result<(), String> {
    // A bare-string guest item is a record-level refusal: exactly one
    // error, no path, the fixed Validation code.
    if out.errors.len() != 1
        || out.errors[0].0.path.is_some()
        || out.errors[0].0.code != WireFaultCode::Validation
    {
        return Err(format!(
            "expected one record-level Validation fault, got {} error(s)",
            out.errors.len()
        ));
    }
    Ok(())
}

/// Assert acceptance under the watchdog: the decoded outcome is checked
/// by `check` INSIDE the worker closure so every assertion on expected
/// contents runs with the watchdog context (case name + producer-encoded
/// tree bytes), never on the test thread after the watchdog.
fn expect_ok<C>(name: &str, tree: QueryValue, check: C)
where
    C: FnOnce(&crate::validator::ValidationOutcome) -> Result<(), String> + Send + 'static,
{
    let ctx = CaseCtx::new(name, &tree_bytes(&tree));
    guard_case(ctx, move || {
        let outcome = match decode_validation_result(&tree, HOSTILE_REPO, &resolve_hostile) {
            Ok(outcome) => outcome,
            Err(e) => return Err(format!("expected acceptance, got typed error: {e}")),
        };
        // Matrix expectation first (exact contents, no Display oracles).
        check(&outcome)?;
        // Every accepted tree must ALSO be stable under decode ->
        // producer encode -> decode with identical decoded `errors` and
        // `stop` (shared harness oracle, no duplicated logic).
        check_tree_stable(&tree)
    });
}

/// Assert the exact typed error variant under the watchdog with the
/// producer-encoded tree bytes as case context. The oracle is an exact
/// variant match, never a `Display`-message comparison.
fn expect_err(name: &str, tree: QueryValue, expected: ExpectedErr) {
    let ctx = CaseCtx::new(name, &tree_bytes(&tree));
    guard_case(ctx, move || {
        match decode_validation_result(&tree, HOSTILE_REPO, &resolve_hostile) {
            Ok(_) => Err(format!("expected {expected:?}, got acceptance")),
            Err(e) => {
                if matches!(
                    (&e, &expected),
                    (
                        ValidatorDecodeError::UnexpectedRootType,
                        E::UnexpectedRootType
                    ) | (ValidatorDecodeError::BadItemType, E::BadItemType)
                        | (ValidatorDecodeError::MissingCode, E::MissingCode)
                        | (ValidatorDecodeError::NonStringCode, E::NonStringCode)
                        | (ValidatorDecodeError::BadFieldType, E::BadFieldType)
                        | (ValidatorDecodeError::BadStopType, E::BadStopType)
                ) {
                    Ok(())
                } else {
                    Err(format!("expected {expected:?}, got {e:?}"))
                }
            }
        }
    });
}

/// Root slot (`decode.rs:32-71`): Null, bare lists, and the producer map
/// form are accepted; every other kind is UnexpectedRootType.
#[test]
fn wrong_kind_root_matrix() {
    for (kind, value) in kinds() {
        let name = format!("root_{kind}");
        match kind {
            "Null" => expect_ok(&name, value, |out| {
                if out.errors.is_empty() && !out.stop {
                    Ok(())
                } else {
                    Err(format!(
                        "expected empty passing outcome, got {} error(s), stop={}",
                        out.errors.len(),
                        out.stop
                    ))
                }
            }),
            "List" => expect_ok(&name, value, require_one_x_error),
            _ => expect_err(&name, value, E::UnexpectedRootType),
        }
    }
}

/// "errors" value slot (`decode.rs:54-57`): only a list is accepted;
/// every other kind is UnexpectedRootType.
#[test]
fn wrong_kind_errors_slot_matrix() {
    for (kind, value) in kinds() {
        let mut root = shamir_types::types::common::new_map();
        root.insert("errors".to_string(), value);
        let tree = QueryValue::Map(root);
        let name = format!("errors_slot_{kind}");
        if kind == "List" {
            expect_ok(&name, tree, require_one_x_error);
        } else {
            expect_err(&name, tree, E::UnexpectedRootType);
        }
    }
}

/// Error item slot (`decode.rs:85-121`): Str (record-level error) and Map
/// (fielded error shape) are accepted item shapes; every other kind is
/// BadItemType. A Map without "code" reaches MissingCode (`decode.rs:98`).
#[test]
fn wrong_kind_error_item_matrix() {
    for (kind, value) in kinds() {
        let tree = QueryValue::List(vec![value]);
        let name = format!("error_item_{kind}");
        match kind {
            "Str" => expect_ok(&name, tree, |out| {
                if out.errors[0].0.path.is_some() {
                    return Err("expected record-level error with no field".to_string());
                }
                Ok(())
            }),
            "Map" => expect_err(&name, tree, E::MissingCode),
            _ => expect_err(&name, tree, E::BadItemType),
        }
    }
}

/// "code" value slot (`decode.rs:95-99`): only Str is accepted; every
/// other kind is NonStringCode.
#[test]
fn wrong_kind_code_slot_matrix() {
    for (kind, value) in kinds() {
        let item = error_item_with(Some(QueryValue::Null), value);
        let tree = QueryValue::List(vec![item]);
        let name = format!("code_slot_{kind}");
        if kind == "Str" {
            expect_ok(&name, tree, |out| {
                if out.errors[0].0.path.is_some() {
                    return Err("expected error with no field".to_string());
                }
                Ok(())
            });
        } else {
            expect_err(&name, tree, E::NonStringCode);
        }
    }
}

/// "field" value slot (`decode.rs:102-115`): Null and a list of strings
/// are accepted; every other kind is BadFieldType.
#[test]
fn wrong_kind_field_slot_matrix() {
    for (kind, value) in kinds() {
        let item = error_item_with(Some(value), QueryValue::Str("c".into()));
        let tree = QueryValue::List(vec![item]);
        let name = format!("field_slot_{kind}");
        match kind {
            "Null" => expect_ok(&name, tree, |out| {
                if out.errors[0].0.path.is_some() {
                    return Err("null field must decode to no path".to_string());
                }
                Ok(())
            }),
            "List" => expect_ok(&name, tree, |out| {
                if out.errors[0].0.path.as_ref() != Some(&hpath(&["x"])) {
                    return Err("expected field [\"x\"]".to_string());
                }
                Ok(())
            }),
            _ => expect_err(&name, tree, E::BadFieldType),
        }
    }
}

/// Field-path segment slot (`decode.rs:106-111`): only Str segments are
/// accepted; every other kind in a non-first segment position is
/// BadFieldType.
#[test]
fn wrong_kind_field_segment_matrix() {
    for (kind, value) in kinds() {
        let path = QueryValue::List(vec![
            QueryValue::Str("first".into()),
            value,
            QueryValue::Str("last".into()),
        ]);
        let item = error_item_with(Some(path), QueryValue::Str("c".into()));
        let tree = QueryValue::List(vec![item]);
        let name = format!("field_segment_{kind}");
        if kind == "Str" {
            expect_ok(&name, tree, |out| {
                let want = Some(hpath(&["first", "s", "last"]));
                if out.errors[0].0.path != want {
                    return Err("expected preserved three-segment path".to_string());
                }
                Ok(())
            });
        } else {
            expect_err(&name, tree, E::BadFieldType);
        }
    }
}

/// "stop" slot (`decode.rs:61-65`): Bool accepted with the decoded value;
/// every other kind is BadStopType.
#[test]
fn wrong_kind_stop_matrix() {
    for (kind, value) in kinds() {
        let mut root = shamir_types::types::common::new_map();
        root.insert("errors".to_string(), QueryValue::List(vec![]));
        root.insert("stop".to_string(), value);
        let tree = QueryValue::Map(root);
        let name = format!("stop_slot_{kind}");
        if kind == "Bool" {
            expect_ok(&name, tree, |out| {
                if !out.stop {
                    return Err("expected stop=true".to_string());
                }
                Ok(())
            });
        } else {
            expect_err(&name, tree, E::BadStopType);
        }
    }
}

/// Producer-derived control for the matrix: the same slots filled with
/// producer output decode to the exact seed contents.
#[test]
fn wrong_kind_matrix_producer_control() {
    let mut seed = Validation::accept();
    seed.field_error(HOSTILE_REPO, &hpath(&["a", "b"]), RULE_FAULT);
    seed.stop();
    let tree = validation_to_query_value(&seed, HOSTILE_REPO, &spell_hostile)
        .expect("producer encode of seed");
    let ctx = CaseCtx::new("matrix_producer_control", &tree_bytes(&tree));
    guard_case(ctx, move || {
        let out = decode_validation_result(&tree, HOSTILE_REPO, &resolve_hostile)
            .map_err(|e| format!("producer form must decode, got {e}"))?;
        if out.errors != seed.errors {
            return Err("producer control: decoded errors mismatch the seed".to_string());
        }
        if !out.stop {
            return Err("producer control: decoded stop mismatch the seed".to_string());
        }
        Ok(())
    });
}

/// Regression oracle against partial-result acceptance: a mixed error list
/// whose first item is a valid record-level string and whose second item is
/// a `Bool` must be rejected wholesale with [`ValidatorDecodeError`
/// ::BadItemType], never partially accepted. The item loop in
/// `decode_error_list` (`codecs/decode.rs:75-80`) pushes with `?` so any
/// invalid item aborts the whole list, and `decode_single_error` maps a
/// non-Str/non-Map item to `BadItemType` (`codecs/decode.rs:120`). If the
/// decoder ever returned `Ok` here, the case fails inside the worker and
/// [`guard_case`] reports it with the encoded `QueryValue` bytes.
#[test]
fn partial_error_list_is_rejected_not_partially_accepted() {
    let tree = QueryValue::List(vec![QueryValue::Str("good".into()), QueryValue::Bool(true)]);
    let bytes = tree_bytes(&tree);
    let ctx = CaseCtx::new(
        "partial_error_list_is_rejected_not_partially_accepted",
        &bytes,
    );
    guard_case(ctx, move || {
        match decode_validation_result(&tree, HOSTILE_REPO, &resolve_hostile) {
            Ok(outcome) => Err(format!(
                "expected BadItemType for [Str(\"good\"), Bool(true)], got partial \
             acceptance with {} error(s)",
                outcome.errors.len()
            )),
            Err(ValidatorDecodeError::BadItemType) => Ok(()),
            Err(e) => Err(format!("expected BadItemType, got {e:?}")),
        }
    });
}

// Allocation probes for this suite live in `structural_tests.rs`, where
// they can be measured directly against real-producer bytes whose
// collection headers are parsed (never raw handwritten header literals);
// this file keeps only producer-derived byte mutations and the structurally
// built wrong-kind matrix.
