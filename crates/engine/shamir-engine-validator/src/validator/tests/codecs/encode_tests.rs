use crate::validator::encode::guest_code_spelling;
use crate::validator::{
    decode_validation_result, validation_to_query_value, Validation, ValidationEncodeError,
    ValidatorDecodeError,
};
use shamir_query_types::read::FieldId;
use shamir_query_types::wire::WireFaultCode;
use shamir_types::types::value::QueryValue;

use crate::validator::tests::support::{interner_with, path, resolver_of};

/// Repo scope slot used by all encode fixtures.
const REPO: u64 = 2;

/// `decode(validation_to_query_value(v))` must round-trip the errors and
/// the stop flag for every variant the host encoder can produce. The
/// round trip crosses the guest ABI's named form through the dictionary
/// speller/resolver pair built from one interner.
fn assert_round_trip(v: &Validation, interner: &shamir_types::core::interner::Interner) {
    let spell = |id: FieldId| {
        interner
            .get_str(&shamir_types::core::interner::InternerKey::new(id.get()))
            .map(|s| s.to_string())
    };
    let encoded = validation_to_query_value(v, REPO, &spell).expect("all segments spellable");
    let resolve = resolver_of(interner);
    let decoded = decode_validation_result(&encoded, REPO, &resolve).unwrap();
    assert_eq!(decoded.errors, v.errors, "errors mismatch");
    assert_eq!(decoded.stop, v.stop, "stop mismatch");
}

#[test]
fn round_trip_accept() {
    let (interner, _ids) = interner_with(&[]);
    let v = Validation::accept();
    assert!(v.is_ok());
    assert_round_trip(&v, &interner);
}

#[test]
fn round_trip_single_error_record_level() {
    let (interner, _ids) = interner_with(&[]);
    let v = Validation::reject();
    assert_eq!(v.errors.len(), 1);
    // Record-level faults carry no path and no repo scope.
    assert_eq!(v.errors[0].0.path, None);
    assert_eq!(v.errors[0].0.repo, None);
    assert_eq!(v.errors[0].0.code, WireFaultCode::Validation);
    assert_round_trip(&v, &interner);
}

#[test]
fn round_trip_single_error_field_bound() {
    let (interner, ids) = interner_with(&["email"]);
    let mut v = Validation::accept();
    v.field_error(REPO, &path(&[ids[0]]), WireFaultCode::Validation);
    // Field-bound faults carry their repo scope and typed path.
    assert_eq!(v.errors[0].0.repo, Some(REPO));
    assert_eq!(v.errors[0].0.path.as_ref().unwrap().segments(), &[ids[0]]);
    assert_round_trip(&v, &interner);
}

#[test]
fn round_trip_multi_error_with_stop() {
    let (interner, ids) = interner_with(&["address", "zip"]);
    let mut v = Validation::accept();
    let zip = path(&[ids[0], ids[1]]);
    v.field_error(REPO, &zip, WireFaultCode::Validation)
        .error(WireFaultCode::Validation)
        .stop();
    assert_eq!(v.errors.len(), 2);
    assert!(v.stop);
    assert_eq!(v.errors[0].0.path, Some(zip.clone()));
    assert_eq!(v.errors[1].0.path, None);
    assert_round_trip(&v, &interner);
}

/// A segment missing from the dictionary must fail the encode — never emit
/// an unresolvable guest name.
#[test]
fn encode_fails_on_unspellable_segment() {
    let (_interner, ids) = interner_with(&["address"]);
    let mut v = Validation::accept();
    // A published field id from the fixture interner, but the speller below
    // deliberately returns `None` for it — the encode must still fail.
    let unpublished_in_speller = ids[0];
    v.field_error(
        REPO,
        &path(&[unpublished_in_speller]),
        WireFaultCode::Validation,
    );
    let spell = |_id: FieldId| -> Option<String> { None };
    assert!(validation_to_query_value(&v, REPO, &spell).is_err());
}

