use crate::wire::tests::wire_dictionary::ledger::wire_dictionary_ledger::{
    adapter_lint_test_records, adapter_lint_workspace, computed_hooks, converted_types,
    converted_types_from_source, converted_types_from_sources, expected_hooks, is_covered,
    parse_hook_inventory, report, statuses, statuses_from_shards, validate_hook_sets,
    validate_named_set, validate_stale_pending, Status,
};
use crate::wire::tests::wire_dictionary::scan::wire_dictionary_scan_source::validate_source_fixture;
use crate::wire::tests::wire_dictionary::scan::wire_dictionary_scan_tests::corpus;
use std::collections::{BTreeMap, BTreeSet};

#[test]
fn omitted_named_type_fails_production_ledger_validation() {
    let states = statuses().expect("checked-in shards are valid");
    let names = BTreeSet::from(["DbRequest".to_string(), "AbsentFixtureType".to_string()]);
    let error = validate_named_set(&names, &states).expect_err("omitted named type must fail");
    assert!(error.contains("AbsentFixtureType"), "{error}");
}

#[test]
fn duplicate_shards_fail_for_same_and_cross_shard_owner() {
    let named = BTreeSet::from(["X".to_string()]);
    let same =
        statuses_from_shards(&[("step_3", &["X", "X"])], &[], &named).expect_err("duplicate");
    assert!(same.contains("X") && same.contains("step_3"));
    let cross = statuses_from_shards(&[("step_3", &["X"]), ("step_4", &["X"])], &[], &named)
        .expect_err("duplicate");
    assert!(cross.contains("X") && cross.contains("step_4"));
}

#[test]
fn shard_ownership_errors_name_the_exact_source_file() {
    let unlisted = statuses_from_shards(&[("step_3", &["Ghost"])], &[], &BTreeSet::new())
        .expect_err("unlisted shard member must fail");
    assert_eq!(
        unlisted,
        "ledger entry Ghost in shard file step_3.txt is not a named snapshot type"
    );

    let named = BTreeSet::from(["QueryValue".to_string()]);
    let terminal_collision =
        statuses_from_shards(&[("step_4", &["QueryValue"])], &["QueryValue"], &named)
            .expect_err("terminal in a shard must fail");
    assert_eq!(
        terminal_collision,
        "classified terminal QueryValue is also pending in shard file step_4.txt"
    );
}

#[test]
fn converted_shard_state_is_three_way_and_reports_stale_file() {
    let named = BTreeSet::from(["Synthetic".to_string()]);
    let converted = BTreeSet::from(["Synthetic".to_string()]);
    let pending =
        statuses_from_shards(&[("step_3", &["Synthetic"])], &[], &named).expect("pending row");
    let error = validate_stale_pending(&pending, &converted).expect_err("stale row");
    assert!(
        error.contains("Synthetic") && error.contains("step_3.txt"),
        "{error}"
    );

    let terminal_named = BTreeSet::from(["QueryValue".to_string()]);
    let terminal = statuses_from_shards(&[], &["QueryValue"], &terminal_named).expect("terminal");
    let clash = validate_stale_pending(&terminal, &BTreeSet::from(["QueryValue".to_string()]))
        .expect_err("a terminal detected as converted must fail");
    assert_eq!(
        clash,
        "classified terminal QueryValue is also detected as converted"
    );

    let mut removed = statuses_from_shards(&[], &[], &named).expect("removed row");
    removed.insert("Synthetic".to_string(), Status::Converted);
    validate_named_set(&named, &removed).expect("converted without shard passes");

    let unlisted = statuses_from_shards(&[], &[], &named).expect("no shard row");
    assert!(validate_named_set(&named, &unlisted)
        .expect_err("unconverted no-shard named type fails")
        .contains("Synthetic"));
}

#[test]
fn scanner_detects_converted_types_from_source_ast_forms() {
    for source in [
        "// is_wire_mode()",
        "const S: &str = \"is_wire_mode()\";",
        "#[cfg(test)] mod t { fn f(){ is_wire_mode(); } }",
        "impl Other for Synthetic { fn f(&self){ is_wire_mode(); } }",
        "fn is_wire_mode() {} impl Serialize for Synthetic { fn serialize(&self){} }",
    ] {
        assert!(
            !converted_types_from_source(source, "Synthetic").expect("parse"),
            "{source}"
        );
    }
    for source in [
        "#[derive(prefix::WireCodec)] struct Synthetic;",
        "#[cfg_attr(feature=\"x\", derive(prefix::WireCodec))] \
         #[serde(deny_unknown_fields)] struct Synthetic;",
        "impl Serialize for Synthetic { fn serialize(&self){ module::is_wire_mode(); } } \
         impl Deserialize for Synthetic { fn deserialize(&self){ module::is_wire_mode(); } }",
        "const _: () = { impl Deserialize for Synthetic { fn deserialize(&self){ module::is_wire_mode(); } } }; \
         const _: () = { impl Serialize for Synthetic { fn serialize(&self){ module::is_wire_mode(); } } };",
        "external_enum!(Synthetic => SyntheticWire { Variant = 4 });",
    ] {
        assert!(converted_types_from_source(source, "Synthetic").expect("parse"), "{source}");
    }
    assert!(
        converted_types_from_source("#[derive(WireCodec)] struct Synthetic;", "Other")
            .is_ok_and(|converted| !converted)
    );
    assert!(converted_types_from_source(
        "#[cfg_attr(x, derive(Debug))] struct Synthetic;",
        "Synthetic"
    )
    .is_ok_and(|converted| !converted));
    assert!(
        converted_types_from_source("#[derive(WireCodec)] struct Synthetic {", "Synthetic")
            .is_err()
    );
}

