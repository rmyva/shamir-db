use shamir_query_types::read::FieldTarget;

use crate::query::filter::{check_filter_patterns, Filter, MAX_FILTER_PATTERNS};

fn any_of(patterns: impl Iterator<Item = String>) -> Filter {
    Filter::Or {
        filters: patterns
            .map(|pattern| Filter::Regex {
                // The checker reads patterns only.
                field: FieldTarget::RecordIdentity,
                pattern,
            })
            .collect(),
    }
}

#[test]
fn too_many_different_patterns_are_refused() {
    let at_cap = any_of((0..MAX_FILTER_PATTERNS).map(|i| format!("a{i}")));
    assert!(check_filter_patterns(&at_cap).is_ok());
    let over = any_of((0..=MAX_FILTER_PATTERNS).map(|i| format!("a{i}")));
    assert!(check_filter_patterns(&over).is_err());
}

#[test]
fn equal_patterns_count_once() {
    let repeated = any_of((0..MAX_FILTER_PATTERNS * 4).map(|_| "a+".to_string()));
    assert!(check_filter_patterns(&repeated).is_ok());
}

#[test]
fn the_sum_of_pattern_sizes_is_bounded() {
    let long = any_of((0..3).map(|i| format!("{i}{}", "a".repeat(50 * 1024))));
    assert!(check_filter_patterns(&long).is_err());
}
