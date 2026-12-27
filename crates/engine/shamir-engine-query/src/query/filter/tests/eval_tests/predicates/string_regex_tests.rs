use crate::query::filter::eval::compile_filter;
use crate::query::filter::eval_context::FilterContext;
use crate::query::filter::Filter;
use shamir_types::core::interner::Interner;

use crate::query::filter::compile::{
    compile_filter_with_context, try_compile_filter, try_compile_filter_with_context,
};
use crate::query::filter::tests::eval_tests::shared::helpers::{
    empty_refs, id_path, make_alice_record, make_email_record,
};
use crate::query::filter::FilterNode;
use shamir_query_types::read::FieldTarget;

// ============================================================================
// Like / ILike
// ============================================================================

#[test]
fn test_like_prefix_match() {
    let interner = Interner::new();
    let record = make_alice_record(&interner);
    let refs = empty_refs();
    let ctx = FilterContext::new(&interner, &refs);

    let filter = Filter::Like {
        field: FieldTarget::Source(id_path(&interner, &["name"])),
        pattern: "Ali%".to_string(),
    };
    let cb = compile_filter(&filter, &interner);
    assert!(cb.matches(&record, &ctx)); // "Alice" matches "Ali%"
}

#[test]
fn test_like_suffix_match() {
    let interner = Interner::new();
    let record = make_alice_record(&interner);
    let refs = empty_refs();
    let ctx = FilterContext::new(&interner, &refs);

    let filter = Filter::Like {
        field: FieldTarget::Source(id_path(&interner, &["name"])),
        pattern: "%ice".to_string(),
    };
    let cb = compile_filter(&filter, &interner);
    assert!(cb.matches(&record, &ctx)); // "Alice" matches "%ice"
}

#[test]
fn test_like_no_match() {
    let interner = Interner::new();
    let record = make_alice_record(&interner);
    let refs = empty_refs();
    let ctx = FilterContext::new(&interner, &refs);

    let filter = Filter::Like {
        field: FieldTarget::Source(id_path(&interner, &["name"])),
        pattern: "Bob%".to_string(),
    };
    let cb = compile_filter(&filter, &interner);
    assert!(!cb.matches(&record, &ctx));
}

#[test]
fn test_like_underscore_single_char() {
    let interner = Interner::new();
    let record = make_alice_record(&interner);
    let refs = empty_refs();
    let ctx = FilterContext::new(&interner, &refs);

    let filter = Filter::Like {
        field: FieldTarget::Source(id_path(&interner, &["name"])),
        pattern: "Alic_".to_string(),
    };
    let cb = compile_filter(&filter, &interner);
    assert!(cb.matches(&record, &ctx)); // "Alice" matches "Alic_"
}

#[test]
fn test_like_exact_match() {
    let interner = Interner::new();
    let record = make_alice_record(&interner);
    let refs = empty_refs();
    let ctx = FilterContext::new(&interner, &refs);

    let filter = Filter::Like {
        field: FieldTarget::Source(id_path(&interner, &["name"])),
        pattern: "Alice".to_string(),
    };
    let cb = compile_filter(&filter, &interner);
    assert!(cb.matches(&record, &ctx));
}

#[test]
fn test_like_case_sensitive() {
    let interner = Interner::new();
    let record = make_alice_record(&interner);
    let refs = empty_refs();
    let ctx = FilterContext::new(&interner, &refs);

    let filter = Filter::Like {
        field: FieldTarget::Source(id_path(&interner, &["name"])),
        pattern: "ali%".to_string(),
    };
    let cb = compile_filter(&filter, &interner);
    assert!(!cb.matches(&record, &ctx)); // case-sensitive: "Alice" doesn't match "ali%"
}

#[test]
fn test_ilike_case_insensitive() {
    let interner = Interner::new();
    let record = make_alice_record(&interner);
    let refs = empty_refs();
    let ctx = FilterContext::new(&interner, &refs);

    let filter = Filter::ILike {
        field: FieldTarget::Source(id_path(&interner, &["name"])),
        pattern: "ali%".to_string(),
    };
    let cb = compile_filter(&filter, &interner);
    assert!(cb.matches(&record, &ctx)); // case-insensitive: "Alice" matches "ali%"
}

