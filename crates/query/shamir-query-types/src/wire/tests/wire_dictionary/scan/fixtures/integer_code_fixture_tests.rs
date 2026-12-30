//! An enum with an integer `into` travels as its discriminants: the
//! dictionary has them as ids where they are not the positions of the variants.

use super::wire_dictionary_scan_fixture_tests::{
    check_fixture_enum_impl_kind, fixture_snap_variant,
};
use crate::wire::tests::wire_dictionary::scan::wire_dictionary_scan_tests::SnapAttr;

fn check(variants: &str, ids: [Option<u64>; 2]) -> Vec<String> {
    let source = format!(
        "#[derive(serde::Serialize, serde::Deserialize)] #[serde(into = \"u64\")] \
         pub enum FixturePlainDerived {{ {variants} }}"
    );
    let described = ["First", "Second"].into_iter().zip(ids).map(|(name, id)| {
        let mut variant = fixture_snap_variant(name, "unit", vec![]);
        variant.id = id;
        variant
    });
    let into = SnapAttr {
        name: "into".to_owned(),
        value: Some("u64".to_owned()),
    };
    check_fixture_enum_impl_kind(
        "FixturePlainDerived",
        &source,
        "derived",
        vec![into],
        described.collect(),
    )
}

#[test]
fn codes_that_do_not_count_from_zero_are_ids() {
    for variants in ["First = 1, Second = 2", "First = 1, Second"] {
        assert_eq!(check(variants, [Some(1), Some(2)]), Vec::<String>::new());
        for wrong in [[None, None], [Some(2), Some(1)]] {
            let found = check(variants, wrong);
            assert!(
                found.iter().any(|m| m.contains("variant #0 (`First`) id")),
                "{variants} as {wrong:?}: {found:?}"
            );
        }
    }
}

#[test]
fn codes_that_count_from_zero_are_the_positions() {
    for variants in ["First, Second", "First = 0, Second = 1"] {
        assert_eq!(check(variants, [None, None]), Vec::<String>::new());
        assert!(!check(variants, [Some(1), Some(2)]).is_empty());
    }
}
