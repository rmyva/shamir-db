use crate::query::filter::eval::compile_filter;
use crate::query::filter::eval_context::FilterContext;
use crate::query::filter::{Filter, FilterValue};
use shamir_types::core::interner::Interner;

use shamir_query_types::read::FieldTarget;

use crate::query::filter::tests::eval_tests::shared::helpers::{
    empty_refs, id_path, make_alice_record, make_nested_record,
};
#[test]
fn test_and_both_true() {
    let interner = Interner::new();
    let record = make_alice_record(&interner);
    let refs = empty_refs();
    let ctx = FilterContext::new(&interner, &refs);

    let filter = Filter::And {
        filters: vec![
            Filter::Eq {
                field: FieldTarget::Source(id_path(&interner, &["status"])),
                value: FilterValue::String("active".to_string()),
            },
            Filter::Gt {
                field: FieldTarget::Source(id_path(&interner, &["age"])),
                value: FilterValue::Int(25),
            },
        ],
    };
    let cb = compile_filter(&filter, &interner);
    assert!(cb.matches(&record, &ctx));
}

#[test]
fn test_and_one_false() {
    let interner = Interner::new();
    let record = make_alice_record(&interner);
    let refs = empty_refs();
    let ctx = FilterContext::new(&interner, &refs);

    let filter = Filter::And {
        filters: vec![
            Filter::Eq {
                field: FieldTarget::Source(id_path(&interner, &["status"])),
                value: FilterValue::String("deleted".to_string()),
            },
            Filter::Gt {
                field: FieldTarget::Source(id_path(&interner, &["age"])),
                value: FilterValue::Int(25),
            },
        ],
    };
    let cb = compile_filter(&filter, &interner);
    assert!(!cb.matches(&record, &ctx));
}

#[test]
fn test_or_one_true() {
    let interner = Interner::new();
    let record = make_alice_record(&interner);
    let refs = empty_refs();
    let ctx = FilterContext::new(&interner, &refs);

    let filter = Filter::Or {
        filters: vec![
            Filter::Eq {
                field: FieldTarget::Source(id_path(&interner, &["status"])),
                value: FilterValue::String("deleted".to_string()),
            },
            Filter::Gt {
                field: FieldTarget::Source(id_path(&interner, &["age"])),
                value: FilterValue::Int(25),
            },
        ],
    };
    let cb = compile_filter(&filter, &interner);
    assert!(cb.matches(&record, &ctx));
}

#[test]
fn test_or_both_false() {
    let interner = Interner::new();
    let record = make_alice_record(&interner);
    let refs = empty_refs();
    let ctx = FilterContext::new(&interner, &refs);

    let filter = Filter::Or {
        filters: vec![
            Filter::Eq {
                field: FieldTarget::Source(id_path(&interner, &["status"])),
                value: FilterValue::String("deleted".to_string()),
            },
            Filter::Lt {
                field: FieldTarget::Source(id_path(&interner, &["age"])),
                value: FilterValue::Int(25),
            },
        ],
    };
    let cb = compile_filter(&filter, &interner);
    assert!(!cb.matches(&record, &ctx));
}

#[test]
fn test_not_inverts() {
    let interner = Interner::new();
    let record = make_alice_record(&interner);
    let refs = empty_refs();
    let ctx = FilterContext::new(&interner, &refs);

    let filter = Filter::Not {
        filter: Box::new(Filter::Eq {
            field: FieldTarget::Source(id_path(&interner, &["status"])),
            value: FilterValue::String("deleted".to_string()),
        }),
    };
    let cb = compile_filter(&filter, &interner);
    assert!(cb.matches(&record, &ctx)); // NOT (active == deleted) => true
}

#[test]
fn test_complex_nested_filter() {
    let interner = Interner::new();
    let record = make_alice_record(&interner);
    let refs = empty_refs();
    let ctx = FilterContext::new(&interner, &refs);

    // (status == "active" AND age > 25) OR (status == "vip")
    let filter = Filter::Or {
        filters: vec![
            Filter::And {
                filters: vec![
                    Filter::Eq {
                        field: FieldTarget::Source(id_path(&interner, &["status"])),
                        value: FilterValue::String("active".to_string()),
                    },
                    Filter::Gt {
                        field: FieldTarget::Source(id_path(&interner, &["age"])),
                        value: FilterValue::Int(25),
                    },
                ],
            },
            Filter::Eq {
                field: FieldTarget::Source(id_path(&interner, &["status"])),
                value: FilterValue::String("vip".to_string()),
            },
        ],
    };
    let cb = compile_filter(&filter, &interner);
    assert!(cb.matches(&record, &ctx));
}

#[test]
fn test_nested_field_path_in_filter() {
    let interner = Interner::new();
    let record = make_nested_record(&interner);
    let refs = empty_refs();
    let ctx = FilterContext::new(&interner, &refs);

    let filter = Filter::Eq {
        field: FieldTarget::Source(id_path(&interner, &["user", "name"])),
        value: FilterValue::String("Bob".to_string()),
    };
    let cb = compile_filter(&filter, &interner);
    assert!(cb.matches(&record, &ctx));
}

#[test]
fn test_nested_field_path_gt() {
    let interner = Interner::new();
    let record = make_nested_record(&interner);
    let refs = empty_refs();
    let ctx = FilterContext::new(&interner, &refs);

    let filter = Filter::Gt {
        field: FieldTarget::Source(id_path(&interner, &["user", "score"])),
        value: FilterValue::Int(80),
    };
    let cb = compile_filter(&filter, &interner);
    assert!(cb.matches(&record, &ctx)); // 85 > 80
}