#[test]
fn incomplete_conversion_halves_fail_closed_with_named_errors() {
    let fixtures = [
        (
            "#[derive(Debug, WireCodec)] #[serde(remote = \"Self\")] struct Synthetic;",
            "retired serde remote Self",
        ),
        (
            "#[derive(Debug, WireCodec)] #[serde(tag = \"op\")] enum Synthetic { First }",
            "retired serde tag",
        ),
        (
            "#[derive(Debug)] #[serde(remote = \"Self\")] struct Synthetic;",
            "WireCodec",
        ),
        (
            "impl Serialize for Synthetic { fn serialize(&self) { is_wire_mode(); } }",
            "manual Deserialize",
        ),
        (
            "impl Deserialize for Synthetic { fn deserialize(&self) { is_wire_mode(); } }",
            "manual Serialize",
        ),
    ];
    for (source, missing_half) in fixtures {
        let error = converted_types_from_source(source, "Synthetic")
            .expect_err("an incomplete conversion must fail closed");
        assert!(error.contains("Synthetic"), "{error}");
        assert!(error.contains(missing_half), "{error}");
    }
}

#[test]
fn unrelated_same_name_source_does_not_change_selected_conversion() {
    let selected = "struct Synthetic;";
    let unrelated_derive = "#[derive(WireCodec)] struct Synthetic;";
    assert!(converted_types_from_source(unrelated_derive, "Synthetic")
        .expect("the unrelated source independently matches the derive"));
    let unrelated_macro = "external_enum!(Synthetic => SyntheticWire { Variant = 4 });";
    assert!(converted_types_from_source(unrelated_macro, "Synthetic")
        .expect("the unrelated source independently matches the macro"));

    // Neither same-name derive nor macro in another src/wire file can match this pin.
    let sources = [
        ("src/wire/selected.rs", selected),
        ("src/wire/other_derive.rs", unrelated_derive),
        ("src/wire/other_macro.rs", unrelated_macro),
    ];
    let former_workspace_scan_matches = sources.iter().any(|(path, _)| {
        converted_types_from_sources(&sources, path, "Synthetic")
            .expect("the former scan would inspect each src/wire file")
    });
    assert!(
        former_workspace_scan_matches,
        "the prior cross-file scan must be shown to overmatch"
    );

    let detected = converted_types_from_sources(&sources, "src/wire/selected.rs", "Synthetic")
        .expect("only selected source is considered");
    assert!(
        !detected,
        "same-name derive or macro in unrelated file must not match"
    );
}

#[test]
fn conversion_proofs_are_scoped_to_the_selected_non_test_definition_file() {
    let selected_path = "src/ops/example.rs";
    let complete_pair = "impl Serialize for Synthetic { fn serialize(&self) { is_wire_mode(); } } \
         impl Deserialize for Synthetic { fn deserialize(&self) { is_wire_mode(); } }";
    assert!(converted_types_from_sources(
        &[(selected_path, complete_pair)],
        selected_path,
        "Synthetic"
    )
    .expect("complete selected-file manual pair"));

    let half_pair = "impl Serialize for Synthetic { fn serialize(&self) { is_wire_mode(); } }";
    let error =
        converted_types_from_sources(&[(selected_path, half_pair)], selected_path, "Synthetic")
            .expect_err("incomplete selected-file manual pair");
    assert!(
        error.contains("Synthetic") && error.contains("manual Deserialize"),
        "{error}"
    );

    let cfg_test_pair = format!("#[cfg(test)] mod tests {{ {complete_pair} }}");
    assert!(!converted_types_from_sources(
        &[(selected_path, &cfg_test_pair)],
        selected_path,
        "Synthetic"
    )
    .expect("test-only pair is excluded"));

    let selected_without_proof = "struct Synthetic;";
    let sources = [
        (selected_path, selected_without_proof),
        ("src/ops/other.rs", complete_pair),
    ];
    assert!(
        !converted_types_from_sources(&sources, selected_path, "Synthetic")
            .expect("proof in another same-name file is ignored")
    );
}