#[test]
fn test_ilike_no_match() {
    let interner = Interner::new();
    let record = make_alice_record(&interner);
    let refs = empty_refs();
    let ctx = FilterContext::new(&interner, &refs);

    let filter = Filter::ILike {
        field: FieldTarget::Source(id_path(&interner, &["name"])),
        pattern: "bob%".to_string(),
    };
    let cb = compile_filter(&filter, &interner);
    assert!(!cb.matches(&record, &ctx));
}

// ============================================================================
// Regex
// ============================================================================

#[test]
fn test_regex_match() {
    let interner = Interner::new();
    let record = make_alice_record(&interner);
    let refs = empty_refs();
    let ctx = FilterContext::new(&interner, &refs);

    let filter = Filter::Regex {
        field: FieldTarget::Source(id_path(&interner, &["name"])),
        pattern: "^A[a-z]+e$".to_string(),
    };
    let cb = compile_filter(&filter, &interner);
    assert!(cb.matches(&record, &ctx)); // "Alice" matches "^A[a-z]+e$"
}

#[test]
fn test_regex_no_match() {
    let interner = Interner::new();
    let record = make_alice_record(&interner);
    let refs = empty_refs();
    let ctx = FilterContext::new(&interner, &refs);

    let filter = Filter::Regex {
        field: FieldTarget::Source(id_path(&interner, &["name"])),
        pattern: "^[0-9]+$".to_string(),
    };
    let cb = compile_filter(&filter, &interner);
    assert!(!cb.matches(&record, &ctx));
}

#[test]
fn test_regex_partial_match() {
    let interner = Interner::new();
    let record = make_alice_record(&interner);
    let refs = empty_refs();
    let ctx = FilterContext::new(&interner, &refs);

    // Without anchors, regex matches partially
    let filter = Filter::Regex {
        field: FieldTarget::Source(id_path(&interner, &["name"])),
        pattern: "lic".to_string(),
    };
    let cb = compile_filter(&filter, &interner);
    assert!(cb.matches(&record, &ctx)); // "Alice" contains "lic"
}

#[test]
fn test_regex_on_non_string_field() {
    let interner = Interner::new();
    let record = make_alice_record(&interner);
    let refs = empty_refs();
    let ctx = FilterContext::new(&interner, &refs);

    let filter = Filter::Regex {
        field: FieldTarget::Source(id_path(&interner, &["age"])),
        pattern: "\\d+".to_string(),
    };
    let cb = compile_filter(&filter, &interner);
    assert!(!cb.matches(&record, &ctx)); // age is Int, not Str
}

#[test]
fn rv_engine_2a18b647_try_compile_rejects_nested_invalid_and_oversized_regex() {
    let interner = Interner::new();
    interner.touch_ind("name").unwrap();
    let record = make_alice_record(&interner);
    let oversized_name = "a".repeat(crate::query::filter::MAX_FILTER_PATTERN_LENGTH + 1);
    let mut oversized_map = shamir_types::types::common::new_map();
    oversized_map.insert(
        interner.touch_ind("name").unwrap().into_key(),
        shamir_types::types::value::InnerValue::Str(oversized_name.clone()),
    );
    let oversized_record = shamir_types::types::value::InnerValue::Map(oversized_map);
    let refs = empty_refs();
    let ctx = FilterContext::new(&interner, &refs);

    let invalid = Filter::Not {
        filter: Box::new(Filter::Regex {
            field: FieldTarget::Source(id_path(&interner, &["name"])),
            pattern: "(unbalanced".to_string(),
        }),
    };
    assert!(try_compile_filter(&invalid, &interner).is_err());
    assert!(!compile_filter(&invalid, &interner).matches(&record, &ctx));

    let oversized = Filter::Regex {
        field: FieldTarget::Source(id_path(&interner, &["name"])),
        pattern: oversized_name,
    };
    assert!(try_compile_filter(&oversized, &interner).is_err());
    assert!(!compile_filter(&oversized, &interner).matches(&oversized_record, &ctx));
}

