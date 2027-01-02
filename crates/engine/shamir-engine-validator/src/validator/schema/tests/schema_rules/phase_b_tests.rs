//! Unit tests for Phase B declarative-schema checks:
//! scalar-bridge, format, cross-field.
//!
//! Each check has an accept + reject case; the scalar-bridge `None`-resolver
//! path (silent skip) is covered explicitly.

use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc,
};
use std::time::{Duration, Instant};

use shamir_funclib::registry::FnEntry;
use shamir_funclib::scalar_resolver::{ScalarResolver, UserScalarLayer};
use shamir_query_types::wire::WireFaultCode;
use shamir_types::record_view::ScalarRef;
use shamir_types::types::common::new_map;
use shamir_types::types::value::QueryValue;

use crate::validator::encode::Validation;
use crate::validator::record_fields::OwnedFields;
use crate::validator::schema::constraints::Constraints;
use crate::validator::schema::cross_field::{CompareOp, CrossFieldCompare};
use crate::validator::schema::field_rule::FieldRule;
use crate::validator::schema::format::FormatKind;
use crate::validator::schema::type_tag::TypeTag;
use crate::validator::tests::support::{fid_path, lazy_dict};

// ── helpers ─────────────────────────────────────────────────────────────────

fn assert_ticker_progress(ticker: &AtomicU64) {
    let before = ticker.load(Ordering::Relaxed);
    // Holds the closure until the ticker moves; the bound only ends a stall.
    let deadline = Instant::now() + Duration::from_secs(30);
    while ticker.load(Ordering::Relaxed).saturating_sub(before) < 3 {
        assert!(Instant::now() < deadline, "ticker stalled at {before}");
        std::thread::yield_now();
    }
}

fn fields_from(pairs: Vec<(&str, QueryValue)>) -> QueryValue {
    let mut m = new_map();
    for (k, v) in pairs {
        m.insert(k.to_string(), v);
    }
    QueryValue::Map(m)
}

/// Repo scope slot for phase-B fixtures.
const REPO: u64 = 0;

fn check_extended_no_ctx(rule: &FieldRule, qv: &QueryValue) -> Validation {
    let fields = OwnedFields::new(qv, lazy_dict());
    let mut v = Validation::accept();
    rule.check_extended(&fields, rule.path.segments(), REPO, None, None, &mut v);
    v
}

fn check_extended_with_resolver(
    rule: &FieldRule,
    qv: &QueryValue,
    resolver: &ScalarResolver,
) -> Validation {
    use shamir_types::access::Actor;

    let fields = OwnedFields::new(qv, lazy_dict());
    let actor = Actor::default();
    let ctx = crate::validator::record_validator::ValidatorCtx::with_scalars(
        &actor,
        REPO,
        lazy_dict(),
        resolver,
    );
    let mut v = Validation::accept();
    rule.check_extended(
        &fields,
        rule.path.segments(),
        REPO,
        Some(&ctx),
        None,
        &mut v,
    );
    v
}

fn rule_with(path: &str, ty: TypeTag, constraints: Constraints) -> FieldRule {
    FieldRule {
        path: fid_path(&[path]),
        ty,
        constraints,
        keyset_safe: false,
    }
}

// ═══════════════════════════════════════════════════════════════════════
// 1. SCALAR-BRIDGE
// ═══════════════════════════════════════════════════════════════════════

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn scalar_bridge_argon_keeps_worker_live() {
    let ticker = Arc::new(AtomicU64::new(0));
    let ticks = Arc::clone(&ticker);
    let ticker_task = tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_millis(1)).await;
            ticks.fetch_add(1, Ordering::Relaxed);
        }
    });
    let invoked = Arc::new(AtomicU64::new(0));
    let invoked_in_scalar = Arc::clone(&invoked);
    let result = tokio::spawn(async move {
        let layer = Arc::new(UserScalarLayer::new());
        layer.register(
            "crypto/argon2id",
            FnEntry::pure(
                move |_| {
                    invoked_in_scalar.fetch_add(1, Ordering::Relaxed);
                    assert_ticker_progress(&ticker);
                    Ok(QueryValue::Bool(true))
                },
                1,
                Some(1),
            ),
        );
        let resolver = ScalarResolver::new(layer);
        let rule = rule_with(
            "x",
            TypeTag::String,
            Constraints {
                scalar: Some("crypto/argon2id".into()),
                ..Default::default()
            },
        );
        let qv = fields_from(vec![("x", QueryValue::Str("value".into()))]);
        let result = check_extended_with_resolver(&rule, &qv, &resolver);
        assert!(result.is_ok(), "{:?}", result.errors);
    })
    .await;
    ticker_task.abort();
    let _ = ticker_task.await;
    result.unwrap();
    // The ticker assertion lives inside the scalar: prove the scalar ran exactly once.
    assert_eq!(invoked.load(Ordering::Relaxed), 1);
}

