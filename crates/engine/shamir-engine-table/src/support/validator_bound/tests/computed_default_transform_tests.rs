use shamir_query_types::filter::{FilterValue, FnCall};
use shamir_types::types::common::new_map;
use shamir_types::types::value::QueryValue;

use crate::support::test_seams::test_support::filter_field_target::id_path;
use crate::write::write_helpers::apply_transforms;
use shamir_engine_validator::validator::TransformSpec;
use shamir_query_types::read::IdPath;
use shamir_types::core::interner::Interner;
use shamir_wasm_host::builtin_scalars;

/// Test interner registering every field this file transforms ("tag").
/// Lookup only — mirroring the repo dictionary a real write sees.
fn test_interner() -> Interner {
    let interner = Interner::new();
    interner.touch_ind("tag").expect("tag interns");
    interner
}

fn spec_tag(expr: TransformSpec) -> (IdPath, TransformSpec) {
    (id_path(&test_interner(), "tag"), expr)
}

// ── ③.2c: computed-default expression evaluated via apply_transforms ──────────

#[test]
fn computed_default_fn_call_stamps_absent_field() {
    // strings/upper("hello") → "HELLO"
    let expr = FilterValue::FnCall {
        call: FnCall::complex(
            "strings/upper",
            vec![FilterValue::String("hello".to_string())],
        ),
    };

    let mut m = new_map();
    m.insert("name".to_string(), QueryValue::Str("alice".into()));
    let mut rec = QueryValue::Map(m);

    let transforms = vec![spec_tag(TransformSpec::ComputedDefault(expr))];

    apply_transforms(
        &mut rec,
        &test_interner(),
        &transforms,
        builtin_scalars(),
        0,
        true,
    );

    // The computed default should have stamped "HELLO" into the absent "tag" field.
    let tag = match &rec {
        QueryValue::Map(m) => m.get("tag").cloned(),
        _ => None,
    };
    assert_eq!(
        tag,
        Some(QueryValue::Str("HELLO".to_string())),
        "computed default expr should evaluate strings/upper('hello') → 'HELLO'"
    );
}

#[test]
fn computed_default_does_not_overwrite_present_value() {
    let expr = FilterValue::FnCall {
        call: FnCall::complex(
            "strings/upper",
            vec![FilterValue::String("hello".to_string())],
        ),
    };

    let mut m = new_map();
    m.insert("tag".to_string(), QueryValue::Str("existing".into()));
    let mut rec = QueryValue::Map(m);

    let transforms = vec![spec_tag(TransformSpec::ComputedDefault(expr))];

    apply_transforms(
        &mut rec,
        &test_interner(),
        &transforms,
        builtin_scalars(),
        0,
        true,
    );

    // Present value must NOT be overwritten.
    let tag = match &rec {
        QueryValue::Map(m) => m.get("tag").cloned(),
        _ => None,
    };
    assert_eq!(
        tag,
        Some(QueryValue::Str("existing".to_string())),
        "computed default must not overwrite a present value"
    );
}

#[test]
fn computed_default_does_not_overwrite_explicit_null() {
    let expr = FilterValue::FnCall {
        call: FnCall::simple("strings/upper"),
    };

    let mut m = new_map();
    m.insert("tag".to_string(), QueryValue::Null);
    let mut rec = QueryValue::Map(m);

    let transforms = vec![spec_tag(TransformSpec::ComputedDefault(expr))];

    apply_transforms(
        &mut rec,
        &test_interner(),
        &transforms,
        builtin_scalars(),
        0,
        true,
    );

    // Explicit Null is present → absence check fails → no stamp.
    let tag = match &rec {
        QueryValue::Map(m) => m.get("tag").cloned(),
        _ => None,
    };
    assert_eq!(
        tag,
        Some(QueryValue::Null),
        "computed default must not overwrite explicit Null (keystone invariant)"
    );
}
