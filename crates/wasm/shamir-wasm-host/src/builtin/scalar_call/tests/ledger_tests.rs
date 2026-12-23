//! Every registry name is classified, and both independent signature tables
//! agree with each other and with the registry.

use std::collections::BTreeSet;

use shamir_lang::sem::{ScalarStatus, ScalarType, SCALAR_LEDGER, SCALAR_SIGNATURES};
use shamir_types::types::value::QueryValue;

use crate::builtin::builtin_scalars;
use crate::builtin::scalar_call::{prepare_scalar, ScalarKind, ALLOWED_SCALARS};

fn language_type(kind: ScalarKind) -> ScalarType {
    match kind {
        ScalarKind::Str => ScalarType::String,
        ScalarKind::Int => ScalarType::I64,
        ScalarKind::Bool => ScalarType::Bool,
        ScalarKind::StrList => ScalarType::StringList,
        ScalarKind::Float => ScalarType::F64,
        ScalarKind::Num => ScalarType::Number,
    }
}

fn sample(kind: ScalarType) -> QueryValue {
    match kind {
        ScalarType::String => QueryValue::Str("a".to_string()),
        ScalarType::I64 | ScalarType::Number => QueryValue::Int(2),
        ScalarType::F64 => QueryValue::F64(2.5),
        ScalarType::Bool => QueryValue::Bool(true),
        ScalarType::StringList => QueryValue::List(vec![QueryValue::Str("a".to_string())]),
    }
}

/// A value the function must refuse in place of `kind`.
fn wrong_sample(kind: ScalarType) -> QueryValue {
    match kind {
        ScalarType::String | ScalarType::StringList => QueryValue::Int(1),
        ScalarType::I64 | ScalarType::F64 | ScalarType::Number | ScalarType::Bool => {
            QueryValue::Str("x".to_string())
        }
    }
}

fn has_kind(value: &QueryValue, kind: ScalarType) -> bool {
    if let (ScalarType::StringList, QueryValue::List(items)) = (kind, value) {
        return items.iter().all(|item| matches!(item, QueryValue::Str(_)));
    }
    matches!(
        (kind, value),
        (ScalarType::String, QueryValue::Str(_))
            | (ScalarType::I64, QueryValue::Int(_))
            | (ScalarType::Bool, QueryValue::Bool(_))
            | (ScalarType::F64, QueryValue::F64(_))
            // `sample` hands every `Number` an integer
            | (ScalarType::Number, QueryValue::Int(_))
    )
}

/// Builtins whose optional registry argument the language does not take: the
/// result of the longer form is not one of its types.
const NARROWED: [&str; 1] = ["math/round"];

/// The answer of the host to these arguments, decoded.
fn dispatched(name: &str, args: Vec<QueryValue>) -> Result<QueryValue, String> {
    let bytes = QueryValue::List(args).to_bytes().expect("arguments encode");
    let answer = prepare_scalar(name.as_bytes(), &bytes)
        .and_then(|call| call.run())
        .map_err(|error| error.to_string())?;
    Ok(QueryValue::from_bytes(&answer).expect("answer decodes"))
}

#[test]
fn every_registry_name_is_classified() {
    let mut listed: BTreeSet<String> = SCALAR_SIGNATURES
        .iter()
        .map(|entry| entry.name.to_string())
        .collect();
    for group in SCALAR_LEDGER {
        for name in group.names {
            listed.insert(format!("{}/{name}", group.folder));
        }
    }
    let registered: BTreeSet<String> = builtin_scalars()
        .names()
        .into_iter()
        .map(str::to_string)
        .collect();
    let unclassified: Vec<_> = registered.difference(&listed).collect();
    assert!(
        unclassified.is_empty(),
        "classify these registry functions as enabled, staged or excluded: {unclassified:?}"
    );
    let stale: Vec<_> = listed.difference(&registered).collect();
    assert!(stale.is_empty(), "listed but not registered: {stale:?}");
}

#[test]
fn enabled_entries_match_registry_arity_and_purity() {
    for signature in SCALAR_SIGNATURES {
        let entry = builtin_scalars()
            .get(signature.name)
            .unwrap_or_else(|| panic!("{} is not registered", signature.name));
        assert!(entry.pure && entry.deterministic, "{}", signature.name);
        assert_eq!(entry.min_args, signature.params.len(), "{}", signature.name);
        let max_args = (!signature.variadic).then_some(signature.params.len());
        if NARROWED.contains(&signature.name) {
            assert!(entry.max_args > max_args, "{}", signature.name);
        } else {
            assert_eq!(entry.max_args, max_args, "{}", signature.name);
        }
    }
}

