use crate::wire::tests::wire_dictionary::ledger::wire_dictionary_ledger::{
    statuses_from_shards_classified, validate_named_only_helper_source,
    validate_plain_unit_enum_drift_proof_evidence, validate_plain_unit_enum_drift_proof_source,
    validate_plain_unit_enum_drift_proofs_for, Status,
};
use crate::wire::tests::wire_dictionary::scan::wire_dictionary_scan_tests::corpus;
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

#[test]
fn plain_unit_enum_source_classification_and_evidence_rules() {
    let mut failures = Vec::new();

    let plain = "#[derive(Serialize, Deserialize)] enum Mood { Happy, Sad }";
    record(
        &mut failures,
        "plain unit-only enum source is accepted",
        &validate_plain_unit_enum_drift_proof_source(plain, "Mood"),
    );

    let renamed = "#[derive(Serialize, Deserialize)] #[serde(rename_all = \"snake_case\")] enum Mood { Happy, HappyEverAfter }";
    record(
        &mut failures,
        "rename_all container attribute is allowed",
        &validate_plain_unit_enum_drift_proof_source(renamed, "Mood"),
    );

    let plain_kind = source_impl_kind_from_source(plain, "Mood")
        .map_err(|error| format!("plain unit-only enum classification: {error}"));
    match plain_kind {
        Ok(kind) => {
            if kind != SourceImplKind::PlainDerived {
                failures.push(format!(
                    "plain unit-only enum classified as {:?}, not PlainDerived",
                    kind
                ));
            }
        }
        Err(error) => failures.push(error),
    }

    record_rejection(
        &mut failures,
        "internally tagged enum nested through recursive cfg_attr is rejected",
        validate_plain_unit_enum_drift_proof_source(
            "#[derive(Serialize, Deserialize)] #[cfg_attr(feature = \"x\", cfg_attr(feature = \"y\", serde(tag = \"kind\")))] enum Mood { Happy, Sad }",
            "Mood",
        ),
        "serde container attribute",
    );

    record_rejection(
        &mut failures,
        "matching enum only under cfg(test) module is not production evidence",
        validate_plain_unit_enum_drift_proof_source(
            "#[cfg(test)] mod tests { #[derive(Serialize, Deserialize)] enum Mood { Happy, Sad } }",
            "Mood",
        ),
        "must have exactly one enum definition",
    );

    record_rejection(
        &mut failures,
        "payload enum is rejected",
        validate_plain_unit_enum_drift_proof_source(
            "#[derive(Serialize, Deserialize)] enum Mood { Happy, Sad(u8) }",
            "Mood",
        ),
        "unit variant",
    );

    record_rejection(
        &mut failures,
        "internally tagged enum is rejected",
        validate_plain_unit_enum_drift_proof_source(
            "#[derive(Serialize, Deserialize)] #[serde(tag = \"kind\")] enum Mood { Happy, Sad }",
            "Mood",
        ),
        "serde container attribute",
    );

    record_rejection(
        &mut failures,
        "try_from container attribute is rejected",
        validate_plain_unit_enum_drift_proof_source(
            "#[derive(Serialize, Deserialize)] #[serde(try_from = \"String\")] enum Mood { Happy, Sad }",
            "Mood",
        ),
        "serde container attribute `try_from`",
    );

    record_rejection(
        &mut failures,
        "into container attribute is rejected",
        validate_plain_unit_enum_drift_proof_source(
            "#[derive(Serialize, Deserialize)] #[serde(into = \"String\")] enum Mood { Happy, Sad }",
            "Mood",
        ),
        "serde container attribute `into`",
    );

    record_rejection(
        &mut failures,
        "remote container attribute is rejected directly",
        validate_plain_unit_enum_drift_proof_source(
            "#[derive(Serialize, Deserialize)] #[serde(remote = \"MoodDef\")] enum Mood { Happy, Sad }",
            "Mood",
        ),
        "serde container attribute `remote`",
    );

    record(
        &mut failures,
        "bound container attribute is allowed",
        &validate_plain_unit_enum_drift_proof_source(
            "#[derive(Serialize, Deserialize)] #[serde(bound = \"\")] enum Mood { Happy, Sad }",
            "Mood",
        ),
    );

    // The source classifier must reject a hand-written Serialize/Deserialize
    // pair as not plain-derived, and the enum evidence gate must then reject
    // that classification.
    let manual = "#[derive(Deserialize)] enum Mood { Happy, Sad } impl Serialize for Mood { fn serialize(&self) {} }";
    let kind = source_impl_kind_from_source(manual, "Mood")
        .map_err(|error| format!("manual pair classification: {error}"));
    match kind {
        Ok(kind) => {
            if kind == SourceImplKind::PlainDerived {
                failures.push("hand-written Serialize pair classified as plain-derived".into());
            }
            let evidence = validate_plain_unit_enum_drift_proof_evidence(
                "Mood",
                "wire/tests/synthetic.rs",
                "enum",
                kind,
                true,
                Some("fn check(v: Mood) { let _ = wire_encode(&v); let _ = wire_decode::<Mood>(&[]); }"),
            );
            record_rejection(
                &mut failures,
                "hand-written Serialize pair fails the enum evidence gate",
                evidence,
                "requires plain-derived source",
            );
        }
        Err(error) => failures.push(error),
    }

    // A struct presented to the enum evidence gate is rejected by snapshot
    // kind, without duplicating the round-11 enum-in-struct-list fixture.
    let struct_source = "#[derive(Serialize, Deserialize)] struct MoodLike { field: u8 }";
    let struct_kind = source_impl_kind_from_source(struct_source, "MoodLike")
        .map_err(|error| format!("struct classification: {error}"));
    match struct_kind {
        Ok(struct_kind) => {
            record_rejection(
                &mut failures,
                "struct snapshot kind is rejected on the enum side",
                validate_plain_unit_enum_drift_proof_evidence(
                    "MoodLike",
                    "wire/tests/synthetic.rs",
                    "struct",
                    struct_kind,
                    true,
                    Some("fn check(v: MoodLike) { let _ = wire_encode(&v); let _ = wire_decode::<MoodLike>(&[]); }"),
                ),
                "requires snapshot kind enum",
            );
        }
        Err(error) => failures.push(error),
    }

    for (label, text, needle) in [
        (
            "import-only mention is rejected",
            "use codec::{wire_encode, wire_decode};\nuse types::Mood;",
            "must reference the type",
        ),
        (
            "comment-only mention is rejected",
            "// Mood wire_encode(value) wire_decode(bytes)",
            "must reference the type",
        ),
        (
            "string-literal-only mention is rejected",
            "const SNIPPET: &str = \"Mood wire_encode(value) wire_decode(bytes)\";",
            "must reference the type",
        ),
        (
            "missing wire_decode call",
            "#[derive(Serialize, Deserialize)] enum Mood { Happy, Sad }\nfn check(v: Mood) { let _ = wire_encode(&v); }",
            "must reference the type",
        ),
        (
            "missing the type name",
            "fn check(v: u8) { let _ = wire_encode(&v); let _ = wire_decode::<u8>(&[]); }",
            "must reference the type",
        ),
        (
            "missing wire_encode call",
            "#[derive(Serialize, Deserialize)] enum Mood { Happy, Sad }\nfn check(v: Mood) { let _ = wire_decode::<Mood>(&[]); }",
            "must reference the type",
        ),
        (
            "malformed test text is rejected with a parse failure",
            "fn broken() {",
            "test file does not parse as Rust",
        ),
    ] {
        record_rejection(
            &mut failures,
            label,
            validate_plain_unit_enum_drift_proof_evidence(
                "Mood",
                "wire/tests/synthetic.rs",
                "enum",
                SourceImplKind::PlainDerived,
                true,
                Some(text),
            ),
            needle,
        );
    }

    record_rejection(
        &mut failures,
        "untracked active test path is rejected",
        validate_plain_unit_enum_drift_proof_evidence(
            "Mood",
            "wire/tests/synthetic.rs",
            "enum",
            SourceImplKind::PlainDerived,
            false,
            None,
        ),
        "is not tracked",
    );

    record(
        &mut failures,
        "tracked text with the type and both codec calls is accepted",
        &validate_plain_unit_enum_drift_proof_evidence(
            "Mood",
            "wire/tests/synthetic.rs",
            "enum",
            SourceImplKind::PlainDerived,
            true,
            Some(
                "#[derive(Serialize, Deserialize)] enum Mood { Happy, Sad }\nfn check(v: Mood) { let _ = wire_encode(&v); let _ = wire_decode::<Mood>(&[]); }",
            ),
        ),
    );

    record(
        &mut failures,
        "qualified codec call paths with a visible type occurrence are accepted",
        &validate_plain_unit_enum_drift_proof_evidence(
            "Mood",
            "wire/tests/synthetic.rs",
            "enum",
            SourceImplKind::PlainDerived,
            true,
            Some(
                "mod codec { pub fn wire_encode<T>(_: &T) -> Vec<u8> { Vec::new() } pub fn wire_decode<T>(_: &[u8]) -> Option<T> { None } }\n#[derive(Serialize, Deserialize)] enum Mood { Happy, Sad }\nfn check(v: Mood) { let _ = codec::wire_encode(&v); let _ = codec::wire_decode::<Mood>(&[]); }",
            ),
        ),
    );

    assert!(
        failures.is_empty(),
        "plain-unit-enum source/evidence fixture failures:\n{}",
        failures.join("\n")
    );
}