#[test]
fn scalar_bridge_accepts_valid_email() {
    let rule = rule_with(
        "email",
        TypeTag::String,
        Constraints {
            scalar: Some("validate/is_email".into()),
            ..Default::default()
        },
    );
    let qv = fields_from(vec![("email", QueryValue::Str("alice@example.com".into()))]);
    let resolver = ScalarResolver::builtins_only();
    let v = check_extended_with_resolver(&rule, &qv, &resolver);
    assert!(v.is_ok(), "valid email should pass: {:?}", v.errors);
}

#[test]
fn scalar_bridge_rejects_invalid_email() {
    let rule = rule_with(
        "email",
        TypeTag::String,
        Constraints {
            scalar: Some("validate/is_email".into()),
            ..Default::default()
        },
    );
    let qv = fields_from(vec![("email", QueryValue::Str("not-an-email".into()))]);
    let resolver = ScalarResolver::builtins_only();
    let v = check_extended_with_resolver(&rule, &qv, &resolver);
    assert!(!v.is_ok(), "invalid email should fail");
    assert_eq!(v.errors[0].0.code, WireFaultCode::Validation);
}

#[test]
fn scalar_bridge_none_resolver_skips_silently() {
    // scalar-bridge rule but no resolver wired — must NOT panic, must NOT
    // produce an error (silent skip).
    let rule = rule_with(
        "email",
        TypeTag::String,
        Constraints {
            scalar: Some("validate/is_email".into()),
            ..Default::default()
        },
    );
    let qv = fields_from(vec![("email", QueryValue::Str("not-an-email".into()))]);
    let v = check_extended_no_ctx(&rule, &qv);
    assert!(
        v.is_ok(),
        "scalar-bridge with None resolver should skip: {:?}",
        v.errors
    );
}

#[test]
fn scalar_bridge_unknown_function_fails_closed() {
    let rule = rule_with(
        "x",
        TypeTag::String,
        Constraints {
            scalar: Some("does_not_exist".into()),
            ..Default::default()
        },
    );
    let qv = fields_from(vec![("x", QueryValue::Str("anything".into()))]);
    let resolver = ScalarResolver::builtins_only();
    let v = check_extended_with_resolver(&rule, &qv, &resolver);
    assert!(!v.is_ok(), "unknown scalar should fail closed");
    assert_eq!(v.errors[0].0.code, WireFaultCode::Validation);
}

// ═══════════════════════════════════════════════════════════════════════
// 2. FORMAT
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn format_email_accepts_valid() {
    let rule = rule_with(
        "email",
        TypeTag::String,
        Constraints {
            format: Some(FormatKind::Email),
            ..Default::default()
        },
    );
    let qv = fields_from(vec![("email", QueryValue::Str("bob@example.com".into()))]);
    let v = check_extended_no_ctx(&rule, &qv);
    assert!(v.is_ok(), "valid email format should pass: {:?}", v.errors);
}

#[test]
fn format_email_rejects_invalid() {
    let rule = rule_with(
        "email",
        TypeTag::String,
        Constraints {
            format: Some(FormatKind::Email),
            ..Default::default()
        },
    );
    let qv = fields_from(vec![("email", QueryValue::Str("no-at-sign".into()))]);
    let v = check_extended_no_ctx(&rule, &qv);
    assert!(!v.is_ok(), "invalid email format should fail");
    assert_eq!(v.errors[0].0.code, WireFaultCode::BadFormat);
}