/// Known guest code spellings round-trip to their typed codes: the encoder
/// emits the fixed spellings `"unique_violation"` / `"fk_violation"` and the
/// decoder maps exactly those strings back to
/// `UniqueViolation` / `FkViolation`, alongside the typed path and the
/// caller repo scope (re-stamped from the decode argument — the guest shape
/// carries no repo field).
#[test]
fn round_trip_unique_and_fk_codes() {
    let (interner, ids) = interner_with(&["owner_id", "parent_id"]);
    let mut v = Validation::accept();
    v.field_error(REPO, &path(&[ids[0]]), WireFaultCode::UniqueViolation);
    v.field_error(REPO, &path(&[ids[1]]), WireFaultCode::FkViolation);
    assert_eq!(v.errors[0].0.code, WireFaultCode::UniqueViolation);
    assert_eq!(v.errors[1].0.code, WireFaultCode::FkViolation);
    assert_round_trip(&v, &interner);
    // Explicit decoded-side assertions: typed codes AND typed path + repo.
    let spell = |id: FieldId| {
        interner
            .get_str(&shamir_types::core::interner::InternerKey::new(id.get()))
            .map(|s| s.to_string())
    };
    let encoded = validation_to_query_value(&v, REPO, &spell).unwrap();
    let decoded = decode_validation_result(&encoded, REPO, &resolver_of(&interner)).unwrap();
    assert_eq!(decoded.errors[0].0.code, WireFaultCode::UniqueViolation);
    assert_eq!(decoded.errors[1].0.code, WireFaultCode::FkViolation);
    assert_eq!(decoded.errors[0].0.repo, Some(REPO));
    assert_eq!(decoded.errors[1].0.repo, Some(REPO));
    assert_eq!(
        decoded.errors[0].0.path.as_ref().unwrap().segments(),
        &[ids[0]]
    );
    assert_eq!(
        decoded.errors[1].0.path.as_ref().unwrap().segments(),
        &[ids[1]]
    );
}

/// A decode that runs in the same request-scoped caller-repo context as the
/// encode resolves paths against the same dictionary and re-stamps that very
/// caller repo slot — the honest oracle for the codec pair. The decoder's
/// repo argument is the invocation's repo scope; cross-context relabeling is
/// not a supported scenario and is not asserted here.
#[test]
fn decode_re_stamps_same_request_scoped_caller_repo() {
    let (interner, ids) = interner_with(&["email"]);
    let mut v = Validation::accept();
    v.field_error(REPO, &path(&[ids[0]]), WireFaultCode::Validation);
    let spell = |id: FieldId| {
        interner
            .get_str(&shamir_types::core::interner::InternerKey::new(id.get()))
            .map(|s| s.to_string())
    };
    let encoded = validation_to_query_value(&v, REPO, &spell).unwrap();
    let decoded = decode_validation_result(&encoded, REPO, &resolver_of(&interner)).unwrap();
    assert_eq!(decoded.errors[0].0.repo, Some(REPO));
    assert_eq!(decoded.errors[0].0.path, v.errors[0].0.path);
}

/// A guest code string with no known spelling folds to the fixed Validation
/// code while its typed path and caller repo survive — no invented codes.
#[test]
fn unknown_guest_code_folds_to_validation() {
    let (interner, ids) = interner_with(&["zip"]);
    let resolve = resolver_of(&interner);
    let mut m = shamir_types::types::common::new_map();
    m.insert(
        "field".to_string(),
        QueryValue::List(vec![QueryValue::Str("zip".into())]),
    );
    m.insert("code".to_string(), QueryValue::Str("mystery_code".into()));
    let encoded = QueryValue::List(vec![QueryValue::Map(m)]);
    let decoded = decode_validation_result(&encoded, REPO, &resolve).unwrap();
    assert_eq!(decoded.errors.len(), 1);
    assert_eq!(decoded.errors[0].0.code, WireFaultCode::Validation);
    assert_eq!(decoded.errors[0].0.repo, Some(REPO));
    assert_eq!(
        decoded.errors[0].0.path.as_ref().unwrap().segments(),
        &[ids[0]]
    );
}

/// A field-bound fault whose repo scope differs from the caller repo fails
/// the encode with the typed `RepoMismatch` error: repo provenance is
/// verified, never silently misattributed.
#[test]
fn encode_rejects_fault_from_other_repo() {
    let (interner, ids) = interner_with(&["email"]);
    let mut v = Validation::accept();
    let other_repo = REPO + 1;
    v.field_error(other_repo, &path(&[ids[0]]), WireFaultCode::Validation);
    let spell = |id: FieldId| {
        interner
            .get_str(&shamir_types::core::interner::InternerKey::new(id.get()))
            .map(|s| s.to_string())
    };
    assert_eq!(
        validation_to_query_value(&v, REPO, &spell).unwrap_err(),
        ValidationEncodeError::RepoMismatch
    );
}