#[test]
fn plain_unit_enum_list_statuses_and_sibling_test_file_rules() {
    let mut failures = Vec::new();
    let named = std::collections::BTreeSet::from(["Mood".to_string()]);

    let states = statuses_from_shards_classified(&[], &[], &[], &[], &[("Mood", "p.rs")], &named)
        .map_err(|error| format!("classified status: {error}"));
    match states {
        Ok(states) => {
            if states.get("Mood") != Some(&Status::Classified) {
                failures.push(format!(
                    "listed enum Mood is not classified, got {:?}",
                    states.get("Mood")
                ));
            }
        }
        Err(error) => failures.push(error),
    }

    record_rejection(
        &mut failures,
        "enum-listed type also pending in a shard is rejected",
        statuses_from_shards_classified(
            &[("step_4", &["Mood"])],
            &[],
            &[],
            &[],
            &[("Mood", "p.rs")],
            &named,
        ),
        "step_4.txt",
    );

    record_rejection(
        &mut failures,
        "type listed twice across drift and enum lists is rejected",
        statuses_from_shards_classified(
            &[],
            &[],
            &[],
            &[("Mood", "p.rs")],
            &[("Mood", "p.rs")],
            &named,
        ),
        "Mood",
    );

    record_rejection(
        &mut failures,
        "type listed twice inside the enum list is rejected",
        statuses_from_shards_classified(
            &[],
            &[],
            &[],
            &[],
            &[("Mood", "p.rs"), ("Mood", "q.rs")],
            &named,
        ),
        "Mood",
    );

    record_rejection(
        &mut failures,
        "enum-listed type must be a named snapshot type",
        statuses_from_shards_classified(
            &[],
            &[],
            &[],
            &[],
            &[("Mood", "p.rs")],
            &std::collections::BTreeSet::new(),
        ),
        "not a named snapshot type",
    );

    // An inactive (empty) proof list never resolves sibling test files.
    record(
        &mut failures,
        "empty/inactive proof list passes without a sibling test file",
        &validate_plain_unit_enum_drift_proofs_for(corpus(), &[]),
    );

    // An active entry whose sibling test path is untracked errors even
    // though the pinned source itself is a valid plain unit enum: the
    // evidence gate reports the missing tracked test file as "is not
    // tracked", not as a missing-file read failure.
    record_rejection(
        &mut failures,
        "untracked test file errors for an active entry",
        validate_plain_unit_enum_drift_proofs_for(
            corpus(),
            &[(
                "ChangeOpKind",
                "wire/tests/wire_dictionary/missing_round12_sibling.rs",
            )],
        ),
        "is not tracked",
    );

    assert!(
        failures.is_empty(),
        "plain-unit-enum status/list fixture failures:\n{}",
        failures.join("\n")
    );
}