#[test]
fn impure_or_nondeterministic_functions_are_excluded() {
    for name in builtin_scalars().names() {
        let entry = builtin_scalars().get(name).expect("listed name");
        if entry.pure && entry.deterministic {
            continue;
        }
        let excluded = SCALAR_LEDGER.iter().any(|group| {
            group.status == ScalarStatus::Excluded
                && name.split_once('/').is_some_and(|(folder, plain)| {
                    folder == group.folder && group.names.contains(&plain)
                })
        });
        assert!(excluded, "{name} is impure and must be excluded");
    }
}

#[test]
fn host_allowlist_equals_the_compiler_table() {
    let host: Vec<(&str, Vec<ScalarType>, ScalarType, bool)> = ALLOWED_SCALARS
        .iter()
        .map(|entry| {
            let params = entry.params.iter().copied().map(language_type).collect();
            let result = language_type(entry.result);
            (entry.name, params, result, entry.variadic)
        })
        .collect();
    let compiler: Vec<(&str, Vec<ScalarType>, ScalarType, bool)> = SCALAR_SIGNATURES
        .iter()
        .map(|entry| {
            let params = entry.params.to_vec();
            (entry.name, params, entry.result, entry.variadic)
        })
        .collect();
    assert_eq!(host, compiler);
}

#[test]
fn registry_behaviour_matches_the_declared_types() {
    for signature in SCALAR_SIGNATURES {
        let good: Vec<QueryValue> = signature.params.iter().copied().map(sample).collect();
        // the host's form of the registry result: a decimal becomes an integer
        // or a float
        let value = dispatched(signature.name, good.clone())
            .unwrap_or_else(|error| panic!("{}: {error}", signature.name));
        assert!(
            has_kind(&value, signature.result),
            "{}: {value:?}",
            signature.name
        );
        for (position, &kind) in signature.params.iter().enumerate() {
            let mut bad = good.clone();
            bad[position] = wrong_sample(kind);
            assert!(
                dispatched(signature.name, bad.clone()).is_err(),
                "the host accepts a wrong argument {position} of {}",
                signature.name
            );
            // `compare` orders any two values, so only the host refuses a
            // wrong argument of a `Number` parameter
            if kind != ScalarType::Number {
                assert!(
                    builtin_scalars().call(signature.name, &bad).is_err(),
                    "{} accepts a wrong argument {position}",
                    signature.name
                );
            }
        }
    }
}

/// Every registry category, with whether any of its names is exposed, staged
/// or excluded: a new category, or a changed disposition, must be decided here.
#[test]
fn every_category_is_exposed_staged_or_excluded() {
    let expected: [(&str, [bool; 3]); 13] = [
        ("arrays", [false, true, false]),
        ("cast", [false, true, false]),
        ("crypto", [false, false, true]),
        ("datetime", [false, true, true]),
        ("encode", [false, true, false]),
        ("gen", [false, false, true]),
        ("math", [true, true, false]),
        ("null", [false, true, false]),
        ("object", [false, true, false]),
        ("strings", [true, false, true]),
        ("text", [false, true, true]),
        ("validate", [true, true, true]),
        ("value_nav", [false, false, true]),
    ];
    let registered: BTreeSet<&str> = builtin_scalars()
        .names()
        .into_iter()
        .filter_map(|name| name.split_once('/').map(|(folder, _)| folder))
        .collect();
    let decided: Vec<&str> = expected.iter().map(|(folder, _)| *folder).collect();
    assert_eq!(registered.into_iter().collect::<Vec<_>>(), decided);
    for (folder, disposition) in expected {
        let exposed = SCALAR_SIGNATURES
            .iter()
            .any(|entry| entry.name.split_once('/').is_some_and(|(f, _)| f == folder));
        let listed = |status: ScalarStatus| {
            SCALAR_LEDGER.iter().any(|group| {
                group.folder == folder && group.status == status && !group.names.is_empty()
            })
        };
        let observed = [
            exposed,
            listed(ScalarStatus::Staged),
            listed(ScalarStatus::Excluded),
        ];
        assert_eq!(observed, disposition, "{folder}");
    }
}
