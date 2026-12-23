//! Round-13 fixtures: the `DerivedSerializeManualDeserialize` classification
//! and its local-`Fields` mirror drift proof, plus the classification
//! neighbors that must keep their existing kind. Every fixture group collects
//! ALL failures into one message instead of stopping at the first.

use crate::wire::tests::wire_dictionary::ledger::wire_dictionary_ledger::{
    validate_plain_struct_drift_proof_evidence, validate_plain_unit_enum_drift_proof_evidence,
};
use crate::wire::tests::wire_dictionary::scan::wire_dictionary_scan_typegraph::{
    source_impl_kind_from_source, SourceImplKind,
};

/// Aggregate every independent fixture outcome into one message: a failure is
/// only a recorded `String`, never an early panic.
fn record(failures: &mut Vec<String>, label: &str, outcome: &Result<(), String>) {
    if let Err(error) = outcome {
        failures.push(format!("{label}: {error}"));
    }
}

fn record_rejection<T>(
    failures: &mut Vec<String>,
    label: &str,
    outcome: Result<T, String>,
    needle: &str,
) {
    match outcome {
        Ok(_) => failures.push(format!("{label}: unexpectedly accepted")),
        Err(error) => {
            if !error.contains(needle) {
                failures.push(format!(
                    "{label}: error {error:?} does not mention {needle:?}"
                ));
            }
        }
    }
}

/// Expect the given classification, recording a failure otherwise.
fn expect_kind(
    failures: &mut Vec<String>,
    label: &str,
    outcome: Result<SourceImplKind, String>,
    wanted: SourceImplKind,
) {
    match outcome {
        Ok(kind) => {
            if kind != wanted {
                failures.push(format!("{label}: classified as {kind:?}, not {wanted:?}"));
            }
        }
        Err(error) => failures.push(format!("{label}: {error}")),
    }
}

const GOOD_TEST_TEXT: &str =
    "fn check(value: Trade) { let _ = wire_encode(&value); let _ = wire_decode::<Trade>(&[]); }";

fn accepted_shape() -> String {
    "#[derive(Serialize)]\n\
     struct Trade { id: u64, label: String }\n\
     impl<'de> Deserialize<'de> for Trade {\n\
     fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {\n\
     #[derive(Deserialize)]\n\
     struct Fields { id: u64, label: String }\n\
     let fields = Fields::deserialize(deserializer)?;\n\
     Ok(Self { id: fields.id, label: fields.label })\n\
     }\n\
     }"
    .to_string()
}

/// The accepted shape with the target type's OWN declared fields made
/// configurable (for missing-field removal fixtures where the type itself
/// carries the extra field).
fn shape_with_type_fields(type_fields: &str, mirror_fields: &str) -> String {
    format!(
        "#[derive(Serialize)]\n\
         struct Trade {{ {type_fields} }}\n\
         impl<'de> Deserialize<'de> for Trade {{\n\
         fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {{\n\
         #[derive(Deserialize)]\n\
         struct Fields {{ {mirror_fields} }}\n\
         let fields = Fields::deserialize(deserializer)?;\n\
         Ok(Self {{ id: fields.id, label: fields.label }})\n\
         }}\n\
         }}"
    )
}

fn mirror_shape(fields: &str, derive_on_fields: bool, extra_impl_serialize: bool) -> String {
    let fields_decl = if derive_on_fields {
        "#[derive(Deserialize)]\nstruct Fields ".to_string() + fields
    } else {
        "struct Fields ".to_string() + fields
    };
    let serialize_impl = if extra_impl_serialize {
        "impl Serialize for Trade {}\n"
    } else {
        ""
    };
    format!(
        "#[derive(Serialize)]\n\
         struct Trade {{ id: u64, label: String }}\n\
         {serialize_impl}\
         impl<'de> Deserialize<'de> for Trade {{\n\
         fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {{\n\
         {fields_decl}\n\
         let fields = Fields::deserialize(deserializer)?;\n\
         Ok(Self {{ id: fields.id, label: fields.label }})\n\
         }}\n\
         }}"
    )
}