#[test]
fn format_url_accepts_valid() {
    let rule = rule_with(
        "homepage",
        TypeTag::String,
        Constraints {
            format: Some(FormatKind::Url),
            ..Default::default()
        },
    );
    let qv = fields_from(vec![(
        "homepage",
        QueryValue::Str("https://example.com/page".into()),
    )]);
    let v = check_extended_no_ctx(&rule, &qv);
    assert!(v.is_ok(), "valid url should pass: {:?}", v.errors);
}

#[test]
fn format_url_rejects_invalid() {
    let rule = rule_with(
        "homepage",
        TypeTag::String,
        Constraints {
            format: Some(FormatKind::Url),
            ..Default::default()
        },
    );
    let qv = fields_from(vec![("homepage", QueryValue::Str("not-a-url".into()))]);
    let v = check_extended_no_ctx(&rule, &qv);
    assert!(!v.is_ok());
    assert_eq!(v.errors[0].0.code, WireFaultCode::BadFormat);
}

#[test]
fn format_uuid_accepts_valid() {
    let rule = rule_with(
        "id",
        TypeTag::String,
        Constraints {
            format: Some(FormatKind::Uuid),
            ..Default::default()
        },
    );
    let qv = fields_from(vec![(
        "id",
        QueryValue::Str("550e8400-e29b-41d4-a716-446655440000".into()),
    )]);
    let v = check_extended_no_ctx(&rule, &qv);
    assert!(v.is_ok(), "valid uuid should pass: {:?}", v.errors);
}

#[test]
fn format_uuid_rejects_invalid() {
    let rule = rule_with(
        "id",
        TypeTag::String,
        Constraints {
            format: Some(FormatKind::Uuid),
            ..Default::default()
        },
    );
    let qv = fields_from(vec![("id", QueryValue::Str("not-a-uuid".into()))]);
    let v = check_extended_no_ctx(&rule, &qv);
    assert!(!v.is_ok());
    assert_eq!(v.errors[0].0.code, WireFaultCode::BadFormat);
}

#[test]
fn format_date_accepts_rfc3339() {
    let rule = rule_with(
        "created_at",
        TypeTag::String,
        Constraints {
            format: Some(FormatKind::Date),
            ..Default::default()
        },
    );
    let qv = fields_from(vec![(
        "created_at",
        QueryValue::Str("2024-01-31T08:30:00Z".into()),
    )]);
    let v = check_extended_no_ctx(&rule, &qv);
    assert!(v.is_ok(), "rfc3339 date should pass: {:?}", v.errors);
}

#[test]
fn format_date_accepts_either_case_of_t_and_z() {
    let rule = rule_with(
        "created_at",
        TypeTag::String,
        Constraints {
            format: Some(FormatKind::Date),
            ..Default::default()
        },
    );
    for stamp in [
        "2021-06-02T15:30:45Z",
        "2021-06-02t15:30:45Z",
        "2021-06-02T15:30:45z",
        "2021-06-02t15:30:45z",
        "2021-06-02t15:30:45.5+03:00",
    ] {
        let qv = fields_from(vec![("created_at", QueryValue::Str(stamp.into()))]);
        let v = check_extended_no_ctx(&rule, &qv);
        assert!(v.is_ok(), "{stamp} is RFC 3339: {:?}", v.errors);
    }
}

#[test]
fn format_date_accepts_bare_calendar_date() {
    let rule = rule_with(
        "dob",
        TypeTag::String,
        Constraints {
            format: Some(FormatKind::Date),
            ..Default::default()
        },
    );
    let qv = fields_from(vec![("dob", QueryValue::Str("2024-02-29".into()))]);
    let v = check_extended_no_ctx(&rule, &qv);
    assert!(v.is_ok(), "2024-02-29 is a leap-year date: {:?}", v.errors);
}

#[test]
fn format_date_rejects_invalid_calendar_date() {
    let rule = rule_with(
        "dob",
        TypeTag::String,
        Constraints {
            format: Some(FormatKind::Date),
            ..Default::default()
        },
    );
    let qv = fields_from(vec![("dob", QueryValue::Str("2023-02-29".into()))]);
    let v = check_extended_no_ctx(&rule, &qv);
    assert!(!v.is_ok(), "2023-02-29 is NOT a leap-year date");
    assert_eq!(v.errors[0].0.code, WireFaultCode::BadFormat);
}

