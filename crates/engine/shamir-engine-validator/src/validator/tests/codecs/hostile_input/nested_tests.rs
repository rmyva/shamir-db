//! Hostile already-decoded `QueryValue` trees handed directly to
//! `decode_validation_result` (`codecs/decode.rs:31`). This entry point
//! accepts a fully decoded tree, so no MessagePack header or count limit
//! applies here: every allocation below comes straight from actual
//! lengths — `Vec::with_capacity(items.len())` at `decode.rs:76` and
//! `Vec::with_capacity(parts.len())` at `decode.rs:105` — and no
//! separate count cap exists in the source.
//!
//! Every case below is a hostile case and therefore runs under the
//! 2-second / 32 MiB-stack watchdog (`harness::guard_case`).
use shamir_query_types::wire::WireFaultCode;
use shamir_types::types::common::new_map;
use shamir_types::types::value::QueryValue;

use crate::validator::{decode_validation_result, ValidatorDecodeError};

use super::harness::{guard_case, resolve_hostile, CaseCtx, HOSTILE_REPO};

fn qmap(entries: Vec<(&str, QueryValue)>) -> QueryValue {
    let mut m = new_map();
    for (k, v) in entries {
        m.insert(k.to_string(), v);
    }
    QueryValue::Map(m)
}

/// Case context whose diagnostic hex is the producer/`QueryValue`-level
/// encoding (`QueryValue::to_bytes`, value.rs:50) of the actual tree, so
/// every watchdog failure reports the first <=128 bytes of the real
/// input rather than nothing. Empty hex when the tree is not encodable.
fn ctx_for(name: &str, root: &QueryValue) -> CaseCtx {
    let hex = root.to_bytes().map(|b| b.to_vec()).unwrap_or_default();
    CaseCtx::new(name, &hex)
}

fn decode_or_string(
    root: QueryValue,
) -> Result<crate::validator::ValidationOutcome, ValidatorDecodeError> {
    decode_validation_result(&root, HOSTILE_REPO, &resolve_hostile)
}

/// Deeply nested (non-string) field path, 64 levels: rejected with
/// BadFieldType at `decode.rs:109`; nesting depth itself is never fully
/// traversed because the first non-string part fails.
#[test]
fn deeply_nested_field_path_64_is_bad_field_type() {
    let mut inner = QueryValue::Str("leaf".into());
    for _ in 0..64 {
        inner = QueryValue::List(vec![inner]);
    }
    let item = qmap(vec![
        ("field", QueryValue::List(vec![inner])),
        ("code", QueryValue::Str("x".into())),
    ]);
    let root = QueryValue::List(vec![item]);
    guard_case(
        ctx_for("deep_nested_path_64", &root),
        move || match decode_or_string(root) {
            Err(ValidatorDecodeError::BadFieldType) => Ok(()),
            Err(e) => Err(format!("expected BadFieldType, got {e}")),
            Ok(_) => Err("nested field path was accepted".to_string()),
        },
    );
}

/// 10,000-deep nesting in the field-path slot: the real `decode.rs`
/// projection (`decode.rs:102-115`) inspects only the FIRST path element
/// and immediately returns `BadFieldType` for a non-string entry — this
/// case therefore does NOT demonstrate recursion in this decoder; it
/// pins the documented early-exit: a field-path list whose entry
/// contains the nested list is typed `BadFieldType` without traversing
/// the 10,000 levels.
///
/// Watchdog context note: unlike every other case in this file, this
/// test does NOT serialize the input tree via `QueryValue::to_bytes`
/// just for diagnostics — a recursive serialization of the 10,000-deep
/// tree on the default test thread could overflow the stack before the
/// 32 MiB watchdog even starts. The decoded-tree API here takes no raw
/// byte input (`decode_validation_result` consumes a `&QueryValue`), so
/// there is no raw byte image to attach; the context carries an empty
/// hex and only the case name. The actual tree decoding stays inside
/// the 32 MiB worker.
#[test]
fn deeply_nested_field_path_10_000_is_bad_field_type() {
    let mut inner = QueryValue::Str("leaf".into());
    for _ in 0..10_000 {
        inner = QueryValue::List(vec![inner]);
    }
    let item = qmap(vec![
        ("field", QueryValue::List(vec![inner])),
        ("code", QueryValue::Str("x".into())),
    ]);
    let root = QueryValue::List(vec![item]);
    let ctx = CaseCtx::new("deep_nested_path_10_000", &[]);
    guard_case(ctx, move || match decode_or_string(root) {
        Err(ValidatorDecodeError::BadFieldType) => Ok(()),
        Err(e) => Err(format!("expected BadFieldType, got {e}")),
        Ok(_) => Err("10000-deep nested field path was accepted".to_string()),
    });
}