/// Same as `mirror_shape` but the `Fields::deserialize` call is omitted
/// (the mirror struct may still be declared).
fn mirror_shape_without_call(fields: &str, derive_on_fields: bool) -> String {
    let fields_decl = if derive_on_fields {
        "#[derive(Deserialize)]\nstruct Fields ".to_string() + fields
    } else {
        "struct Fields ".to_string() + fields
    };
    format!(
        "#[derive(Serialize)]\n\
         struct Trade {{ id: u64, label: String }}\n\
         impl<'de> Deserialize<'de> for Trade {{\n\
         fn deserialize<D: Deserializer<'de>>(_: D) -> Result<Self, D::Error> {{\n\
         {fields_decl}\n\
         Ok(Self {{ id: 0, label: String::new() }})\n\
         }}\n\
         }}"
    )
}

#[test]
fn derived_serialize_manual_deserialize_classification_and_mirror_proof() {
    let mut failures = Vec::new();

    // ACCEPTED SHAPE: the exact TransactionInfo-like source classifies as the
    // new kind and passes the mirror proof plus the codec-call evidence.
    let accepted = accepted_shape();
    let accepted_kind = source_impl_kind_from_source(&accepted, "Trade")
        .map_err(|error| format!("accepted shape classification: {error}"));
    if let Ok(kind) = &accepted_kind {
        if *kind != SourceImplKind::DerivedSerializeManualDeserialize {
            failures.push(format!(
                "accepted shape classified as {kind:?}, not DerivedSerializeManualDeserialize"
            ));
        }
    } else if let Err(error) = &accepted_kind {
        failures.push(error.clone());
    }
    // DECLARATION ORDER PIN: because the kind derives `Serialize`, the
    // declared field sequence determines the encoded bytes, so the snapshot
    // vs. scan positional compare (`check_one_type`) applies to it and
    // `pins_declaration_order()` must be true.
    if let Ok(kind) = &accepted_kind {
        if !kind.pins_declaration_order() {
            failures.push(
                "DerivedSerializeManualDeserialize must pin declaration order: its derived \
                 Serialize writes the declared field sequence, so the snapshot-vs-scan \
                 positional compare applies"
                    .to_string(),
            );
        }
    }
    record(
        &mut failures,
        "accepted shape passes the mirror proof and the evidence gate",
        &validate_plain_struct_drift_proof_evidence(
            "Trade",
            "wire/tests/synthetic.rs",
            "struct",
            SourceImplKind::DerivedSerializeManualDeserialize,
            true,
            Some(GOOD_TEST_TEXT),
            Some(&accepted),
        ),
    );

    // CLASSIFICATION NEIGHBORS: every other combination keeps its kind.
    expect_kind(
        &mut failures,
        "derive Serialize + derive Deserialize is PlainDerived",
        source_impl_kind_from_source(
            "#[derive(Serialize, Deserialize)] struct Trade { id: u64 }",
            "Trade",
        ),
        SourceImplKind::PlainDerived,
    );
    expect_kind(
        &mut failures,
        "derive Serialize + impl Serialize is Mixed",
        source_impl_kind_from_source(
            "#[derive(Serialize)] struct Trade { id: u64 } impl Serialize for Trade {}",
            "Trade",
        ),
        SourceImplKind::Mixed,
    );
    expect_kind(
        &mut failures,
        "impl Serialize + impl Deserialize is HandWritten",
        source_impl_kind_from_source(
            "struct Trade { id: u64 } impl Serialize for Trade {} impl<'de> Deserialize<'de> for Trade {}",
            "Trade",
        ),
        SourceImplKind::HandWritten,
    );
    expect_kind(
        &mut failures,
        "derive Deserialize + impl Deserialize is Mixed",
        source_impl_kind_from_source(
            "#[derive(Deserialize)] struct Trade { id: u64 } impl<'de> Deserialize<'de> for Trade {}",
            "Trade",
        ),
        SourceImplKind::Mixed,
    );
    expect_kind(
        &mut failures,
        "WireCodec derive + impl Deserialize is Mixed",
        source_impl_kind_from_source(
            "#[derive(WireCodec)] struct Trade { id: u64 } impl<'de> Deserialize<'de> for Trade {}",
            "Trade",
        ),
        SourceImplKind::Mixed,
    );
    expect_kind(
        &mut failures,
        "WireCodec named_with + impl Deserialize is Mixed",
        source_impl_kind_from_source(
            "#[derive(WireCodec)]\n#[wire_codec(named_with = \"opaque::path\")]\nstruct Trade { id: u64 }\nimpl<'de> Deserialize<'de> for Trade {}",
            "Trade",
        ),
        SourceImplKind::Mixed,
    );

    // MIRROR REJECTIONS: each drifted shape is rejected with its specific
    // difference, and every rejection is collected.
    let missing = mirror_shape("{ id: u64 }", true, false);
    record_rejection(
        &mut failures,
        "missing mirror field is rejected",
        validate_plain_struct_drift_proof_evidence(
            "Trade",
            "wire/tests/synthetic.rs",
            "struct",
            SourceImplKind::DerivedSerializeManualDeserialize,
            true,
            Some(GOOD_TEST_TEXT),
            Some(&missing),
        ),
        "is missing from the mirror struct",
    );

    let extra = mirror_shape("{ id: u64, label: String, extra: u8 }", true, false);
    record_rejection(
        &mut failures,
        "extra mirror field is rejected",
        validate_plain_struct_drift_proof_evidence(
            "Trade",
            "wire/tests/synthetic.rs",
            "struct",
            SourceImplKind::DerivedSerializeManualDeserialize,
            true,
            Some(GOOD_TEST_TEXT),
            Some(&extra),
        ),
        "extra field",
    );

    let not_derived = mirror_shape("{ id: u64, label: String }", false, false);
    record_rejection(
        &mut failures,
        "selected mirror declared but not deriving Deserialize is rejected",
        validate_plain_struct_drift_proof_evidence(
            "Trade",
            "wire/tests/synthetic.rs",
            "struct",
            SourceImplKind::DerivedSerializeManualDeserialize,
            true,
            Some(GOOD_TEST_TEXT),
            Some(&not_derived),
        ),
        "does not derive Deserialize",
    );

    // MIDDLE INSERTION: the mirror carries one extra field in the middle;
    // the diagnostic must name the mirror's extra field at its own
    // (1-based) position — NOT report a removal of a shifted field.
    let middle_insertion = mirror_shape("{ id: u64, extra: u8, label: String }", true, false);
    record_rejection(
        &mut failures,
        "middle insertion is reported as an extra field at position 2",
        validate_plain_struct_drift_proof_evidence(
            "Trade",
            "wire/tests/synthetic.rs",
            "struct",
            SourceImplKind::DerivedSerializeManualDeserialize,
            true,
            Some(GOOD_TEST_TEXT),
            Some(&middle_insertion),
        ),
        "carries the extra field `extra` at position 2",
    );

    // MIDDLE REMOVAL: the TYPE carries an extra middle field the mirror
    // lacks; the diagnostic must name the missing field at its type
    // position — not an insertion.
    let middle_removal = shape_with_type_fields(
        "id: u64, extra: u8, label: String",
        "id: u64, label: String",
    );
    record_rejection(
        &mut failures,
        "middle removal is reported as a missing field at position 2",
        validate_plain_struct_drift_proof_evidence(
            "Trade",
            "wire/tests/synthetic.rs",
            "struct",
            SourceImplKind::DerivedSerializeManualDeserialize,
            true,
            Some(GOOD_TEST_TEXT),
            Some(&middle_removal),
        ),
        "field `extra` (position 2) is missing from the mirror struct",
    );

    // SWAPPED PAIR: same fields, different order; the diagnostic names both
    // fields with their 1-based positions.
    let swapped = mirror_shape("{ label: String, id: u64 }", true, false);
    record_rejection(
        &mut failures,
        "swapped field pair in Fields is rejected",
        validate_plain_struct_drift_proof_evidence(
            "Trade",
            "wire/tests/synthetic.rs",
            "struct",
            SourceImplKind::DerivedSerializeManualDeserialize,
            true,
            Some(GOOD_TEST_TEXT),
            Some(&swapped),
        ),
        "field 1 is `label` in the mirror but `id` on Trade",
    );

    // THE CALLED MIRROR IS AUTHORITATIVE: the called helper `Fields` has a
    // drifted (swapped) order while an UNRELATED struct `Unrelated` happens
    // to match the type's field sequence. The proof must reject on the
    // actual `Fields` order and must NOT be satisfied by `Unrelated`.
    let drifted_called_mirror = accepted_shape()
        .replace(
            "struct Fields { id: u64, label: String }",
            "struct Fields { label: String, id: u64 }",
        )
        .replace(
            "struct Trade { id: u64, label: String }",
            "struct Trade { id: u64, label: String }\n\
             #[derive(Deserialize)]\n\
             struct Unrelated { id: u64, label: String }",
        );
    record_rejection(
        &mut failures,
        "a matching unrelated struct cannot stand in for the drifted called mirror",
        validate_plain_struct_drift_proof_evidence(
            "Trade",
            "wire/tests/synthetic.rs",
            "struct",
            SourceImplKind::DerivedSerializeManualDeserialize,
            true,
            Some(GOOD_TEST_TEXT),
            Some(&drifted_called_mirror),
        ),
        "field 1 is `label` in the mirror but `id` on Trade",
    );

    let two_candidates = "#[derive(Serialize)]\n\
         struct Trade { id: u64, label: String }\n\
         impl<'de> Deserialize<'de> for Trade {\n\
         fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {\n\
         #[derive(Deserialize)]\n\
         struct Fields { id: u64, label: String }\n\
         #[derive(Deserialize)]\n\
         struct FieldsAgain { id: u64, label: String }\n\
         let a = Fields::deserialize(deserializer)?;\n\
         let b = FieldsAgain::deserialize(deserializer)?;\n\
         Ok(Self { id: a.id, label: b.label })\n\
         }\n\
         }";
    record_rejection(
        &mut failures,
        "two distinct decoded struct targets are rejected",
        validate_plain_struct_drift_proof_evidence(
            "Trade",
            "wire/tests/synthetic.rs",
            "struct",
            SourceImplKind::DerivedSerializeManualDeserialize,
            true,
            Some(GOOD_TEST_TEXT),
            Some(two_candidates),
        ),
        "more than one distinct decoded struct target",
    );

    // NO IDENTIFIABLE DECODED MIRROR fails closed: the mirror struct exists
    // and derives Deserialize, but the `deserialize` method never calls
    // `<Mirror>::deserialize(...)`, so no mirror is identified at all.
    let no_call = mirror_shape_without_call("{ id: u64, label: String }", true);
    record_rejection(
        &mut failures,
        "no identifiable decoded struct call is rejected",
        validate_plain_struct_drift_proof_evidence(
            "Trade",
            "wire/tests/synthetic.rs",
            "struct",
            SourceImplKind::DerivedSerializeManualDeserialize,
            true,
            Some(GOOD_TEST_TEXT),
            Some(&no_call),
        ),
        "no identifiable decoded struct target",
    );

    // FAIL CLOSED ON NON-RESOLVABLE TARGET: the called struct `Ghost` has no
    // production declaration in the pinned file — no struct may be
    // substituted just because its field names match.
    let ghost_target = mirror_shape_without_call("{ id: u64, label: String }", true).replace(
        "Ok(Self { id: 0, label: String::new() })",
        "let fields = Ghost::deserialize(FakeDeserializer)?;\
         Ok(Self { id: 0, label: String::new() })",
    );
    record_rejection(
        &mut failures,
        "decode target with no unique production declaration is rejected (fail closed)",
        validate_plain_struct_drift_proof_evidence(
            "Trade",
            "wire/tests/synthetic.rs",
            "struct",
            SourceImplKind::DerivedSerializeManualDeserialize,
            true,
            Some(GOOD_TEST_TEXT),
            Some(&ghost_target),
        ),
        "is not uniquely declared",
    );

    // TEST-GATED MIRROR IS INVISIBLE: a `#[cfg(test)]`-attributed `Fields`
    // declaration is not a production declaration, so the called target
    // cannot be resolved and the proof fails closed instead of accepting.
    let cfg_test_mirror = accepted_shape().replace(
        "struct Fields { id: u64, label: String }",
        "#[cfg(test)]\nstruct Fields { id: u64, label: String }",
    );
    record_rejection(
        &mut failures,
        "cfg(test)-gated mirror struct is not a production declaration",
        validate_plain_struct_drift_proof_evidence(
            "Trade",
            "wire/tests/synthetic.rs",
            "struct",
            SourceImplKind::DerivedSerializeManualDeserialize,
            true,
            Some(GOOD_TEST_TEXT),
            Some(&cfg_test_mirror),
        ),
        "is not uniquely declared",
    );

    // CFG(TEST)-ONLY IMPL DOES NOT TAKE THE NEW KIND: a `#[cfg(test)]`
    // `impl Deserialize` is invisible to the classification, so the shape
    // stays Mixed instead of DerivedSerializeManualDeserialize.
    expect_kind(
        &mut failures,
        "cfg(test)-only impl Deserialize does not take the new kind",
        source_impl_kind_from_source(
            "#[derive(Serialize)] struct Trade { id: u64 }\n\
             #[cfg(test)]\n\
             impl<'de> Deserialize<'de> for Trade {}",
            "Trade",
        ),
        SourceImplKind::Mixed,
    );

    // CFG_ATTR(TEST, DERIVE(DESCRIBE)) IS NOT COUNTED: a Deserialize derive
    // introduced only under cfg(test) is invisible, so the production shape
    // is Serialize-only and must NOT classify as PlainDerived (nor as the
    // new kind — there is no production impl).
    expect_kind(
        &mut failures,
        "cfg_attr(test, derive(Deserialize)) is not counted",
        source_impl_kind_from_source(
            "#[derive(Serialize)]\n\
             #[cfg_attr(test, derive(Deserialize))]\n\
             struct Trade { id: u64 }",
            "Trade",
        ),
        SourceImplKind::Mixed,
    );

    // CFG_ATTR(TEST, DERIVE(DESCRIBE)) ON THE FULL SHAPE IS THE NEW KIND: the
    // attribute only adds a test-build derive — the struct stays a production
    // declaration — so derive(Serialize) + production impl Deserialize with a
    // test-only Deserialize derive classifies as DerivedSerializeManualDeserialize.
    let cfg_attr_full_shape = "#[derive(Serialize)]\n\
         #[cfg_attr(test, derive(Deserialize))]\n\
         struct Trade { id: u64, label: String }\n\
         impl<'de> Deserialize<'de> for Trade {\n\
         fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {\n\
         #[derive(Deserialize)]\n\
         struct Fields { id: u64, label: String }\n\
         let fields = Fields::deserialize(deserializer)?;\n\
         Ok(Self { id: fields.id, label: fields.label })\n\
         }\n\
         }";
    expect_kind(
        &mut failures,
        "cfg_attr(test, derive(Deserialize)) on the full shape takes the new kind",
        source_impl_kind_from_source(cfg_attr_full_shape, "Trade"),
        SourceImplKind::DerivedSerializeManualDeserialize,
    );

    // CFG_ATTR-ONLY MIRROR DERIVE IS NOT A PRODUCTION DERIVE: the called
    // mirror `Fields` carries ONLY `cfg_attr(test, derive(Deserialize))`, so
    // it is still a production declaration (the attribute does not hide the
    // struct) but does NOT derive Deserialize in production, and the proof
    // must reject with the production "does not derive Deserialize" message.
    let cfg_attr_mirror = accepted_shape().replace(
        "#[derive(Deserialize)]\nstruct Fields",
        "#[cfg_attr(test, derive(Deserialize))]\nstruct Fields",
    );
    record_rejection(
        &mut failures,
        "cfg_attr(test, derive(Deserialize))-only called mirror is rejected",
        validate_plain_struct_drift_proof_evidence(
            "Trade",
            "wire/tests/synthetic.rs",
            "struct",
            SourceImplKind::DerivedSerializeManualDeserialize,
            true,
            Some(GOOD_TEST_TEXT),
            Some(&cfg_attr_mirror),
        ),
        "does not derive Deserialize",
    );

    // MULTI-PATH DERIVE ON THE MIRROR: a common `#[derive(Debug, Deserialize)]`
    // payload must parse as a comma-separated path list (never as one `Meta`
    // failing on trailing tokens), and the called mirror deriving both is
    // accepted exactly like the single-derive shape.
    let multi_derive_mirror = accepted_shape().replace(
        "#[derive(Deserialize)]\nstruct Fields",
        "#[derive(Debug, Deserialize)]\nstruct Fields",
    );
    record(
        &mut failures,
        "mirror deriving Debug and Deserialize is accepted",
        &validate_plain_struct_drift_proof_evidence(
            "Trade",
            "wire/tests/synthetic.rs",
            "struct",
            SourceImplKind::DerivedSerializeManualDeserialize,
            true,
            Some(GOOD_TEST_TEXT),
            Some(&multi_derive_mirror),
        ),
    );

    // UNRELATED DESERIALIZE TYPES ARE ALLOWED: the contract is exactly one
    // identifiable decoded target, resolved by name and validated against
    // the type's own sequence; an unrelated derive(Deserialize) struct that
    // is never called does not invalidate the accepted shape.
    let with_unrelated = accepted.replace(
        "struct Trade { id: u64, label: String }",
        "struct Trade { id: u64, label: String }\n\
         #[derive(Deserialize)]\n\
         struct Unrelated { other: u8 }",
    );
    let with_unrelated_kind = source_impl_kind_from_source(&with_unrelated, "Trade")
        .map_err(|error| format!("unrelated-deserialize classification: {error}"));
    if let Ok(kind) = &with_unrelated_kind {
        if *kind != SourceImplKind::DerivedSerializeManualDeserialize {
            failures.push(format!(
                "shape with an unrelated deserialize struct classified as {kind:?}, not \
                 DerivedSerializeManualDeserialize"
            ));
        }
    } else if let Err(error) = &with_unrelated_kind {
        failures.push(error.clone());
    }
    record(
        &mut failures,
        "unrelated non-matching deserialize struct does not invalidate the shape",
        &validate_plain_struct_drift_proof_evidence(
            "Trade",
            "wire/tests/synthetic.rs",
            "struct",
            SourceImplKind::DerivedSerializeManualDeserialize,
            true,
            Some(GOOD_TEST_TEXT),
            Some(&with_unrelated),
        ),
    );

    // An `impl Serialize` as well is NOT the shape: Mixed, so the evidence
    // gate rejects it before the mirror proof runs.
    let with_serialize = mirror_shape("{ id: u64, label: String }", true, true);
    let with_serialize_kind = match source_impl_kind_from_source(&with_serialize, "Trade") {
        Ok(kind) => {
            if kind != SourceImplKind::Mixed {
                failures.push(format!(
                    "shape with an additional impl Serialize classified as {kind:?}, not Mixed"
                ));
            }
            kind
        }
        Err(error) => {
            failures.push(format!(
                "classification with an additional impl Serialize: {error}"
            ));
            SourceImplKind::Mixed
        }
    };
    record_rejection(
        &mut failures,
        "an additional impl Serialize is rejected (not the shape)",
        validate_plain_struct_drift_proof_evidence(
            "Trade",
            "wire/tests/synthetic.rs",
            "struct",
            with_serialize_kind,
            true,
            Some(GOOD_TEST_TEXT),
            Some(&with_serialize),
        ),
        "requires plain-derived source",
    );

    // A PlainDerived struct is still accepted, unchanged, with no mirror
    // requirement on its source.
    record(
        &mut failures,
        "PlainDerived struct is still accepted",
        &validate_plain_struct_drift_proof_evidence(
            "Trade",
            "wire/tests/synthetic.rs",
            "struct",
            SourceImplKind::PlainDerived,
            true,
            Some(GOOD_TEST_TEXT),
            None,
        ),
    );

    // ENUM: an enum can never take the new shape — the classification stays
    // Mixed even with derive(Serialize) + a manual impl Deserialize, and the
    // struct proof gate therefore rejects it as not plain-derived.
    let enum_source = "#[derive(Serialize)]\n\
         enum Trade { Buy, Sell }\n\
         impl<'de> Deserialize<'de> for Trade {\n\
         fn deserialize<D: Deserializer<'de>>(_: D) -> Result<Self, D::Error> {\n\
         #[derive(Deserialize)]\n\
         struct Fields { id: u64, label: String }\n\
         Ok(Trade::Buy)\n\
         }\n\
         }";
    let enum_kind = source_impl_kind_from_source(enum_source, "Trade")
        .map_err(|error| format!("enum classification: {error}"));
    if let Ok(kind) = &enum_kind {
        if *kind != SourceImplKind::Mixed {
            failures.push(format!(
                "enum with derive(Serialize) + manual impl Deserialize classified as {kind:?}, \
                 not Mixed (enums can never take DerivedSerializeManualDeserialize)"
            ));
        }
    } else if let Err(error) = &enum_kind {
        failures.push(error.clone());
    }
    record_rejection(
        &mut failures,
        "enum is rejected by the struct proof gate on snapshot kind",
        validate_plain_struct_drift_proof_evidence(
            "Trade",
            "wire/tests/synthetic.rs",
            "enum",
            SourceImplKind::DerivedSerializeManualDeserialize,
            true,
            Some(GOOD_TEST_TEXT),
            Some(enum_source),
        ),
        "requires snapshot kind struct",
    );
    let enum_mixed_kind = enum_kind.unwrap_or(SourceImplKind::Mixed);
    record_rejection(
        &mut failures,
        "enum (classified Mixed) is rejected by the struct proof gate as not plain-derived",
        validate_plain_struct_drift_proof_evidence(
            "Trade",
            "wire/tests/synthetic.rs",
            "struct",
            enum_mixed_kind,
            true,
            Some(GOOD_TEST_TEXT),
            Some(enum_source),
        ),
        "requires plain-derived source",
    );
    record_rejection(
        &mut failures,
        "enum list is not widened to the new kind",
        validate_plain_unit_enum_drift_proof_evidence(
            "Trade",
            "wire/tests/synthetic.rs",
            "enum",
            SourceImplKind::DerivedSerializeManualDeserialize,
            true,
            Some(GOOD_TEST_TEXT),
        ),
        "requires plain-derived source",
    );

    // THE EVIDENCE CHECKS STILL APPLY to the new kind: a test text without a
    // real wire_decode call-site is rejected exactly as for PlainDerived.
    record_rejection(
        &mut failures,
        "evidence check still applies to the new kind (missing wire_decode)",
        validate_plain_struct_drift_proof_evidence(
            "Trade",
            "wire/tests/synthetic.rs",
            "struct",
            SourceImplKind::DerivedSerializeManualDeserialize,
            true,
            Some("fn check(value: Trade) { let _ = wire_encode(&value); }"),
            Some(&accepted),
        ),
        "must reference the type",
    );
    record_rejection(
        &mut failures,
        "untracked test path is still rejected for the new kind",
        validate_plain_struct_drift_proof_evidence(
            "Trade",
            "wire/tests/synthetic.rs",
            "struct",
            SourceImplKind::DerivedSerializeManualDeserialize,
            false,
            None,
            Some(&accepted),
        ),
        "is not tracked",
    );

    assert!(
        failures.is_empty(),
        "round-13 classification/mirror fixture failures:\n{}",
        failures.join("\n")
    );
}
