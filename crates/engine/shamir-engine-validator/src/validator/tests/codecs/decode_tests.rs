use crate::validator::{decode_validation_result, ValidatorDecodeError};
use shamir_query_types::validator::ValidationError;
use shamir_query_types::wire::WireFault;
use shamir_types::types::common::new_map;
use shamir_types::types::value::QueryValue;

use crate::validator::tests::support::{interner_with, resolver_of};

/// Helper: build a `QueryValue::Map` from key-value pairs.
fn qmap(pairs: Vec<(&str, QueryValue)>) -> QueryValue {
    let mut m = new_map();
    for (k, v) in pairs {
        m.insert(k.to_owned(), v);
    }
    QueryValue::Map(m)
}

/// Repo scope slot used by all decode fixtures.
const REPO: u64 = 3;

/// Record-level refusal: fixed Validation code, no path, no repo scope.
fn record_fault() -> ValidationError {
    ValidationError(WireFault::code(crate::validator::encode::RULE_FAULT))
}

// ----- null => valid --------------------------------------------------------

#[test]
fn null_is_valid() {
    let out = decode_validation_result(&QueryValue::Null, REPO, &|_| None).unwrap();
    assert!(out.errors.is_empty());
    assert!(!out.stop);
}

// ----- empty list => valid --------------------------------------------------

#[test]
fn empty_list_is_valid() {
    let out = decode_validation_result(&QueryValue::List(vec![]), REPO, &|_| None).unwrap();
    assert!(out.errors.is_empty());
    assert!(!out.stop);
}

// ----- list of map errors ---------------------------------------------------

#[test]
fn list_of_map_errors() {
    let (interner, ids) = interner_with(&["address", "zip"]);
    let resolve = resolver_of(&interner);

    let items = QueryValue::List(vec![
        qmap(vec![
            (
                "field",
                QueryValue::List(vec![
                    QueryValue::Str("address".into()),
                    QueryValue::Str("zip".into()),
                ]),
            ),
            ("code", QueryValue::Str("invalid_zip".into())),
        ]),
        qmap(vec![("code", QueryValue::Str("missing_name".into()))]),
    ]);

    let out = decode_validation_result(&items, REPO, &resolve).unwrap();
    assert_eq!(out.errors.len(), 2);
    assert!(!out.stop);

    // Field path resolved to ids root-to-leaf, stamped with the repo scope;
    // the guest code string never reaches the numeric fault.
    let e0 = &out.errors[0].0;
    assert_eq!(e0.repo, Some(REPO));
    assert_eq!(e0.path.as_ref().unwrap().segments(), &[ids[0], ids[1]]);
    assert_eq!(e0.code, crate::validator::encode::RULE_FAULT);
    let e1 = &out.errors[1].0;
    // A record-level (pathless) map error carries no repo scope, exactly
    // like the encoder's record_fault.
    assert_eq!(e1.repo, None);
    assert_eq!(e1.path, None);
    assert_eq!(e1, &record_fault().0);
}

// ----- list with a bare-string error ----------------------------------------

#[test]
fn list_with_bare_string_error() {
    let (interner, ids) = interner_with(&["email"]);
    let resolve = resolver_of(&interner);

    let items = QueryValue::List(vec![
        QueryValue::Str("too_short".into()),
        qmap(vec![
            (
                "field",
                QueryValue::List(vec![QueryValue::Str("email".into())]),
            ),
            ("code", QueryValue::Str("invalid_format".into())),
        ]),
    ]);

    let out = decode_validation_result(&items, REPO, &resolve).unwrap();
    assert_eq!(out.errors.len(), 2);
    // A bare guest string is a record-level refusal (no path).
    assert_eq!(out.errors[0], record_fault());
    let e1 = &out.errors[1].0;
    assert_eq!(e1.repo, Some(REPO));
    assert_eq!(e1.path.as_ref().unwrap().segments(), &[ids[0]]);
}

// ----- map { errors, stop: true } -------------------------------------------

#[test]
fn map_with_errors_and_stop_true() {
    let v = qmap(vec![
        (
            "errors",
            QueryValue::List(vec![QueryValue::Str("fatal".into())]),
        ),
        ("stop", QueryValue::Bool(true)),
    ]);

    let out = decode_validation_result(&v, REPO, &|_| None).unwrap();
    assert_eq!(out.errors.len(), 1);
    assert!(out.stop);
}

// ----- malformed: non-bool stop ----------------------------------------------