#[test]
fn format_date_rejects_garbage() {
    let rule = rule_with(
        "dob",
        TypeTag::String,
        Constraints {
            format: Some(FormatKind::Date),
            ..Default::default()
        },
    );
    let qv = fields_from(vec![("dob", QueryValue::Str("hello".into()))]);
    let v = check_extended_no_ctx(&rule, &qv);
    assert!(!v.is_ok());
    assert_eq!(v.errors[0].0.code, WireFaultCode::BadFormat);
}

#[test]
fn format_on_non_string_is_bad_format() {
    let rule = rule_with(
        "email",
        TypeTag::Any,
        Constraints {
            format: Some(FormatKind::Email),
            ..Default::default()
        },
    );
    let qv = fields_from(vec![("email", QueryValue::Int(42))]);
    let v = check_extended_no_ctx(&rule, &qv);
    assert!(!v.is_ok());
    assert_eq!(v.errors[0].0.code, WireFaultCode::BadFormat);
}

// ═══════════════════════════════════════════════════════════════════════
// 3. CROSS-FIELD
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn cross_field_le_accepts_when_start_le_end() {
    let rule = rule_with(
        "start",
        TypeTag::Int,
        Constraints {
            compare: Some(CrossFieldCompare::new(fid_path(&["end"]), CompareOp::Le)),
            ..Default::default()
        },
    );
    let qv = fields_from(vec![
        ("start", QueryValue::Int(10)),
        ("end", QueryValue::Int(20)),
    ]);
    let v = check_extended_no_ctx(&rule, &qv);
    assert!(v.is_ok(), "start <= end should pass: {:?}", v.errors);
}

#[test]
fn cross_field_le_rejects_when_start_gt_end() {
    let rule = rule_with(
        "start",
        TypeTag::Int,
        Constraints {
            compare: Some(CrossFieldCompare::new(fid_path(&["end"]), CompareOp::Le)),
            ..Default::default()
        },
    );
    let qv = fields_from(vec![
        ("start", QueryValue::Int(30)),
        ("end", QueryValue::Int(20)),
    ]);
    let v = check_extended_no_ctx(&rule, &qv);
    assert!(!v.is_ok(), "start > end should fail");
    assert_eq!(v.errors[0].0.code, WireFaultCode::CompareViolation);
}

#[test]
fn cross_field_lt_accepts() {
    let rule = rule_with(
        "lo",
        TypeTag::Int,
        Constraints {
            compare: Some(CrossFieldCompare::new(fid_path(&["hi"]), CompareOp::Lt)),
            ..Default::default()
        },
    );
    let qv = fields_from(vec![("lo", QueryValue::Int(1)), ("hi", QueryValue::Int(2))]);
    assert!(check_extended_no_ctx(&rule, &qv).is_ok());
}

#[test]
fn cross_field_lt_rejects_equal() {
    let rule = rule_with(
        "lo",
        TypeTag::Int,
        Constraints {
            compare: Some(CrossFieldCompare::new(fid_path(&["hi"]), CompareOp::Lt)),
            ..Default::default()
        },
    );
    let qv = fields_from(vec![("lo", QueryValue::Int(5)), ("hi", QueryValue::Int(5))]);
    let v = check_extended_no_ctx(&rule, &qv);
    assert!(!v.is_ok(), "lo == hi should fail Lt");
    assert_eq!(v.errors[0].0.code, WireFaultCode::CompareViolation);
}

#[test]
fn cross_field_skipped_when_other_absent() {
    // `end` is absent — the check is silently skipped.
    let rule = rule_with(
        "start",
        TypeTag::Int,
        Constraints {
            compare: Some(CrossFieldCompare::new(fid_path(&["end"]), CompareOp::Le)),
            ..Default::default()
        },
    );
    let qv = fields_from(vec![("start", QueryValue::Int(10))]);
    let v = check_extended_no_ctx(&rule, &qv);
    assert!(v.is_ok(), "absent other path should skip: {:?}", v.errors);
}

#[test]
fn cross_field_type_mismatch_on_incomparable_types() {
    // Int vs Str → incomparable → compare_type_mismatch.
    let rule = rule_with(
        "start",
        TypeTag::Int,
        Constraints {
            compare: Some(CrossFieldCompare::new(fid_path(&["end"]), CompareOp::Le)),
            ..Default::default()
        },
    );
    let qv = fields_from(vec![
        ("start", QueryValue::Int(10)),
        ("end", QueryValue::Str("hello".into())),
    ]);
    let v = check_extended_no_ctx(&rule, &qv);
    assert!(!v.is_ok(), "incomparable types should fail");
    assert_eq!(v.errors[0].0.code, WireFaultCode::CompareViolation);
}

