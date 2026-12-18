//! Regression tests for [`NativeValidatorAdapter::call`]'s accept-path
//! round-trip skip (audit group 25, defect 4).
//!
//! `native_adapter.rs` used to run `validation_to_query_value` on EVERY
//! invocation, even when the closure accepted the record (no errors) — pure
//! waste, since `decode_validation_result` already treats `QueryValue::Null`
//! as "valid, no errors, stop=false". These tests lock down:
//! - the accept (no-error, no-stop) path now returns `QueryValue::Null`
//!   directly (proving the Map-encode round trip is genuinely skipped: a
//!   `Null` result could only come from the shortcut, never from
//!   `validation_to_query_value`, which always builds a `Map`);
//! - the reject path (errors present) is unchanged (still the `Map` form),
//!   with the dictionary speller bridging typed ids to the guest's named
//!   form;
//! - an accept-with-`stop` result (no errors, but `stop = true`) must NOT
//!   take the `Null` shortcut, since `Null` decodes to `stop = false` and
//!   would silently drop the stop request.

use std::sync::Arc;

use shamir_query_types::read::{FieldId, IdPath};
use shamir_query_types::wire::WireFaultCode;
use shamir_types::types::value::QueryValue;
use shamir_wasm_host::{FnBatch, FnCtx, Params, ShamirFunction};

use crate::validator::{decode_validation_result, NativeValidatorAdapter, Validation};

use super::super::support::{interner_with, path, resolver_of};

const REPO: u64 = 1;

fn speller(
    interner: &std::sync::Arc<shamir_types::core::interner::Interner>,
) -> Arc<dyn Fn(FieldId) -> Option<String> + Send + Sync> {
    let interner = std::sync::Arc::clone(interner);
    Arc::new(move |id: FieldId| {
        interner
            .get_str(&shamir_types::core::interner::InternerKey::new(id.get()))
            .map(|s| s.to_string())
    })
}

fn call_params() -> Params {
    let mut params = Params::new();
    params.set("record", QueryValue::Null);
    params.set("old_record", QueryValue::Null);
    params
}

#[tokio::test]
async fn accept_path_skips_round_trip_and_returns_null() {
    let (_interner, _ids) = interner_with(&[]);
    let spell: Arc<dyn Fn(FieldId) -> Option<String> + Send + Sync> =
        Arc::new(|_id| Some(String::from("unused")));
    let adapter =
        NativeValidatorAdapter::new(|_record, _old, _ctx| Validation::accept(), REPO, spell);
    let ctx = FnCtx::new();
    let batch = FnBatch::new();

    let result = adapter
        .call(&ctx, &batch, &call_params())
        .await
        .expect("accept call should not error");

    // `validation_to_query_value` always produces a `Map` — getting `Null`
    // back is direct proof the encode step was skipped, not just that the
    // decoded outcome happens to be empty.
    assert_eq!(result, QueryValue::Null);

    // And decoding it still yields the correct (empty, non-stop) outcome —
    // the shortcut must be behaviourally identical to the old round trip.
    let outcome = decode_validation_result(&result, REPO, &|_| None).expect("Null decodes cleanly");
    assert!(outcome.errors.is_empty());
    assert!(!outcome.stop);
}

#[tokio::test]
async fn reject_path_still_encodes_full_map() {
    let (interner, ids) = interner_with(&["name"]);
    let interner = std::sync::Arc::new(interner);
    let id0 = ids[0];
    let adapter = NativeValidatorAdapter::new(
        move |_record, _old, _ctx| {
            let mut v = Validation::accept();
            v.field_error(REPO, &path(&[id0]), WireFaultCode::Validation);
            v
        },
        REPO,
        speller(&interner),
    );
    let ctx = FnCtx::new();
    let batch = FnBatch::new();

    let result = adapter
        .call(&ctx, &batch, &call_params())
        .await
        .expect("reject call should not error");

    // Errors present — must NOT take the Null shortcut.
    assert!(matches!(result, QueryValue::Map(_)));

    // Decode with the same dictionary: the guest's "name" spelling resolves
    // back to the typed id.
    let resolve = resolver_of(interner.as_ref());
    let outcome = decode_validation_result(&result, REPO, &resolve).expect("map decodes cleanly");
    assert_eq!(outcome.errors.len(), 1);
    let fault = &outcome.errors[0].0;
    assert_eq!(fault.repo, Some(REPO));
    assert_eq!(fault.path, Some(IdPath::new(vec![id0]).unwrap()));
    assert!(!outcome.stop);
}

#[tokio::test]
async fn accept_with_stop_is_not_shortcut_to_null() {
    // No errors, but `stop = true` — the Null shortcut would silently lose
    // the stop request (Null always decodes to stop=false), so this MUST
    // still go through the full Map encode.
    let (_interner, _ids) = interner_with(&[]);
    let spell: Arc<dyn Fn(FieldId) -> Option<String> + Send + Sync> =
        Arc::new(|_id| Some(String::from("unused")));
    let adapter = NativeValidatorAdapter::new(
        |_record, _old, _ctx| {
            let mut v = Validation::accept();
            v.stop();
            v
        },
        REPO,
        spell,
    );
    let ctx = FnCtx::new();
    let batch = FnBatch::new();

    let result = adapter
        .call(&ctx, &batch, &call_params())
        .await
        .expect("accept-with-stop call should not error");

    assert!(
        matches!(result, QueryValue::Map(_)),
        "accept-with-stop must not take the Null shortcut, got {result:?}"
    );

    let outcome = decode_validation_result(&result, REPO, &|_| None).expect("map decodes cleanly");
    assert!(outcome.errors.is_empty());
    assert!(outcome.stop);
}

/// A typed path whose segment is missing from the dictionary fails the
/// invocation rather than emitting an unresolvable guest name.
#[tokio::test]
async fn unspellable_segment_fails_the_call() {
    // A genuinely published FieldId from the fixture interner — the speller
    // below still refuses to spell it, so the encode failure path is tested
    // without inventing an id the dictionary never carried.
    let (_interner, ids) = interner_with(&["ghost"]);
    let published = ids[0];
    let spell: Arc<dyn Fn(FieldId) -> Option<String> + Send + Sync> = Arc::new(|_id: FieldId| None);
    let adapter = NativeValidatorAdapter::new(
        move |_record, _old, _ctx| {
            let mut v = Validation::accept();
            v.field_error(REPO, &path(&[published]), WireFaultCode::Validation);
            v
        },
        REPO,
        spell,
    );
    let ctx = FnCtx::new();
    let batch = FnBatch::new();

    let result = adapter.call(&ctx, &batch, &call_params()).await;
    assert!(
        result.is_err(),
        "unspellable segment must fail, got {result:?}"
    );
}
