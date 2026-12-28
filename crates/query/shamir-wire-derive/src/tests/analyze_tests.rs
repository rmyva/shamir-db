use syn::DeriveInput;

fn check(source: &str) -> Result<super::super::analyze::Model, syn::Error> {
    super::super::analyze::analyze(
        syn::parse_str::<DeriveInput>(source).expect("valid derive input"),
    )
}

fn rejects(source: &str, enum_name: &str, variant: &str, marker: &str) {
    let Err(error) = check(source) else {
        panic!("unsupported shape must be rejected");
    };
    let error = error.to_string();
    assert!(error.contains(enum_name), "{error}");
    assert!(error.contains(variant), "{error}");
    assert!(error.contains(marker), "{error}");
}

#[test]
fn accepts_deny_unknown_fields_payload_attributes_and_the_crate_override() {
    let model = check(r#"#[serde(deny_unknown_fields)] enum A { Unit, New(String), Pair { #[serde(default, skip_serializing_if = "Option::is_none", alias = "old")] value: Option<u8> } }"#).unwrap();
    assert_eq!(model.name, "A");
    assert!(model.deny_unknown_fields);
    let overridden = check(r#"#[wire_codec(crate = "crate")] enum C { Unit }"#).unwrap();
    assert_eq!(overridden.crate_path, syn::parse_quote!(crate));
    assert!(!overridden.deny_unknown_fields);
}

#[test]
fn rejects_generics_and_lifetimes() {
    rejects(
        "enum Generic<T> { V(T) }",
        "Generic",
        "<enum>",
        "generics/lifetimes",
    );
    rejects(
        "enum Borrowed<'a> { V(&'a str) }",
        "Borrowed",
        "<enum>",
        "generics/lifetimes",
    );
}

#[test]
fn rejects_container_attributes_that_only_shaped_the_named_form() {
    for (attribute, key) in [
        (r#"remote = "Self""#, "remote"),
        (r#"tag = "op""#, "tag"),
        (r#"content = "value""#, "content"),
        ("untagged", "untagged"),
        (r#"rename_all = "snake_case""#, "rename_all"),
    ] {
        let source = format!("#[serde(deny_unknown_fields, {attribute})] enum A {{ Unit }}");
        assert_eq!(
            check(&source).unwrap_err().to_string(),
            format!(
                "WireCodec rejects enum `A`: serde `{key}` only shaped the removed named form and \
                 has no effect; delete it"
            )
        );
    }
}

#[test]
fn rejects_unsupported_container_forms_and_conversions() {
    for (source, attribute) in [
        ("#[serde(flatten)] enum Flatten { V }", "flatten"),
        (
            "#[serde(transparent)] enum Transparent { V }",
            "transparent",
        ),
        (r#"#[serde(from = "String")] enum From { V }"#, "from"),
        (
            r#"#[serde(try_from = "String")] enum TryFrom { V }"#,
            "try_from",
        ),
        (r#"#[serde(into = "String")] enum Into { V }"#, "into"),
        (r#"#[serde(bound = "T")] enum Bound { V }"#, "bound"),
    ] {
        let error = check(source).unwrap_err().to_string();
        assert!(error.contains(attribute), "{error}");
    }
}

#[test]
fn named_with_is_an_unsupported_wire_codec_attribute() {
    for source in [
        r#"#[wire_codec(named_with = "crate::handwritten")] enum Custom { Unit }"#,
        r#"#[wire_codec(crate = "crate", named_with = "crate::handwritten")] enum Custom { Unit }"#,
        "#[wire_codec(named_with)] enum Custom { Unit }",
    ] {
        assert_eq!(
            check(source).unwrap_err().to_string(),
            "unsupported wire_codec attribute"
        );
    }
}

#[test]
fn rejects_non_enum_input() {
    assert_eq!(
        check("struct NotEnum { value: u8 }")
            .unwrap_err()
            .to_string(),
        "WireCodec rejects enum `NotEnum`, variant `<enum>`, attribute/shape `non-enum input`"
    );
}

#[test]
fn rejects_direct_self_recursive_newtype_payloads() {
    for source in [
        r#"enum Loop { Direct(Loop) }"#,
        r#"enum Loop { Boxed(Box<Loop>) }"#,
        r#"enum Loop { Optional(Option<Loop>) }"#,
        r#"enum Loop { Direct(Self) }"#,
        r#"enum Loop { Boxed(Box<Self>) }"#,
        r#"enum Loop { Optional(Option<Self>) }"#,
        r#"enum Loop { Same(self::Loop) }"#,
    ] {
        let error = check(source).unwrap_err().to_string();
        assert!(error.contains("Loop"), "{error}");
        assert!(error.contains("newtype payload"), "{error}");
    }
}

/// A same-named type from another module is not this enum; `self::Event` is.
#[test]
fn accepts_qualified_same_named_newtype_payloads() {
    check(r#"enum Event { Imported(other::Event), Stop }"#).unwrap();
    check(r#"enum Event { Boxed(Box<other::Event>) }"#).unwrap();
    check(r#"enum Event { Optional(Option<other::Event>) }"#).unwrap();
}

/// The refusal is spanned on the offending field type, not on the enum name (#2740).
#[test]
fn recursion_error_is_spanned_on_the_payload_type() {
    let source = r#"enum Loop { Boxed(Box<Loop>) }"#;
    let error = check(source).unwrap_err();
    assert!(error.to_string().contains("newtype payload"), "{error}");
    // The old diagnostic pointed at the enum name (column 5); the payload type starts at
    // the `Box` token. proc-macro2 span-locations tracks parse_str sources.
    let start = error.span().start();
    assert_eq!(
        (start.line, start.column),
        (1, source.find("Box<Loop>").unwrap()),
        "error must be spanned on the payload type"
    );
}

#[test]
fn rejects_variant_shapes_and_attributes_with_enum_variant_and_attribute_in_error() {
    rejects(r#"enum Other { #[serde(other)] V }"#, "Other", "V", "other");
    rejects(
        r#"enum Tuple { Values(u8, u8) }"#,
        "Tuple",
        "Values",
        "tuple variant shape",
    );
    rejects(
        r#"enum Variant { #[serde(skip)] V }"#,
        "Variant",
        "V",
        "skip",
    );
    rejects(
        r#"enum Field { V { #[serde(flatten)] value: u8 } }"#,
        "Field",
        "V",
        "flatten",
    );
    for attribute in ["skip_serializing", "skip_deserializing", "borrow"] {
        rejects(
            &format!(r#"enum Skipped {{ V {{ #[serde({attribute})] value: u8 }} }}"#),
            "Skipped",
            "V",
            attribute,
        );
    }
    rejects(
        r#"enum Rename { #[serde(untagged)] V(u8) }"#,
        "Rename",
        "V",
        "untagged",
    );
}

#[test]
fn rejects_every_serde_attribute_on_a_newtype_payload_field() {
    for attribute in [
        r#"with = "serde_bytes""#,
        r#"deserialize_with = "check""#,
        r#"serialize_with = "check""#,
        "default",
        r#"rename = "x""#,
    ] {
        rejects(
            &format!(r#"enum Payload {{ Value(#[serde({attribute})] Vec<u8>) }}"#),
            "Payload",
            "Value",
            "newtype payload attribute",
        );
    }
    check(r#"enum Plain { Value(Vec<u8>) }"#).unwrap();
}

#[test]
fn default_mode_assigns_declaration_indexes() {
    let model = check(r#"enum Indexed { Unit, New(u8), Named { value: u8 } }"#).unwrap();
    assert_eq!(model.variant_ids, vec![0, 1, 2]);
    assert!(model.reserved_ids.is_empty());
}

#[test]
fn explicit_ids_accept_reserved_and_combine_with_existing_attributes() {
    let model = check(
        r#"#[wire_codec(crate = "crate", explicit_ids)] #[wire_codec(reserved(13, 14, 15, 16))] enum Explicit { #[wire_codec(id = 2)] Unit, #[wire_codec(id = 40)] New(u8), #[wire_codec(id = 100)] Named { value: u8 } }"#,
    )
    .unwrap();
    assert_eq!(model.crate_path, syn::parse_quote!(crate));
    assert_eq!(model.variant_ids, vec![2, 40, 100]);
    assert_eq!(model.reserved_ids, vec![13, 14, 15, 16]);
}

#[test]
fn rejects_invalid_explicit_id_configurations() {
    let error = check(r#"#[wire_codec(explicit_ids)] enum Missing { #[wire_codec(id = 1)] A, B }"#)
        .unwrap_err()
        .to_string();
    assert_eq!(
        error,
        "WireCodec rejects enum `Missing`, variant `B`, attribute/shape `missing variant id`"
    );
    rejects(
        r#"#[wire_codec(explicit_ids)] enum Duplicate { #[wire_codec(id = 1)] A, #[wire_codec(id = 1)] B }"#,
        "Duplicate",
        "B",
        "duplicate variant id",
    );
    rejects(
        r#"#[wire_codec(explicit_ids, reserved(7))] enum Collision { #[wire_codec(id = 7)] V }"#,
        "Collision",
        "V",
        "variant id collides with reserved id",
    );
    rejects(
        r#"#[wire_codec(explicit_ids, reserved(1, 2, 1))] enum DuplicateReserved { #[wire_codec(id = 3)] V }"#,
        "DuplicateReserved",
        "<enum>",
        "duplicate reserved id",
    );
    rejects(
        r#"#[wire_codec(explicit_ids, reserved(1, 2))] #[wire_codec(reserved(2))] enum DuplicateAcrossAttrs { #[wire_codec(id = 3)] V }"#,
        "DuplicateAcrossAttrs",
        "<enum>",
        "duplicate reserved id",
    );
    rejects(
        r#"enum NoOptIn { #[wire_codec(id = 1)] V }"#,
        "NoOptIn",
        "V",
        "id without explicit_ids",
    );
    rejects(
        r#"#[wire_codec(reserved(13))] enum NoOptInReserved { V }"#,
        "NoOptInReserved",
        "<enum>",
        "reserved without explicit_ids",
    );
}

#[test]
fn rejects_malformed_id_and_reserved_values() {
    for id in [
        r#"id = "one""#,
        "id",
        "id = -1",
        "id = 1.0",
        "id = 18446744073709551616",
    ] {
        let source =
            format!(r#"#[wire_codec(explicit_ids)] enum BadId {{ #[wire_codec({id})] V }}"#);
        rejects(&source, "BadId", "V", "malformed id");
    }
    for reserved in [
        "reserved",
        "reserved()",
        r#"reserved("13")"#,
        "reserved(13 14)",
        "reserved(1.0)",
        "reserved(-1)",
        "reserved(18446744073709551616)",
        r#"reserved = "13""#,
    ] {
        let source = format!(
            r#"#[wire_codec(explicit_ids, {reserved})] enum BadReserved {{ #[wire_codec(id = 1)] V }}"#
        );
        rejects(&source, "BadReserved", "<enum>", "malformed reserved");
    }
    for explicit in ["explicit_ids = true", "explicit_ids(true)"] {
        let source = format!(r#"#[wire_codec({explicit})] enum BadExplicit {{ V }}"#);
        rejects(&source, "BadExplicit", "<enum>", "malformed explicit_ids");
    }
}
