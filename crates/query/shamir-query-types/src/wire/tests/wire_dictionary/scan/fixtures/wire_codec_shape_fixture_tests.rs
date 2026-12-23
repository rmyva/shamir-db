//! The `WireCodec` enum shape: numeric only. The retired named-form attributes
//! fail closed in the converted-type detector and in CHECK 1.

use super::wire_dictionary_scan_fixture_tests::{
    check_fixture_enum_impl_kind, fixture_snap_variant,
};
use crate::wire::tests::wire_dictionary::ledger::wire_dictionary_ledger::converted_types_from_source;
use crate::wire::tests::wire_dictionary::scan::wire_dictionary_scan_tests::{
    SnapAttr, SnapVariant,
};
use crate::wire::tests::wire_dictionary::scan::wire_dictionary_scan_typegraph::{
    source_impl_kind_from_source, SourceImplKind,
};

const FIXTURE: &str = "FixtureWireCodecDerived";

fn attr(name: &str, value: Option<&str>) -> SnapAttr {
    SnapAttr {
        name: name.to_string(),
        value: value.map(str::to_string),
    }
}

/// The snapshot entry of an enum converted under the internally tagged named form.
fn retired_snapshot_serde() -> Vec<SnapAttr> {
    vec![
        attr("remote", Some("Self")),
        attr("tag", Some("op")),
        attr("rename_all", Some("snake_case")),
        attr("deny_unknown_fields", None),
    ]
}

fn retired_snapshot_variants() -> Vec<SnapVariant> {
    [("First", "first"), ("Second", "second")]
        .into_iter()
        .map(|(name, wire)| {
            let mut variant = fixture_snap_variant(name, "unit", vec![]);
            variant.wire = wire.to_string();
            variant
        })
        .collect()
}

fn check(source: &str) -> Vec<String> {
    check_fixture_enum_impl_kind(
        FIXTURE,
        source,
        "derived",
        retired_snapshot_serde(),
        retired_snapshot_variants(),
    )
}

#[test]
fn wire_codec_alone_is_converted_and_pins_declaration_order() {
    for source in [
        "#[derive(WireCodec)] enum Synthetic { First, Second }",
        r#"#[cfg_attr(feature = "x", derive(WireCodec))]
            #[serde(deny_unknown_fields)]
            enum Synthetic { First, Second }"#,
    ] {
        assert!(converted_types_from_source(source, "Synthetic").expect("parse"));
        let kind = source_impl_kind_from_source(source, "Synthetic").expect("classify");
        assert_eq!(kind, SourceImplKind::WireCodecDerived);
        assert!(kind.pins_declaration_order());
    }
}

#[test]
fn wire_codec_with_a_retired_named_attribute_is_not_converted() {
    for (attribute, key) in [
        (r#"#[serde(remote = "Self")]"#, "serde remote"),
        (r#"#[serde(tag = "op")]"#, "serde tag"),
        (r#"#[serde(content = "payload")]"#, "serde content"),
        ("#[serde(untagged)]", "serde untagged"),
        (r#"#[serde(rename_all = "snake_case")]"#, "serde rename_all"),
        (
            r#"#[cfg_attr(feature = "x", serde(tag = "op"))]"#,
            "serde tag",
        ),
        (
            r#"#[wire_codec(named_with = "opaque::path")]"#,
            "wire_codec(named_with)",
        ),
        (
            r#"#[cfg_attr(feature = "x", wire_codec(named_with = "opaque::path"))]"#,
            "wire_codec(named_with)",
        ),
    ] {
        let source = format!("#[derive(WireCodec)] {attribute} enum Synthetic {{ First }}");
        let error = converted_types_from_source(&source, "Synthetic")
            .expect_err("a retired named-form attribute must fail closed");
        assert!(
            error.contains("Synthetic") && error.contains(key),
            "{source}: {error}"
        );
    }
}

#[test]
fn retired_attributes_without_the_derive_are_incomplete_conversions() {
    for (attribute, key) in [
        (r#"#[serde(remote = "Self")]"#, "serde remote Self"),
        (
            r#"#[wire_codec(named_with = "opaque::path")]"#,
            "wire_codec(named_with)",
        ),
    ] {
        let source = format!("{attribute} enum Synthetic {{ First }}");
        let error = converted_types_from_source(&source, "Synthetic")
            .expect_err("a retired attribute without WireCodec is incomplete");
        assert!(
            error.contains("WireCodec derive") && error.contains(key),
            "{source}: {error}"
        );
    }
    // Container attributes of a plain serde enum are not conversion evidence.
    assert!(!converted_types_from_source(
        r#"#[serde(tag = "op", rename_all = "snake_case")] enum Synthetic { First }"#,
        "Synthetic"
    )
    .expect("parse"));
}

#[test]
fn check_one_restores_the_retired_layout_and_keeps_every_other_pin() {
    let kept = "#[derive(WireCodec)] #[serde(deny_unknown_fields)] \
        pub enum FixtureWireCodecDerived { First, Second }";
    let mismatches = check(kept);
    assert!(mismatches.is_empty(), "{mismatches:?}");

    let dropped = "#[derive(WireCodec)] pub enum FixtureWireCodecDerived { First, Second }";
    let mismatches = check(dropped);
    assert!(
        mismatches
            .iter()
            .any(|m| m.contains("container serde attributes") && m.contains("deny_unknown_fields")),
        "{mismatches:?}"
    );

    let retired = "#[derive(WireCodec)] #[serde(tag = \"op\", deny_unknown_fields)] \
        pub enum FixtureWireCodecDerived { First, Second }";
    let mismatches = check(retired);
    assert!(
        mismatches
            .iter()
            .any(|m| m.contains("retired serde container attributes") && m.contains("tag")),
        "{mismatches:?}"
    );

    let renamed = "#[derive(WireCodec)] #[serde(deny_unknown_fields)] \
        pub enum FixtureWireCodecDerived { First, Third }";
    let mismatches = check(renamed);
    assert!(
        mismatches.iter().any(|m| m.contains("variant #1")),
        "{mismatches:?}"
    );
}
