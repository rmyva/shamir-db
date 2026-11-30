use crate::wire::tests::wire_dictionary::ledger::wire_dictionary_ledger::converted_types_from_source;
use crate::wire::tests::wire_dictionary::scan::wire_dictionary_scan_typegraph::{
    source_impl_kind_from_source, SourceImplKind,
};

#[test]
fn wire_codec_named_with_and_cfg_attr_are_converted() {
    let named_with = r#"#[derive(WireCodec)]
        #[wire_codec(named_with = "opaque::module::path")]
        enum Synthetic { First, Second }"#;
    assert!(converted_types_from_source(named_with, "Synthetic")
        .expect("named_with string value is parsed without resolving its module path"));

    let cfg_attr = r#"#[derive(WireCodec)]
        #[cfg_attr(feature = "outer", cfg_attr(feature = "named", wire_codec(named_with = "not::resolved")))]
        enum Synthetic { First, Second }"#;
    assert!(converted_types_from_source(cfg_attr, "Synthetic")
        .expect("cfg_attr named_with is detected from source text"));
}

#[test]
fn wire_codec_named_with_incomplete_and_conflicting_options_fail() {
    let missing_named_half = converted_types_from_source(
        "#[derive(WireCodec)] enum Synthetic { First, Second }",
        "Synthetic",
    )
    .expect_err("WireCodec without either named conversion option is incomplete");
    assert!(
        missing_named_half.contains("Synthetic"),
        "{missing_named_half}"
    );
    assert!(
        missing_named_half.contains("remote Self") && missing_named_half.contains("named_with"),
        "{missing_named_half}"
    );

    let conflicting_options = converted_types_from_source(
        r#"#[derive(WireCodec)]
            #[wire_codec(named_with = "opaque::path")]
            #[serde(remote = "Self")]
            enum Synthetic { First, Second }"#,
        "Synthetic",
    )
    .expect_err("named_with and serde remote Self are incompatible derive options");
    assert!(
        conflicting_options.contains("Synthetic"),
        "{conflicting_options}"
    );
    assert!(
        conflicting_options.contains("incompatible")
            && conflicting_options.contains("named_with")
            && conflicting_options.contains("remote Self"),
        "{conflicting_options}"
    );

    let missing_derive_half = converted_types_from_source(
        r#"#[wire_codec(named_with = "opaque::path")]
            enum Synthetic { First, Second }"#,
        "Synthetic",
    )
    .expect_err("named_with without WireCodec is incomplete");
    assert!(
        missing_derive_half.contains("Synthetic"),
        "{missing_derive_half}"
    );
    assert!(
        missing_derive_half.contains("WireCodec") && missing_derive_half.contains("named_with"),
        "{missing_derive_half}"
    );
}

#[test]
fn wire_codec_named_with_source_classification_keeps_the_explicit_oracle_and_is_not_mixed() {
    // The named half is hand-written, so the snapshot's named keys are not the variant names:
    // the generic order-and-name comparison must not run for such a type (it keeps its own
    // oracle, for `BatchOp` the pinned `ops` array), and the type is not `Mixed` either.
    let source = r#"#[derive(serde::Serialize, serde::Deserialize, WireCodec)]
        #[wire_codec(named_with = "opaque::module::path")]
        enum Synthetic { First, Second }"#;
    let kind = source_impl_kind_from_source(source, "Synthetic")
        .expect("named_with source parses and classifies");
    assert_eq!(kind, SourceImplKind::WireCodecNamedWith);
    assert!(!kind.pins_declaration_order());

    let cfg_attr = r#"#[derive(serde::Serialize, serde::Deserialize, WireCodec)]
        #[cfg_attr(feature = "outer", cfg_attr(feature = "named", wire_codec(named_with = "opaque::module::path")))]
        enum Synthetic { First, Second }"#;
    let kind = source_impl_kind_from_source(cfg_attr, "Synthetic")
        .expect("cfg_attr named_with source parses and classifies");
    assert_eq!(kind, SourceImplKind::WireCodecNamedWith);
    assert!(!kind.pins_declaration_order());

    let remote = r#"#[derive(WireCodec)]
        #[serde(remote = "Self")]
        enum Synthetic { First, Second }"#;
    let kind = source_impl_kind_from_source(remote, "Synthetic").expect("remote Self classifies");
    assert_eq!(kind, SourceImplKind::WireCodecDerived);
    assert!(kind.pins_declaration_order());
}