#[test]
fn numeric_only_manual_pairs_are_detected_and_named_pairs_are_not() {
    let indexed = "impl Serialize for Synthetic { fn serialize(&self) { serialize_indexed(self); } } \
         impl Deserialize for Synthetic { fn deserialize(&self) { NumericKeys::new(self).deserialize_any(); } }";
    assert!(converted_types_from_source(indexed, "Synthetic").expect("indexed numeric pair"));

    let numeric_record =
        "impl Serialize for Synthetic { fn serialize(&self) { serialize_numeric_record(self); } } \
         impl Deserialize for Synthetic { fn deserialize(&self) { NumericKeys::new(self).deserialize_any(); } }";
    assert!(converted_types_from_source(numeric_record, "Synthetic").expect("numeric record pair"));

    let mirror = "impl Serialize for Synthetic { fn serialize(&self) { let r = __WireCodecRef::of(self); r; } } \
         impl Deserialize for Synthetic { fn deserialize(&self) { self.deserialize_any(); } }";
    assert!(converted_types_from_source(mirror, "Synthetic").expect("mirror ref pair"));

    let serialize_u64 =
        "impl Serialize for Synthetic { fn serialize(&self, s: u8) { s.serialize_u64(1); } } \
         impl Deserialize for Synthetic { fn deserialize(&self) { self.deserialize_any(); } }";
    assert!(converted_types_from_source(serialize_u64, "Synthetic").expect("serialize_u64 pair"));

    let shape = "impl Serialize for Synthetic { fn serialize(&self, serializer: u8) { self.serialize(serializer); } } \
         impl Deserialize for Synthetic { fn deserialize(&self) { self.deserialize_any(); } }";
    assert!(converted_types_from_source(shape, "Synthetic").expect("shape-preserving pair"));

    let refusal = "impl Serialize for Synthetic { fn serialize(&self) { \
         let _ = Err(serde::ser::Error::custom(\"X requires numeric wire encoding\")); } } \
         impl Deserialize for Synthetic { fn deserialize(&self) { \
         let _ = Err(serde::de::Error::custom(\"X requires numeric wire encoding\")); } }";
    assert!(converted_types_from_source(refusal, "Synthetic").expect("numeric refusal pair"));

    let macro_table = "macro_rules! table { (Synthetic) => { \
         impl Serialize for Synthetic { fn serialize(&self) { NumericValue::of(self); } } \
         impl<'de> Deserialize<'de> for Synthetic { fn deserialize(&self) { NumericKeys::new(self).deserialize_any(); } } } } \
         table!(Synthetic);";
    assert!(converted_types_from_source(macro_table, "Synthetic").expect("macro_rules pair"));

    let named = "impl Serialize for Synthetic { fn serialize(&self, s: u8) { \
         s.serialize(\"key\", &self.value); } } \
         impl Deserialize for Synthetic { fn deserialize(&self) { self.deserialize_map(); } }";
    assert!(!converted_types_from_source(named, "Synthetic").expect("named pair stays unconverted"));
}

#[test]
fn adapter_lint_uses_ast_path_filter_and_detects_constructor_forms() {
    for (path, source) in [
        ("ops/example.rs", "fn f(){ IndexedKeys (x); }"),
        ("ops/example.rs", "fn f(){ IndexedKeys { inner: x }; }"),
        (
            "ops/example.rs",
            "use crate::IndexedKeys as K; fn f(){ K(x); }",
        ),
        ("ops/example.rs", "fn f(){ StrictIds::<D>::new(d); }"),
        ("ops/example.rs", "fn f(){ StrictIds::<_>::new(d); }"),
    ] {
        let error = adapter_lint_test_records(&[(path, source)]).expect_err("adapter constructor");
        assert!(error.contains(path), "{error}");
    }
    adapter_lint_test_records(&[(
        "src/wire/codec/example.rs",
        "fn f(){ StrictIds::<D>::new(d); }",
    )])
    .expect("approved codec source");
    adapter_lint_workspace().expect("workspace AST lint passes");
}

#[test]
fn scanner_hook_inventory_matches_exact_production_identities() {
    let corpus = corpus();
    let converted = converted_types(corpus).expect("conversion scan");
    let expected = expected_hooks().expect("checked-in hook identities parse");
    let actual = computed_hooks(corpus, &converted).expect("production hook extraction");
    // The inventory covers unconverted owners only, so it is compared through the gate's own
    // filtered set comparison and not by plain equality with the unfiltered file.
    validate_hook_sets(&expected, &actual, &converted)
        .expect("checked-in hook identities must match production extraction");
    let report = report(corpus).expect("production ledger report validates inventories");
    assert_eq!(report.hooks, actual.len());
}