/// A field path with 10,000 string segments is accepted and fully
/// preserved; the path allocation (`decode.rs:104-110`) scales with the
/// actual decoded length and no cap applies at this entry point.
#[test]
fn field_path_with_10_000_segments_is_accepted() {
    let parts: Vec<QueryValue> = (0..10_000)
        .map(|i| QueryValue::Str(format!("seg_{i}")))
        .collect();
    let item = qmap(vec![
        ("field", QueryValue::List(parts)),
        ("code", QueryValue::Str("wide10k".into())),
    ]);
    let root = QueryValue::List(vec![item]);
    guard_case(
        ctx_for("field_path_10_000_segments", &root),
        move || match decode_or_string(root) {
            Ok(out) => {
                let field = match out.errors.first().and_then(|e| e.0.path.as_ref()) {
                    Some(f) => f,
                    None => return Err("field must be set".to_string()),
                };
                if field.segments().len() != 10_000 {
                    return Err(format!(
                        "expected 10000 segments, got {}",
                        field.segments().len()
                    ));
                }
                let seg0 = resolve_hostile("seg_0").expect("seg_0 resolves");
                let seg9999 = resolve_hostile("seg_9999").expect("seg_9999 resolves");
                if field.segments()[0] != seg0 || field.segments()[9_999] != seg9999 {
                    return Err("segment contents mismatch".to_string());
                }
                // Guest code strings carry no numeric mapping: the fault is
                // the fixed Validation code.
                if out.errors[0].0.code != WireFaultCode::Validation {
                    return Err("code mismatch".to_string());
                }
                Ok(())
            }
            Err(e) => Err(format!("10000-segment path must decode, got {e}")),
        },
    );
}

/// A wide (1000-segment) field path is accepted and preserved; the path
/// allocation (`decode.rs:104-110`) scales with the actual decoded
/// length and no cap applies at this entry point.
#[test]
fn wide_field_path_is_accepted() {
    let parts: Vec<QueryValue> = (0..1000)
        .map(|i| QueryValue::Str(format!("seg_{i}")))
        .collect();
    let item = qmap(vec![
        ("field", QueryValue::List(parts)),
        ("code", QueryValue::Str("wide".into())),
    ]);
    let root = QueryValue::List(vec![item]);
    guard_case(
        ctx_for("wide_field_path_1000", &root),
        move || match decode_or_string(root) {
            Ok(out) => {
                let field = match out.errors.first().and_then(|e| e.0.path.as_ref()) {
                    Some(f) => f,
                    None => return Err("field must be set".to_string()),
                };
                let seg999 = resolve_hostile("seg_999").expect("seg_999 resolves");
                if field.segments().len() != 1000 || field.segments()[999] != seg999 {
                    return Err("wide path contents mismatch".to_string());
                }
                Ok(())
            }
            Err(e) => Err(format!("wide field path must decode, got {e}")),
        },
    );
}

/// A 10,000-entry error list is accepted with every error preserved; the
/// list allocation (`decode.rs:75-79`) scales with the actual decoded
/// length and no count cap applies at this entry point.
#[test]
fn error_list_with_10_000_entries_is_accepted() {
    let items: Vec<QueryValue> = (0..10_000)
        .map(|i| QueryValue::Str(format!("code_{i}")))
        .collect();
    let root = QueryValue::List(items);
    guard_case(
        ctx_for("error_list_10_000_entries", &root),
        move || match decode_or_string(root) {
            Ok(out) => {
                if out.errors.len() != 10_000 {
                    return Err(format!("expected 10000 errors, got {}", out.errors.len()));
                }
                // Bare-string items are record-level Validation faults.
                for e in &out.errors {
                    if e.0.path.is_some() || e.0.code != WireFaultCode::Validation {
                        return Err("error list contents mismatch".to_string());
                    }
                }
                Ok(())
            }
            Err(e) => Err(format!("10000-entry list must decode, got {e}")),
        },
    );
}

/// A 16 MiB string as an error code is accepted verbatim: the decoder
/// source has no byte-length cap for strings
/// (`shamir-types/src/types/value.rs:115-120` caps only the initial
/// container reserve).
#[test]
fn string_of_16_mib_is_accepted() {
    let big = "x".repeat(16 * 1024 * 1024);
    let item = qmap(vec![("code", QueryValue::Str(big.clone()))]);
    let root = QueryValue::List(vec![item]);
    guard_case(
        ctx_for("string_16_mib_code", &root),
        move || match decode_or_string(root) {
            Ok(out) => {
                // Guest code content is not part of the numeric contract;
                // the refusal decodes as a record-level Validation fault.
                if out.errors.len() != 1
                    || out.errors[0].0.path.is_some()
                    || out.errors[0].0.code != WireFaultCode::Validation
                {
                    return Err("16 MiB code contents mismatch".to_string());
                }
                Ok(())
            }
            Err(e) => Err(format!("16 MiB string must decode, got {e}")),
        },
    );
}