#[test]
fn cross_field_string_eq_accepts() {
    let rule = rule_with(
        "a",
        TypeTag::String,
        Constraints {
            compare: Some(CrossFieldCompare::new(fid_path(&["b"]), CompareOp::Eq)),
            ..Default::default()
        },
    );
    let qv = fields_from(vec![
        ("a", QueryValue::Str("x".into())),
        ("b", QueryValue::Str("x".into())),
    ]);
    assert!(check_extended_no_ctx(&rule, &qv).is_ok());
}

#[test]
fn cross_field_string_eq_rejects() {
    let rule = rule_with(
        "a",
        TypeTag::String,
        Constraints {
            compare: Some(CrossFieldCompare::new(fid_path(&["b"]), CompareOp::Eq)),
            ..Default::default()
        },
    );
    let qv = fields_from(vec![
        ("a", QueryValue::Str("x".into())),
        ("b", QueryValue::Str("y".into())),
    ]);
    let v = check_extended_no_ctx(&rule, &qv);
    assert!(!v.is_ok(), "different strings should fail Eq");
    assert_eq!(v.errors[0].0.code, WireFaultCode::CompareViolation);
}

#[test]
fn compare_op_int_above_2_53_vs_f64() {
    let lhs = ScalarRef::Int(9_007_199_254_740_993_i64);
    let rhs = ScalarRef::F64(9_007_199_254_740_992.0_f64);
    assert_eq!(CompareOp::Gt.eval_scalar(lhs, rhs), Some(true));
    assert_eq!(CompareOp::Lt.eval_scalar(lhs, rhs), Some(false));
    assert_eq!(CompareOp::Eq.eval_scalar(lhs, rhs), Some(false));
    assert_eq!(CompareOp::Ne.eval_scalar(lhs, rhs), Some(true));
    assert_eq!(CompareOp::Ge.eval_scalar(lhs, rhs), Some(true));
    assert_eq!(CompareOp::Le.eval_scalar(lhs, rhs), Some(false));
}

#[test]
fn compare_op_f64_2_53_vs_int_above_2_53() {
    let lhs = ScalarRef::F64(9_007_199_254_740_992.0_f64);
    let rhs = ScalarRef::Int(9_007_199_254_740_993_i64);
    assert_eq!(CompareOp::Lt.eval_scalar(lhs, rhs), Some(true));
    assert_eq!(CompareOp::Gt.eval_scalar(lhs, rhs), Some(false));
}

#[test]
fn compare_op_int_below_negative_2_53_vs_f64() {
    let lhs = ScalarRef::Int(-9_007_199_254_740_993_i64);
    let rhs = ScalarRef::F64(-9_007_199_254_740_992.0_f64);
    assert_eq!(CompareOp::Lt.eval_scalar(lhs, rhs), Some(true));
    assert_eq!(CompareOp::Gt.eval_scalar(lhs, rhs), Some(false));
}

#[test]
fn compare_op_int_vs_f64_equal_values() {
    let big = ScalarRef::Int(9_007_199_254_740_992_i64);
    let big_f = ScalarRef::F64(9_007_199_254_740_992.0_f64);
    assert_eq!(CompareOp::Eq.eval_scalar(big, big_f), Some(true));
    assert_eq!(
        CompareOp::Eq.eval_scalar(ScalarRef::Int(42), ScalarRef::F64(42.0)),
        Some(true)
    );
}

#[test]
fn compare_op_int_vs_nan_is_none() {
    let ops = [
        CompareOp::Lt,
        CompareOp::Le,
        CompareOp::Eq,
        CompareOp::Ne,
        CompareOp::Ge,
        CompareOp::Gt,
    ];
    for op in ops {
        assert_eq!(
            op.eval_scalar(ScalarRef::Int(1), ScalarRef::F64(f64::NAN)),
            None
        );
        assert_eq!(
            op.eval_scalar(ScalarRef::F64(f64::NAN), ScalarRef::Int(1)),
            None
        );
    }
}