#[test]
fn named_only_owner_may_mention_helper_through_serde_from_attribute() {
    let mut failures = Vec::new();

    let helper = "#[derive(Deserialize)] #[serde(deny_unknown_fields)] struct Helper { value: u8 }";
    let owner_with_from =
        "#[derive(Deserialize)] #[serde(from = \"Helper\")] struct Owner { value: u8 }";
    let owner_without_from = "#[derive(Deserialize)] struct Owner { value: u8 }";
    record(
        &mut failures,
        "owner serde(from = \"Helper\") mention is accepted",
        &validate_named_only_helper_source("Helper", "Owner", helper, owner_with_from),
    );

    record_rejection(
        &mut failures,
        "byte-identical owner without the attribute is rejected",
        validate_named_only_helper_source("Helper", "Owner", helper, owner_without_from),
        "does not reference helper",
    );

    record_rejection(
        &mut failures,
        "Serialize-derived helper is rejected",
        validate_named_only_helper_source(
            "Helper",
            "Owner",
            "#[derive(Deserialize, Serialize)] struct Helper { value: u8 }",
            owner_with_from,
        ),
        "must not derive Serialize",
    );

    let impl_from_owner = "#[derive(Deserialize)] struct Owner { value: u8 }\nimpl From<Helper> for Owner { fn from(helper: Helper) -> Self { Owner { value: helper.value } } }";
    record(
        &mut failures,
        "impl From<Helper> for Owner mention is accepted",
        &validate_named_only_helper_source("Helper", "Owner", helper, impl_from_owner),
    );

    record_rejection(
        &mut failures,
        "identical owner declaration without the From impl is rejected",
        validate_named_only_helper_source("Helper", "Owner", helper, owner_without_from),
        "does not reference helper",
    );

    // The attribute mention stays excluded under cfg(test), mirroring the
    // existing cfg(test) proof guard for impl-body mentions.
    record_rejection(
        &mut failures,
        "owner serde(from) mention only under cfg(test) is rejected",
        validate_named_only_helper_source(
            "Helper",
            "Owner",
            helper,
            "#[cfg(test)] #[serde(from = \"Helper\")] struct Owner { value: u8 }",
        ),
        "does not reference helper",
    );

    assert!(
        failures.is_empty(),
        "named-only serde-from owner fixture failures:\n{}",
        failures.join("\n")
    );
}