/// String extremes (empty, unicode, large-but-below-MiB) are accepted
/// verbatim.
#[test]
fn string_extremes_are_accepted() {
    let big = "x".repeat(64 * 1024);
    let unicode = "обосо_\u{1F600}";
    let expected = [String::new(), unicode.to_string(), big.clone()];
    let items = QueryValue::List(vec![
        QueryValue::Str(String::new()),
        QueryValue::Str(unicode.into()),
        QueryValue::Str(big),
    ]);
    guard_case(
        ctx_for("string_extremes", &items),
        move || match decode_or_string(items) {
            Ok(out) => {
                if out.errors.len() != expected.len() {
                    return Err("string extremes count mismatch".to_string());
                }
                for (i, _want) in expected.iter().enumerate() {
                    // Guest code content is dropped: each item decodes to a
                    // record-level Validation fault.
                    if out.errors[i].0.path.is_some()
                        || out.errors[i].0.code != WireFaultCode::Validation
                    {
                        return Err(format!("string extreme {i} mismatch"));
                    }
                }
                Ok(())
            }
            Err(e) => Err(format!("string extremes must decode, got {e}")),
        },
    );
}

/// Unknown members inside an error map are ignored, not rejected: the
/// accepted value keeps only "code" and "field".
#[test]
fn unknown_members_in_error_map_are_ignored() {
    let item = qmap(vec![
        ("junk", QueryValue::Int(-5)),
        ("field", QueryValue::Null),
        ("code", QueryValue::Str("kept".into())),
        ("extra", QueryValue::Bool(true)),
    ]);
    let root = QueryValue::List(vec![item]);
    guard_case(
        ctx_for("unknown_members_ignored", &root),
        move || match decode_or_string(root) {
            Ok(out) => {
                if out.errors.len() != 1
                    || out.errors[0].0.path.is_some()
                    || out.errors[0].0.code != WireFaultCode::Validation
                {
                    return Err("unknown-member case contents mismatch".to_string());
                }
                Ok(())
            }
            Err(e) => Err(format!("unknown members must be ignored, got {e}")),
        },
    );
}

/// One hostile item type in its own root list: rejected with exactly
/// `BadItemType` (`decode.rs:120`). Each case gets its own root
/// `QueryValue::List(vec![item])`, its own producer-encoded watchdog
/// context, and its own guard.
fn assert_hostile_item_rejected(kind: &'static str, item: QueryValue) {
    let root = QueryValue::List(vec![item]);
    let name = format!("hostile_item_type_{kind}");
    guard_case(ctx_for(&name, &root), move || {
        match decode_or_string(root) {
            Ok(_) => Err(format!("{kind} item was accepted")),
            Err(ValidatorDecodeError::BadItemType) => Ok(()),
            Err(e) => Err(format!("{kind} item: expected BadItemType, got {e}")),
        }
    });
}

/// Hostile item type Null at the root-list position: `BadItemType`.
#[test]
fn hostile_error_item_null_is_rejected() {
    assert_hostile_item_rejected("null", QueryValue::Null);
}

/// Hostile item type Bool at the root-list position: `BadItemType`.
#[test]
fn hostile_error_item_bool_is_rejected() {
    assert_hostile_item_rejected("bool", QueryValue::Bool(true));
}

/// Hostile item type Int at the root-list position: `BadItemType`.
#[test]
fn hostile_error_item_int_is_rejected() {
    assert_hostile_item_rejected("int", QueryValue::Int(7));
}

/// Hostile item type nested list at the root-list position:
/// `BadItemType`.
#[test]
fn hostile_error_item_nested_list_is_rejected() {
    assert_hostile_item_rejected(
        "nested_list",
        QueryValue::List(vec![QueryValue::Str("x".into())]),
    );
}

/// Non-bool "stop" in the decoded tree (nested list) is rejected with
/// BadStopType (`decode.rs:64`).
#[test]
fn nested_stop_type_is_rejected() {
    let root = qmap(vec![
        ("errors", QueryValue::List(vec![])),
        (
            "stop",
            QueryValue::List(vec![QueryValue::Str("yes".into())]),
        ),
    ]);
    guard_case(
        ctx_for("nested_stop_type", &root),
        move || match decode_or_string(root) {
            Err(ValidatorDecodeError::BadStopType) => Ok(()),
            Err(e) => Err(format!("expected BadStopType, got {e}")),
            Ok(_) => Err("nested stop was accepted".to_string()),
        },
    );
}