/// A pathless fault that still carries repo metadata is rejected: the guest
/// form cannot represent it and the encoder refuses to drop it silently.
#[test]
fn encode_rejects_pathless_fault_with_repo_metadata() {
    let (_interner, _ids) = interner_with(&[]);
    let mut v = Validation::accept();
    let mut fault = crate::validator::encode::record_fault(WireFaultCode::Internal);
    fault.repo = Some(REPO);
    v.field_fault_error(fault);
    let spell = |_id: FieldId| -> Option<String> { None };
    assert_eq!(
        validation_to_query_value(&v, REPO, &spell).unwrap_err(),
        ValidationEncodeError::PathlessFaultWithRepo
    );
}

/// Every known typed code round-trips through the guest spelling back to
/// its typed code — including the invocation-level codes such as
/// `UnknownFieldId`. (Segment ids here are dictionary-real; the code is
/// what is under test.)
#[test]
fn known_codes_round_trip() {
    let (interner, ids) = interner_with(&["a", "b"]);
    let codes = [
        WireFaultCode::InvalidRequest,
        WireFaultCode::UnknownFieldId,
        WireFaultCode::DictionaryMismatch,
        WireFaultCode::AccessDenied,
        WireFaultCode::InternerQuotaExceeded,
        WireFaultCode::BadSlot,
        WireFaultCode::Validation,
        WireFaultCode::UniqueViolation,
        WireFaultCode::FkViolation,
        WireFaultCode::UnsupportedOperation,
        WireFaultCode::Internal,
        WireFaultCode::ConflictingBinding,
        WireFaultCode::MissingBinding,
    ];
    let mut v = Validation::accept();
    for code in codes {
        v.error(code);
    }
    // One field-bound fault, too: UnknownFieldId on a real path.
    v.field_error(
        REPO,
        &path(&[ids[0], ids[1]]),
        WireFaultCode::UnknownFieldId,
    );
    let spell = |id: FieldId| {
        interner
            .get_str(&shamir_types::core::interner::InternerKey::new(id.get()))
            .map(|s| s.to_string())
    };
    let encoded = validation_to_query_value(&v, REPO, &spell).unwrap();
    let decoded = decode_validation_result(&encoded, REPO, &resolver_of(&interner)).unwrap();
    assert_eq!(decoded.errors, v.errors);
    // Spot-check the record-level UnknownFieldId keeps its typed code.
    assert_eq!(decoded.errors[1].0.code, WireFaultCode::UnknownFieldId);
}

/// `AmbiguousOutput` requires op_trace + column metadata the guest map
/// shape cannot encode, so the full fault is rejected as unrepresentable.
#[test]
fn ambiguous_output_fault_is_unrepresentable() {
    let (_interner, _ids) = interner_with(&[]);
    let mut v = Validation::accept();
    v.error(WireFaultCode::AmbiguousOutput);
    let spell = |_id: FieldId| -> Option<String> { None };
    assert_eq!(
        validation_to_query_value(&v, REPO, &spell).unwrap_err(),
        ValidationEncodeError::UnrepresentableCode
    );
}