#[test]
fn unknown_field_patterns_are_validated_before_folding() {
    let interner = Interner::new();
    let record = make_alice_record(&interner);
    let refs = empty_refs();
    let ctx = FilterContext::new(&interner, &refs)
        .with_overlay_ids_snapshot(Some(std::sync::Arc::new(shamir_collections::new_fx_map())));
    let oversized = "a".repeat(crate::query::filter::MAX_FILTER_PATTERN_LENGTH + 1);
    // LIKE treats regex metacharacters as literals, so its rejection case is the cap.
    let patterns = [
        (0, "("),
        (0, oversized.as_str()),
        (1, oversized.as_str()),
        (2, oversized.as_str()),
    ];
    for (kind, pattern) in patterns {
        for field in ["missing", "name"] {
            let field_target = FieldTarget::Source(id_path(&interner, &[field]));
            let pattern = pattern.to_string();
            let leaf = match kind {
                0 => Filter::Regex {
                    field: field_target,
                    pattern,
                },
                1 => Filter::Like {
                    field: field_target,
                    pattern,
                },
                _ => Filter::ILike {
                    field: field_target,
                    pattern,
                },
            };
            let wrappers = [
                leaf.clone(),
                Filter::Not {
                    filter: Box::new(leaf.clone()),
                },
                Filter::And {
                    filters: vec![
                        Filter::IsNull {
                            field: FieldTarget::Source(id_path(&interner, &["missing"])),
                        },
                        leaf.clone(),
                    ],
                },
                Filter::Or {
                    filters: vec![
                        Filter::IsNull {
                            field: FieldTarget::Source(id_path(&interner, &["missing"])),
                        },
                        leaf,
                    ],
                },
            ];
            for filter in wrappers {
                let direct_error = try_compile_filter(&filter, &interner).err();
                let overlay_error = try_compile_filter_with_context(&filter, &ctx).err();
                assert!(direct_error.is_some(), "expected rejection for {filter:?}");
                assert_eq!(direct_error, overlay_error);
                assert!(!compile_filter(&filter, &interner).matches(&record, &ctx));
                assert!(!compile_filter_with_context(&filter, &ctx).matches(&record, &ctx));
            }
        }
    }
}

#[test]
fn unknown_field_id_compiles_directly_and_matches_nothing() {
    // Numeric successor of "valid unknown field patterns fold to false":
    // field ids are direct, so compilation never folds on an unknown id —
    // the pattern compiles and simply matches nothing against a record that
    // lacks the field (absent-field semantics, unchanged).
    let interner = Interner::new();
    let refs = empty_refs();
    let record = make_email_record(&interner, "a@b.c");
    let ctx = FilterContext::new(&interner, &refs);
    // Field id u64::MAX is not present in the test record (and has no
    // registered spelling — irrelevant, ids are direct).
    let field =
        shamir_query_types::read::IdPath::new(vec![shamir_query_types::read::FieldId::new(
            u64::MAX,
        )
        .unwrap()])
        .unwrap();
    for filter in [
        Filter::Regex {
            field: FieldTarget::Source(field.clone()),
            pattern: "abc".into(),
        },
        Filter::Like {
            field: FieldTarget::Source(field.clone()),
            pattern: "abc%".into(),
        },
        Filter::ILike {
            field: FieldTarget::Source(field.clone()),
            pattern: "abc%".into(),
        },
    ] {
        assert!(matches!(
            try_compile_filter(&filter, &interner),
            Ok(FilterNode::Regex { .. } | FilterNode::Like { .. })
        ));
        assert!(
            !compile_filter(&filter, &interner).matches(&record, &ctx),
            "absent field must not match for {filter:?}"
        );
    }
}

// Red before: `%` and `_` stopped at a line break.
#[test]
fn like_wildcards_match_a_line_break_and_regex_does_not() {
    let interner = Interner::new();
    let record = make_email_record(&interner, "line1\nfoo bar");
    let refs = empty_refs();
    let ctx = FilterContext::new(&interner, &refs);
    let field = || FieldTarget::Source(id_path(&interner, &["email"]));

    for pattern in ["%foo%", "line1%", "line1_foo bar"] {
        let like = Filter::Like {
            field: field(),
            pattern: pattern.to_string(),
        };
        assert!(
            compile_filter(&like, &interner).matches(&record, &ctx),
            "like {pattern:?}"
        );
        let ilike = Filter::ILike {
            field: field(),
            pattern: pattern.to_uppercase(),
        };
        assert!(
            compile_filter(&ilike, &interner).matches(&record, &ctx),
            "ilike {pattern:?}"
        );
    }
    let regex = Filter::Regex {
        field: field(),
        pattern: "line1.foo".to_string(),
    };
    assert!(!compile_filter(&regex, &interner).matches(&record, &ctx));
}