#[test]
fn removed_hook_identity_reports_exact_missing_row() {
    let expected = BTreeSet::from([("DbRequest".to_string(), "remote".to_string())]);
    let actual = BTreeSet::new();
    let error = validate_hook_sets(&expected, &actual, &BTreeSet::new())
        .expect_err("removed identity must fail");
    assert_eq!(
        error,
        "hooks.txt: missing [DbRequest\tremote]; unexpected []"
    );
}

#[test]
fn deleted_inventory_row_reports_the_computed_hook_as_unexpected() {
    let expected = BTreeSet::new();
    let actual = BTreeSet::from([("DbRequest".to_string(), "remote".to_string())]);
    let error = validate_hook_sets(&expected, &actual, &BTreeSet::new())
        .expect_err("a hook missing from the inventory must fail");
    assert_eq!(
        error,
        "hooks.txt: missing []; unexpected [DbRequest\tremote]"
    );
}

#[test]
fn converted_owner_hook_identity_is_filtered() {
    let expected = BTreeSet::from([("ConvertedType".to_string(), "manual_serialize".to_string())]);
    let actual = BTreeSet::new();
    let converted = BTreeSet::from(["ConvertedType".to_string()]);
    validate_hook_sets(&expected, &actual, &converted).expect("converted owner is excluded");
}

#[test]
fn same_count_hook_swap_reports_both_identities() {
    let expected = BTreeSet::from([("DbRequest".to_string(), "remote".to_string())]);
    let actual = BTreeSet::from([("DbResponse".to_string(), "remote".to_string())]);
    let error = validate_hook_sets(&expected, &actual, &BTreeSet::new())
        .expect_err("same-count identity swap must fail");
    assert_eq!(
        error,
        "hooks.txt: missing [DbRequest\tremote]; unexpected [DbResponse\tremote]"
    );
}

#[test]
fn hook_inventory_parser_requires_sorted_unique_tsv_rows() {
    assert!(parse_hook_inventory("# inventory\n\nDbRequest\tremote\n").is_ok());
    assert!(parse_hook_inventory("DbResponse\tremote\nDbRequest\tremote\n").is_err());
    assert!(parse_hook_inventory("DbRequest\tremote\nDbRequest\tremote\n").is_err());
}

#[test]
fn ledger_report_shape_is_asserted_in_ci() {
    let corpus = corpus();
    let states = statuses().expect("checked-in shards are valid");
    let named = corpus
        .snapshot
        .types
        .iter()
        .filter(|(_, ty)| ty.verdict == "named")
        .map(|(name, _)| name.clone())
        .collect::<BTreeSet<_>>();
    let converted = converted_types(corpus).expect("conversion scan");
    let mut resolved = states.clone();
    for name in &converted {
        resolved.insert(name.clone(), Status::Converted);
    }
    validate_named_set(&named, &resolved).expect("all named entries resolve");

    let pending = states
        .values()
        .filter(|status| matches!(status, Status::Pending { .. }))
        .count();
    for status in states.values() {
        if let Status::Pending { step, .. } = status {
            assert!((3..=7).contains(step), "invalid pending step {step}");
        }
    }

    let report = report(corpus).expect("production ledger report validates all inventories");
    assert_eq!(report.pending_by_step.values().sum::<usize>(), pending);
    assert_eq!(report.covered + report.open, report.containers);
}

#[test]
fn converted_and_classified_states_are_distinct() {
    let states = BTreeMap::from([
        ("Named".to_string(), Status::Classified),
        ("Ghost".to_string(), Status::Converted),
    ]);
    let (covered, highest) = is_covered(&states, &["Named", "Ghost"]).expect("resolved");
    assert!(covered && highest.is_none());
    assert!(is_covered(&states, &["Unlisted"]).is_err());
}

#[test]
fn unsupported_scanner_hooks_fail_closed() {
    let remote = validate_source_fixture(
        "#[serde(remote = \"ForeignType\")] struct RemoteFixture { value: u32 }",
    )
    .expect_err("remote foreign is rejected by the source scanner");
    assert!(
        remote.contains("remote") && remote.contains("RemoteFixture"),
        "{remote}"
    );
    let unknown =
        validate_source_fixture("#[serde(unknown_wire_hook)] struct UnknownFixture { value: u32 }")
            .expect_err("unknown serde key is rejected by the source scanner");
    assert!(unknown.contains("unknown_wire_hook"), "{unknown}");

    let flatten = validate_source_fixture("#[serde(flatten)] struct FlattenFixture { value: u32 }")
        .expect_err("unsupported container hook is rejected by the source scanner");
    assert!(
        flatten.contains("flatten") && flatten.contains("FlattenFixture"),
        "{flatten}"
    );
}