#[test]
fn malformed_non_bool_stop() {
    let v = qmap(vec![
        (
            "errors",
            QueryValue::List(vec![QueryValue::Str("fatal".into())]),
        ),
        ("stop", QueryValue::Str("true".into())),
    ]);

    let err = decode_validation_result(&v, REPO, &|_| None).unwrap_err();
    assert!(
        matches!(err, ValidatorDecodeError::BadStopType),
        "expected BadStopType, got: {err}"
    );
}

// ----- map { errors } (stop defaults false) ---------------------------------

#[test]
fn map_with_errors_stop_defaults_false() {
    let v = qmap(vec![(
        "errors",
        QueryValue::List(vec![QueryValue::Str("warn".into())]),
    )]);

    let out = decode_validation_result(&v, REPO, &|_| None).unwrap();
    assert_eq!(out.errors.len(), 1);
    assert!(!out.stop);
}

// ----- map with field = null means record-level -----------------------------

#[test]
fn map_error_with_field_null() {
    let item = qmap(vec![
        ("field", QueryValue::Null),
        ("code", QueryValue::Str("record_level".into())),
    ]);
    let out = decode_validation_result(&QueryValue::List(vec![item]), REPO, &|_| None).unwrap();
    assert_eq!(out.errors[0].0.path, None);
    assert_eq!(out.errors[0].0.repo, None);
}

// ----- malformed: field segment unknown to the dictionary --------------------

#[test]
fn malformed_unknown_field_segment() {
    let (interner, _ids) = interner_with(&["address"]);
    let resolve = resolver_of(&interner);

    let item = qmap(vec![
        (
            "field",
            QueryValue::List(vec![
                QueryValue::Str("address".into()),
                QueryValue::Str("not_registered".into()),
            ]),
        ),
        ("code", QueryValue::Str("x".into())),
    ]);
    let v = QueryValue::List(vec![item]);

    let err = decode_validation_result(&v, REPO, &resolve).unwrap_err();
    assert!(
        matches!(err, ValidatorDecodeError::UnresolvedField),
        "expected UnresolvedField, got: {err}"
    );
}

// ----- malformed: missing code in map item ----------------------------------

#[test]
fn malformed_missing_code() {
    let (interner, _ids) = interner_with(&["x"]);
    let resolve = resolver_of(&interner);
    let item = qmap(vec![(
        "field",
        QueryValue::List(vec![QueryValue::Str("x".into())]),
    )]);
    let v = QueryValue::List(vec![item]);

    let err = decode_validation_result(&v, REPO, &resolve).unwrap_err();
    assert!(
        matches!(err, ValidatorDecodeError::MissingCode),
        "expected MissingCode, got: {err}"
    );
}

// ----- malformed: non-string code -------------------------------------------

#[test]
fn malformed_non_string_code() {
    let item = qmap(vec![("code", QueryValue::Int(42))]);
    let v = QueryValue::List(vec![item]);

    let err = decode_validation_result(&v, REPO, &|_| None).unwrap_err();
    assert!(
        matches!(err, ValidatorDecodeError::NonStringCode),
        "expected NonStringCode, got: {err}"
    );
}

// ----- malformed: wrong root type -------------------------------------------

#[test]
fn malformed_wrong_root_type() {
    let err = decode_validation_result(&QueryValue::Int(1), REPO, &|_| None).unwrap_err();
    assert!(
        matches!(err, ValidatorDecodeError::UnexpectedRootType),
        "expected UnexpectedRootType, got: {err}"
    );
}

#[test]
fn malformed_root_string() {
    let err =
        decode_validation_result(&QueryValue::Str("nope".into()), REPO, &|_| None).unwrap_err();
    assert!(matches!(err, ValidatorDecodeError::UnexpectedRootType));
}

// ----- malformed: bad item type (not string or map) -------------------------

#[test]
fn malformed_bad_item_type() {
    let v = QueryValue::List(vec![QueryValue::Bool(true)]);
    let err = decode_validation_result(&v, REPO, &|_| None).unwrap_err();
    assert!(
        matches!(err, ValidatorDecodeError::BadItemType),
        "expected BadItemType, got: {err}"
    );
}

// ----- malformed: map without "errors" key ----------------------------------

#[test]
fn malformed_map_without_errors_key() {
    let v = qmap(vec![("stop", QueryValue::Bool(true))]);
    let err = decode_validation_result(&v, REPO, &|_| None).unwrap_err();
    assert!(matches!(err, ValidatorDecodeError::UnexpectedRootType));
}