/// Any fault carrying contextual members the guest form cannot represent
/// (`op_trace`, `row_index`, `column`, `iteration_index`, `grammar_member`,
/// `numeric_limit`, nested `faults`) is rejected with the typed
/// `UnrepresentableMetadata` error — never silently dropped.
#[test]
fn unrepresentable_contextual_metadata_is_rejected() {
    let (interner, ids) = interner_with(&["email"]);
    let spell = |id: FieldId| {
        interner
            .get_str(&shamir_types::core::interner::InternerKey::new(id.get()))
            .map(|s| s.to_string())
    };
    let members: [&str; 7] = [
        "op_trace",
        "row_index",
        "column",
        "iteration_index",
        "grammar_member",
        "numeric_limit",
        "faults",
    ];
    for name in members {
        let mut v = Validation::accept();
        let mut fault = crate::validator::encode::field_fault(
            REPO,
            &path(&[ids[0]]),
            WireFaultCode::Validation,
        );
        match name {
            "op_trace" => fault.op_trace = Some(Vec::new()),
            "row_index" => fault.row_index = Some(0),
            "column" => fault.column = Some(shamir_query_types::read::OutputSlot(0)),
            "iteration_index" => fault.iteration_index = Some(0),
            "grammar_member" => fault.grammar_member = Some(0),
            "numeric_limit" => fault.numeric_limit = Some(0),
            "faults" => fault.faults = Some(Vec::new()),
            _ => unreachable!(),
        }
        v.field_fault_error(fault);
        assert_eq!(
            validation_to_query_value(&v, REPO, &spell).unwrap_err(),
            ValidationEncodeError::UnrepresentableMetadata,
            "member {name} must be rejected, not silently dropped"
        );
    }
}

/// A repo-less fault (Some-repo None) with a path also fails the encode —
/// a `WireFault` path without a repo scope is invalid.
#[test]
fn encode_rejects_repoless_path_fault() {
    let (interner, ids) = interner_with(&["email"]);
    let mut v = Validation::accept();
    let mut fault =
        crate::validator::encode::field_fault(REPO, &path(&[ids[0]]), WireFaultCode::Validation);
    fault.repo = None;
    v.field_fault_error(fault);
    let spell = |id: FieldId| {
        interner
            .get_str(&shamir_types::core::interner::InternerKey::new(id.get()))
            .map(|s| s.to_string())
    };
    assert_eq!(
        validation_to_query_value(&v, REPO, &spell).unwrap_err(),
        ValidationEncodeError::RepoMismatch
    );
}

/// Every wire fault code spells its canonical label and, except the
/// unrepresentable `AmbiguousOutput`, round-trips through the guest form.
#[test]
fn every_wire_fault_code_round_trips_canonically() {
    let (interner, _ids) = interner_with(&[]);
    let spell = |_id: FieldId| -> Option<String> { None };
    let resolve = resolver_of(&interner);
    for code in WireFaultCode::all() {
        assert_eq!(guest_code_spelling(code), code.label());
        if code == WireFaultCode::TableRenameInProgress {
            assert_eq!(guest_code_spelling(code), "table_rename_in_progress");
        }
        if code == WireFaultCode::AmbiguousOutput {
            let mut v = Validation::accept();
            v.error(code);
            assert_eq!(
                validation_to_query_value(&v, REPO, &spell).unwrap_err(),
                ValidationEncodeError::UnrepresentableCode
            );
            let mut item = shamir_types::types::common::new_map();
            item.insert(
                "code".to_string(),
                QueryValue::Str("ambiguous_output".into()),
            );
            let root = QueryValue::List(vec![QueryValue::Map(item)]);
            assert_eq!(
                decode_validation_result(&root, REPO, &resolve).unwrap_err(),
                ValidatorDecodeError::UnrepresentableFault
            );
        } else {
            let mut v = Validation::accept();
            v.error(code);
            assert_round_trip(&v, &interner);
            let encoded = validation_to_query_value(&v, REPO, &spell).unwrap();
            let decoded = decode_validation_result(&encoded, REPO, &resolve).unwrap();
            assert_eq!(decoded.errors[0].0.code, code);
        }
    }
}

/// A guest error item carrying the `"ambiguous_output"` code — a code the
/// host encoder refuses to emit (its required op/column metadata cannot
/// cross the guest map form) — must be rejected by the decoder with the
/// typed [`ValidatorDecodeError::UnrepresentableFault`], never decoded as
/// a generic `Validation` fault.
#[test]
fn ambiguous_output_guest_item_is_rejected_on_decode() {
    let (_interner, _ids) = interner_with(&[]);
    let mut item = shamir_types::types::common::new_map();
    item.insert(
        "code".to_string(),
        QueryValue::Str("ambiguous_output".into()),
    );
    item.insert("field".to_string(), QueryValue::Null);
    let root = QueryValue::List(vec![QueryValue::Map(item)]);
    let resolve = |_name: &str| None;
    assert_eq!(
        decode_validation_result(&root, REPO, &resolve).unwrap_err(),
        ValidatorDecodeError::UnrepresentableFault
    );
}
