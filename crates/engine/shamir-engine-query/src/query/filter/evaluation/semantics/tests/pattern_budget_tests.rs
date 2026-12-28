use shamir_query_types::read::{FieldId, FieldTarget, IdPath};

use crate::query::filter::evaluation::planning::compile::try_compile_filter;
use crate::query::filter::evaluation::semantics::pattern_guard::{
    pattern_builds, reset_pattern_builds,
};
use crate::query::filter::{check_filter_patterns, Filter, PatternBudget, MAX_FILTER_PATTERNS};
use shamir_types::core::interner::Interner;

fn id(interner: &Interner) -> FieldTarget {
    FieldTarget::Source(
        // Public construction (no private helper): ids start at 1, so every
        // test interner id is a valid nonzero `FieldId`.
        IdPath::new(
            [interner.touch_ind("name").unwrap().into_key().id()]
                .into_iter()
                .map(|id| FieldId::new(id).expect("test interner ids are nonzero"))
                .collect(),
        )
        .expect("test paths are nonempty"),
    )
}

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

/// #2727 regression: inside a `PatternBudget::scope` the programs a
/// successful admission built are reused by the compile stage, so
/// recompiling the validated filter costs zero regex-builder invocations.
#[tokio::test]
async fn admitted_programs_are_reused_within_the_scope() {
    let interner = Interner::new();
    let filter = Filter::And {
        filters: vec![
            Filter::Regex {
                field: id(&interner),
                pattern: "a+b+".into(),
            },
            Filter::Like {
                field: id(&interner),
                pattern: "x%y".into(),
            },
            Filter::ILike {
                field: id(&interner),
                pattern: "x%y".into(),
            },
        ],
    };
    PatternBudget::scope(async {
        assert!(check_filter_patterns(&filter).is_ok());
        reset_pattern_builds();
        // The compile stage rebuilds the validated filter: each leaf is a
        // cache hit for the program admission published.
        assert!(try_compile_filter(&filter, &interner).is_ok());
        assert_eq!(pattern_builds(), 0);
    })
    .await;
}
