//! Structured BatchOp pinning test. The snapshot `ops` array is compared with
//! every independent BatchOp variant source: the enum declaration (via the
//! scanner), the production exhaustive matches (`required_access` and
//! `activity_name`), the `batch_op_table!` wire-id table, the shamir-lang
//! ledger declaration-index table (`variant_index.rs`), and the preflight
//! `IDS` wire-id pins. All snapshot reads share the authorization scanner's
//! cached JSON document.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use syn::visit::Visit;

use super::scan::wire_dictionary_scan_authorization::snapshot_json;
use super::scan::wire_dictionary_scan_tests::batch_op_variant_payload_types;

#[derive(Deserialize, Debug, Clone)]
struct BatchOpEntry {
    variant: String,
    keys: Vec<String>,
    payload: String,
}

fn snapshot_path() -> PathBuf {
    super::scan::wire_dictionary_scan_authorization::snapshot_file().expect("wire snapshot path")
}

fn load_ops() -> Vec<BatchOpEntry> {
    let snapshot = snapshot_json().expect("wire snapshot parses");
    let ops = snapshot
        .get("types")
        .and_then(|types| types.get("BatchOp"))
        .and_then(|batch_op| batch_op.get("ops"))
        .cloned()
        .unwrap_or_else(|| {
            panic!(
                "snapshot {} has no BatchOp ops array",
                snapshot_path().display()
            )
        });
    serde_json::from_value(ops).unwrap_or_else(|error| {
        panic!(
            "cannot decode BatchOp ops array from {}: {error}",
            snapshot_path().display()
        )
    })
}

fn scan_batch_op_ops() -> Vec<(String, String)> {
    batch_op_variant_payload_types()
}

fn ledger_key_pairs(ledger: &[(String, usize)]) -> Vec<(String, String)> {
    ledger
        .iter()
        .map(|(variant, index)| (variant.clone(), index.to_string()))
        .collect()
}

fn crate_source_path(relative: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("src")
        .join(relative)
}

fn repo_root() -> Result<PathBuf, String> {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(3)
        .map(Path::to_path_buf)
        .ok_or_else(|| "repository root unavailable above the crate manifest".to_string())
}

fn parse_source(path: &Path) -> Result<syn::File, String> {
    let source = fs::read_to_string(path)
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    syn::parse_file(&source).map_err(|error| format!("cannot parse {}: {error}", path.display()))
}

fn integer_literal(expr: &syn::Expr) -> Option<u64> {
    match expr {
        syn::Expr::Lit(syn::ExprLit {
            lit: syn::Lit::Int(value),
            ..
        }) => value.base10_parse().ok(),
        syn::Expr::Group(group) => integer_literal(&group.expr),
        _ => None,
    }
}

fn batch_op_variant_from_path(path: &syn::Path) -> Option<String> {
    if path.leading_colon.is_some() || path.segments.len() != 2 {
        return None;
    }
    if path.segments[0].ident != "BatchOp" {
        return None;
    }
    let segment = &path.segments[1];
    if !segment.arguments.is_empty() {
        return None;
    }
    Some(segment.ident.to_string())
}

#[derive(Default)]
struct BatchOpPatternVariants {
    names: Vec<String>,
}

fn record_batch_op_path(names: &mut Vec<String>, path: &syn::Path) {
    let Some(name) = batch_op_variant_from_path(path) else {
        return;
    };
    if !names.contains(&name) {
        names.push(name);
    }
}

impl<'ast> Visit<'ast> for BatchOpPatternVariants {
    fn visit_pat(&mut self, pat: &'ast syn::Pat) {
        match pat {
            syn::Pat::Path(path) if path.qself.is_none() => {
                record_batch_op_path(&mut self.names, &path.path)
            }
            syn::Pat::TupleStruct(tuple) if tuple.qself.is_none() => {
                record_batch_op_path(&mut self.names, &tuple.path)
            }
            _ => {}
        }
        syn::visit::visit_pat(self, pat);
    }
}

fn production_match_variants(relative: &str) -> Result<Vec<String>, String> {
    let path = crate_source_path(relative);
    let ast = parse_source(&path)?;
    let mut collector = BatchOpPatternVariants::default();
    collector.visit_file(&ast);
    if collector.names.is_empty() {
        return Err(format!(
            "{}: no BatchOp variant patterns found — the exhaustive match source moved; update the scan pin",
            path.display()
        ));
    }
    Ok(collector.names)
}

/// `BatchOp` is `#[non_exhaustive]`, so a table outside its crate needs one
/// wildcard. Only the one that answers the sentinel is allowed: it can never
/// pass for a variant's index.
fn is_sentinel_arm(arm: &syn::Arm) -> bool {
    matches!(arm.pat, syn::Pat::Wild(_))
        && matches!(&*arm.body, syn::Expr::Path(body) if body.path.is_ident("UNKNOWN_VARIANT_INDEX"))
}

fn variant_index_rows(block: &syn::Block, path: &Path) -> Result<Vec<(String, usize)>, String> {
    let mut rows = Vec::new();
    for statement in &block.stmts {
        let syn::Stmt::Expr(syn::Expr::Match(expr_match), _) = statement else {
            continue;
        };
        for arm in &expr_match.arms {
            if is_sentinel_arm(arm) {
                continue;
            }
            let syn::Pat::TupleStruct(pattern) = &arm.pat else {
                return Err(format!(
                    "{}: variant_index arm is not a BatchOp newtype pattern",
                    path.display()
                ));
            };
            let variant = batch_op_variant_from_path(&pattern.path).ok_or_else(|| {
                format!(
                    "{}: variant_index arm does not name a BatchOp variant",
                    path.display()
                )
            })?;
            let index = integer_literal(&arm.body)
                .and_then(|value| usize::try_from(value).ok())
                .ok_or_else(|| {
                    format!(
                        "{}: variant_index arm for `{variant}` has no integer index",
                        path.display()
                    )
                })?;
            rows.push((variant, index));
        }
    }
    if rows.is_empty() {
        return Err(format!(
            "{}: variant_index has no match arms",
            path.display()
        ));
    }
    Ok(rows)
}

fn lang_ledger_variant_index() -> Result<(Vec<(String, usize)>, usize), String> {
    let path = repo_root()?.join("crates/wasm/shamir-lang/tests/ledger/variant_index.rs");
    let ast = parse_source(&path)?;
    let mut count = None;
    let mut rows = None;
    for item in &ast.items {
        match item {
            syn::Item::Const(item_const) if item_const.ident == "VARIANT_COUNT" => {
                let value = integer_literal(&item_const.expr)
                    .and_then(|value| usize::try_from(value).ok())
                    .ok_or_else(|| {
                        format!(
                            "{}: VARIANT_COUNT is not an integer literal",
                            path.display()
                        )
                    })?;
                count = Some(value);
            }
            syn::Item::Fn(function) if function.sig.ident == "variant_index" => {
                rows = Some(variant_index_rows(&function.block, &path)?);
            }
            _ => {}
        }
    }
    let count = count.ok_or_else(|| {
        format!(
            "{}: no VARIANT_COUNT constant — the BatchOp variant count pin is missing",
            path.display()
        )
    })?;
    let rows = rows.ok_or_else(|| {
        format!(
            "{}: no variant_index function — the BatchOp index table is missing",
            path.display()
        )
    })?;
    Ok((rows, count))
}

/// The numeric `{id: payload}` table of `batch_op_table!` in
/// `ops/batch/ops/batch_op.rs`: the wire id of every `BatchOp` variant —
/// the authority for the discriminator keys (retired numbers are never
/// reused, so ids survive declaration-order shifts).
fn batch_op_table_wire_ids() -> Result<Vec<(String, usize)>, String> {
    let path = crate_source_path("ops/batch/ops/batch_op.rs");
    let ast = parse_source(&path)?;
    for item in &ast.items {
        let syn::Item::Macro(item_macro) = item else {
            continue;
        };
        if !item_macro.mac.path.is_ident("batch_op_table") {
            continue;
        }
        let mut rows: Vec<(String, usize)> = Vec::new();
        // The crate has no direct `proc_macro2` dependency, so the macro
        // body is walked through the `syn::buffer::Cursor` API exactly like
        // the ledger's codec evidence. The buffer must be bound to a local:
        // `begin()` borrows it, so chaining `new2(..).begin()` would drop
        // the temporary and leave `cursor` borrowing a dead value.
        let buffer = syn::buffer::TokenBuffer::new2(item_macro.mac.tokens.clone());
        let mut cursor = buffer.begin();
        while !cursor.eof() {
            // Each arm is `<id> => Variant ( Payload ) [@ wire],` with the
            // separator comma optional on the last arm.
            let (literal, rest) = cursor.literal().ok_or_else(|| {
                format!(
                    "{}: batch_op_table arm does not start with a numeric id",
                    path.display()
                )
            })?;
            let id: usize = literal.to_string().parse().map_err(|_| {
                format!(
                    "{}: batch_op_table id `{}` is not a number",
                    path.display(),
                    literal
                )
            })?;
            // `=>` is two distinct joint `Punct`s in a token stream: `=` then `>`.
            let (equals, rest) = rest
                .punct()
                .ok_or_else(|| format!("{}: arm {id} has no =>", path.display()))?;
            if equals.as_char() != '=' {
                return Err(format!("{}: arm {id} has no =>", path.display()));
            }
            let (greater, rest) = rest
                .punct()
                .ok_or_else(|| format!("{}: arm {id} has no =>", path.display()))?;
            if greater.as_char() != '>' {
                return Err(format!("{}: arm {id} has no =>", path.display()));
            }
            let (variant, rest) = rest
                .ident()
                .ok_or_else(|| format!("{}: arm {id} names no variant", path.display()))?;
            let mut rest = rest;
            if let Some((_inside, delimiter, _span, after)) = rest.any_group() {
                if format!("{delimiter:?}") != "Parenthesis" {
                    return Err(format!(
                        "{}: arm {id} payload is not parenthesized",
                        path.display()
                    ));
                }
                rest = after;
            }
            if let Some((at, after)) = rest.punct() {
                if at.as_char() == '@' {
                    let (_wire, after_wire) = after
                        .ident()
                        .ok_or_else(|| format!("{}: arm {id} has a bare @", path.display()))?;
                    rest = after_wire;
                }
            }
            if let Some((comma, after)) = rest.punct() {
                if comma.as_char() == ',' {
                    rest = after;
                }
            }
            cursor = rest;
            rows.push((variant.to_string(), id));
        }
        if rows.is_empty() {
            return Err(format!("{}: batch_op_table pins no ids", path.display()));
        }
        return Ok(rows);
    }
    Err(format!(
        "{}: no batch_op_table invocation — the wire-id table moved",
        path.display()
    ))
}

fn snake_to_variant(suffix: &str) -> String {
    let mut out = String::new();
    for part in suffix.split('_') {
        let mut chars = part.chars();
        if let Some(first) = chars.next() {
            out.extend(first.to_uppercase());
            out.push_str(chars.as_str());
        }
    }
    out
}

fn numeric_caps_batch_op_ids() -> Result<Vec<(String, u64)>, String> {
    let path = crate_source_path("wire/preflight/numeric_caps.rs");
    let ast = parse_source(&path)?;
    for item in &ast.items {
        let syn::Item::Const(item_const) = item else {
            continue;
        };
        if item_const.ident != "IDS" {
            continue;
        }
        let syn::Expr::Struct(table) = item_const.expr.as_ref() else {
            return Err(format!("{}: IDS is not a struct literal", path.display()));
        };
        let mut pins = Vec::new();
        for field in &table.fields {
            let syn::Member::Named(name) = &field.member else {
                return Err(format!("{}: IDS has a positional field", path.display()));
            };
            let field_name = name.to_string();
            let Some(suffix) = field_name.strip_prefix("batch_op_") else {
                continue;
            };
            let value = integer_literal(&field.expr).ok_or_else(|| {
                format!(
                    "{}: IDS.{field_name} is not an integer literal",
                    path.display()
                )
            })?;
            pins.push((snake_to_variant(suffix), value));
        }
        if pins.is_empty() {
            return Err(format!(
                "{}: IDS pins no BatchOp declaration indices — scanner is broken",
                path.display()
            ));
        }
        return Ok(pins);
    }
    Err(format!("{}: no IDS constant found", path.display()))
}

fn compare_batch_op_ops(
    scan_ops: &[(String, String)],
    json_ops: &[BatchOpEntry],
    key_pairs: &[(String, String)],
) -> Result<(), String> {
    if json_ops.len() != scan_ops.len() {
        return Err(format!(
            "wire type BatchOp ops array length: expected {} (declaration order), actual {} — protocol version change required",
            scan_ops.len(),
            json_ops.len()
        ));
    }
    for (index, ((scan_variant, scan_payload), entry)) in scan_ops.iter().zip(json_ops).enumerate()
    {
        if &entry.variant != scan_variant || entry.payload != *scan_payload {
            return Err(format!(
                "wire type BatchOp ops entry #{index}: expected (variant `{scan_variant}`, payload `{scan_payload}`), actual (variant `{}`, payload `{}`) — protocol version change required",
                entry.variant, entry.payload
            ));
        }
    }

    let key_by_variant: BTreeMap<&str, &str> = key_pairs
        .iter()
        .map(|(variant, key)| (variant.as_str(), key.as_str()))
        .collect();
    if key_pairs.len() != key_by_variant.len() {
        return Err(format!(
            "wire type BatchOp: discriminator index table declares {} rows but only {} distinct variants — duplicate variants — protocol version change required",
            key_pairs.len(),
            key_by_variant.len()
        ));
    }
    for entry in json_ops {
        let expected = key_by_variant.get(entry.variant.as_str()).ok_or_else(|| {
            format!(
                "wire type BatchOp ops entry (`{}`): no discriminator index row declares this variant — protocol version change required",
                entry.variant
            )
        })?;
        if entry.keys.len() != 1 || &entry.keys[0] != expected {
            return Err(format!(
                "wire type BatchOp ops entry (`{}`) discriminator keys: expected [\"{expected}\"] from the BatchOp discriminator index, actual {:?} — protocol version change required",
                entry.variant, entry.keys
            ));
        }
    }
    for (variant, _) in key_pairs {
        if !json_ops.iter().any(|entry| &entry.variant == variant) {
            return Err(format!(
                "wire type BatchOp: discriminator index row `{variant}` has no ops-array entry — protocol version change required"
            ));
        }
    }
    Ok(())
}

fn compare_variant_names(
    source: &str,
    expected: &[String],
    actual: &[String],
) -> Result<(), String> {
    let expected_set: BTreeSet<&str> = expected.iter().map(String::as_str).collect();
    let mut seen = BTreeSet::new();
    for name in actual {
        if !seen.insert(name.as_str()) {
            return Err(format!(
                "{source}: variant `{name}` is listed more than once — protocol version change required"
            ));
        }
        if !expected_set.contains(name.as_str()) {
            return Err(format!(
                "{source}: lists `{name}` which is not a BatchOp enum variant — protocol version change required"
            ));
        }
    }
    for name in expected {
        if !seen.contains(name.as_str()) {
            return Err(format!(
                "{source}: missing BatchOp variant `{name}` declared by the enum — protocol version change required"
            ));
        }
    }
    Ok(())
}

fn compare_variant_indices(
    source: &str,
    expected: &[String],
    actual: &[(String, usize)],
    declared_count: usize,
) -> Result<(), String> {
    let mut seen = BTreeSet::new();
    for (variant, index) in actual {
        if !seen.insert(variant.as_str()) {
            return Err(format!(
                "{source}: variant `{variant}` is listed more than once — protocol version change required"
            ));
        }
        let Some(expected_index) = expected.iter().position(|name| name == variant) else {
            return Err(format!(
                "{source}: lists `{variant}` which is not a BatchOp enum variant — protocol version change required"
            ));
        };
        if *index != expected_index {
            return Err(format!(
                "{source}: `{variant}` is indexed {index} but the BatchOp enum declares it at {expected_index} — protocol version change required"
            ));
        }
    }
    for variant in expected {
        if !seen.contains(variant.as_str()) {
            return Err(format!(
                "{source}: no index row for BatchOp variant `{variant}` — protocol version change required"
            ));
        }
    }
    if actual.len() != expected.len() {
        return Err(format!(
            "{source}: variant table has {} rows but the BatchOp enum declares {} variants — protocol version change required",
            actual.len(),
            expected.len()
        ));
    }
    if declared_count != expected.len() {
        return Err(format!(
            "{source}: VARIANT_COUNT is {declared_count} but the BatchOp enum declares {} variants — protocol version change required",
            expected.len()
        ));
    }
    Ok(())
}

fn compare_numeric_pins(
    source: &str,
    expected: &[(String, usize)],
    actual: &[(String, u64)],
) -> Result<(), String> {
    if actual.is_empty() {
        return Err(format!(
            "{source}: no BatchOp wire-id pins found — scanner is broken"
        ));
    }
    for (variant, value) in actual {
        let Some(expected_id) = expected
            .iter()
            .find(|(name, _)| name == variant)
            .map(|(_, id)| *id)
        else {
            return Err(format!(
                "{source}: pins `{variant}` which is not a BatchOp enum variant — protocol version change required"
            ));
        };
        let expected_key = u64::try_from(expected_id)
            .map_err(|_| format!("{source}: wire id {expected_id} exceeds u64"))?;
        if *value != expected_key {
            return Err(format!(
                "{source}: pins `{variant}` to {value} but the batch_op_table assigns it wire id {expected_key} — protocol version change required"
            ));
        }
    }
    Ok(())
}

fn verify_batch_op_sources(
    scan_ops: &[(String, String)],
    json_ops: &[BatchOpEntry],
    classify: &[String],
    activity: &[String],
    wire_ids: &[(String, usize)],
    (ledger, ledger_count): (&[(String, usize)], usize),
    pins: &[(String, u64)],
) -> Result<(), String> {
    let enum_names: Vec<String> = scan_ops
        .iter()
        .map(|(variant, _)| variant.clone())
        .collect();
    compare_batch_op_ops(scan_ops, json_ops, &ledger_key_pairs(wire_ids))?;
    compare_variant_names(
        "production exhaustive match in ops/batch/core/batch_op_classify.rs",
        &enum_names,
        classify,
    )?;
    compare_variant_names(
        "production exhaustive match in admin/activity/op_name.rs",
        &enum_names,
        activity,
    )?;
    compare_variant_indices(
        "crates/wasm/shamir-lang/tests/ledger/variant_index.rs",
        &enum_names,
        ledger,
        ledger_count,
    )?;
    compare_numeric_pins("src/wire/preflight/numeric_caps.rs IDS", wire_ids, pins)?;
    Ok(())
}

#[test]
fn batchop_ops_array_matches_every_variant_source() {
    let scan_ops = scan_batch_op_ops();
    let json_ops = load_ops();
    let (ledger, ledger_count) =
        lang_ledger_variant_index().unwrap_or_else(|error| panic!("{error}"));
    let wire_ids = batch_op_table_wire_ids().unwrap_or_else(|error| panic!("{error}"));
    let classify = production_match_variants("ops/batch/core/batch_op_classify.rs")
        .unwrap_or_else(|error| panic!("{error}"));
    let activity = production_match_variants("admin/activity/op_name.rs")
        .unwrap_or_else(|error| panic!("{error}"));
    let pins = numeric_caps_batch_op_ids().unwrap_or_else(|error| panic!("{error}"));
    verify_batch_op_sources(
        &scan_ops,
        &json_ops,
        &classify,
        &activity,
        &wire_ids,
        (&ledger, ledger_count),
        &pins,
    )
    .unwrap_or_else(|error| panic!("{error}"));
}

#[test]
fn batchop_compare_is_non_vacuous() {
    let scan_ops = scan_batch_op_ops();
    let json_ops = load_ops();
    assert_eq!(json_ops.len(), scan_ops.len());
    assert!(
        json_ops.len() > 50,
        "BatchOp ops array is implausibly small"
    );

    let (ledger, ledger_count) =
        lang_ledger_variant_index().unwrap_or_else(|error| panic!("{error}"));
    assert!(
        !ledger.is_empty() && ledger.len() <= ledger_count,
        "the ledger index table must be non-empty and within VARIANT_COUNT"
    );
    let wire_ids = batch_op_table_wire_ids().unwrap_or_else(|error| panic!("{error}"));
    let key_pairs = ledger_key_pairs(&wire_ids);

    let mut mutated = json_ops.clone();
    let flip = mutated[0].keys[0].clone();
    mutated[0].keys[0] = format!("{flip}-mutated");
    let error = compare_batch_op_ops(&scan_ops, &mutated, &key_pairs)
        .expect_err("a mutated discriminator key must fail the compare");
    assert!(
        error.contains("protocol version change required") && error.contains(&mutated[0].variant),
        "mutation failure must name the entry, got: {error}"
    );

    let mut mutated_keys = key_pairs.clone();
    let flip_index = mutated_keys[0].1.clone();
    mutated_keys[0].1 = format!("{flip_index}-mutated");
    let error = compare_batch_op_ops(&scan_ops, &json_ops, &mutated_keys)
        .expect_err("a mutated discriminator index must fail the compare");
    assert!(
        error.contains("protocol version change required") && error.contains(&json_ops[0].variant),
        "index failure must name the entry, got: {error}"
    );

    let mut truncated = json_ops;
    truncated.pop();
    assert!(compare_batch_op_ops(&scan_ops, &truncated, &key_pairs).is_err());
}

#[test]
fn batchop_source_drift_is_rejected_for_every_source() {
    let scan_ops = vec![
        ("Read".to_string(), "ReadQuery".to_string()),
        ("Insert".to_string(), "InsertOp".to_string()),
        ("Write".to_string(), "UpdateOp".to_string()),
    ];
    let json_ops = vec![
        BatchOpEntry {
            variant: "Read".to_string(),
            keys: vec!["0".to_string()],
            payload: "ReadQuery".to_string(),
        },
        BatchOpEntry {
            variant: "Insert".to_string(),
            keys: vec!["1".to_string()],
            payload: "InsertOp".to_string(),
        },
        BatchOpEntry {
            variant: "Write".to_string(),
            keys: vec!["2".to_string()],
            payload: "UpdateOp".to_string(),
        },
    ];
    let classify = vec![
        "Read".to_string(),
        "Insert".to_string(),
        "Write".to_string(),
    ];
    let activity = classify.clone();
    let ledger = vec![
        ("Read".to_string(), 0usize),
        ("Insert".to_string(), 1usize),
        ("Write".to_string(), 2usize),
    ];
    let pins = vec![("Insert".to_string(), 1u64)];
    let wire_ids = vec![
        ("Read".to_string(), 0usize),
        ("Insert".to_string(), 1usize),
        ("Write".to_string(), 2usize),
    ];

    verify_batch_op_sources(
        &scan_ops,
        &json_ops,
        &classify,
        &activity,
        &wire_ids,
        (&ledger, ledger.len()),
        &pins,
    )
    .expect("synthetic BatchOp sources agree");

    let mut drifted_classify = classify.clone();
    drifted_classify.push("Ghost".to_string());
    let error = verify_batch_op_sources(
        &scan_ops,
        &json_ops,
        &drifted_classify,
        &activity,
        &wire_ids,
        (&ledger, ledger.len()),
        &pins,
    )
    .expect_err("a variant added to the classification match alone must fail");
    assert!(
        error.contains("Ghost") && error.contains("protocol version change required"),
        "classification drift must name the variant, got: {error}"
    );

    let mut drifted_activity = activity.clone();
    drifted_activity.push("Ghost".to_string());
    let error = verify_batch_op_sources(
        &scan_ops,
        &json_ops,
        &classify,
        &drifted_activity,
        &wire_ids,
        (&ledger, ledger.len()),
        &pins,
    )
    .expect_err("a variant added to the activity match alone must fail");
    assert!(
        error.contains("Ghost") && error.contains("protocol version change required"),
        "activity drift must name the variant, got: {error}"
    );

    let mut drifted_ledger = ledger.clone();
    drifted_ledger.push(("Ghost".to_string(), 3usize));
    let error = verify_batch_op_sources(
        &scan_ops,
        &json_ops,
        &classify,
        &activity,
        &wire_ids,
        (&drifted_ledger, drifted_ledger.len()),
        &pins,
    )
    .expect_err("a variant added to the ledger index table alone must fail");
    assert!(
        error.contains("Ghost") && error.contains("protocol version change required"),
        "ledger drift must name the variant, got: {error}"
    );

    let mut reindexed_ledger = ledger.clone();
    reindexed_ledger[1].1 = 5;
    let error = verify_batch_op_sources(
        &scan_ops,
        &json_ops,
        &classify,
        &activity,
        &wire_ids,
        (&reindexed_ledger, ledger.len()),
        &pins,
    )
    .expect_err("a moved ledger index alone must fail");
    assert!(
        error.contains("Insert") && error.contains("protocol version change required"),
        "ledger index drift must name the variant, got: {error}"
    );

    let error = verify_batch_op_sources(
        &scan_ops,
        &json_ops,
        &classify,
        &activity,
        &wire_ids,
        (&ledger, ledger.len() + 1),
        &pins,
    )
    .expect_err("a moved VARIANT_COUNT alone must fail");
    assert!(
        error.contains("VARIANT_COUNT") && error.contains("protocol version change required"),
        "count drift must name VARIANT_COUNT, got: {error}"
    );

    let mut drifted_json = json_ops.clone();
    drifted_json.push(BatchOpEntry {
        variant: "Ghost".to_string(),
        keys: vec!["3".to_string()],
        payload: "UpdateOp".to_string(),
    });
    let error = verify_batch_op_sources(
        &scan_ops,
        &drifted_json,
        &classify,
        &activity,
        &wire_ids,
        (&ledger, ledger.len()),
        &pins,
    )
    .expect_err("a variant added to the snapshot alone must fail");
    assert!(
        error.contains("protocol version change required"),
        "{error}"
    );

    let mut drifted_keys = json_ops.clone();
    drifted_keys[0].keys[0] = "9".to_string();
    let error = verify_batch_op_sources(
        &scan_ops,
        &drifted_keys,
        &classify,
        &activity,
        &wire_ids,
        (&ledger, ledger.len()),
        &pins,
    )
    .expect_err("a moved snapshot key alone must fail");
    assert!(
        error.contains("Read") && error.contains("protocol version change required"),
        "snapshot key drift must name the variant, got: {error}"
    );

    let mut drifted_pins = pins.clone();
    drifted_pins[0].1 = 9;
    let error = verify_batch_op_sources(
        &scan_ops,
        &json_ops,
        &classify,
        &activity,
        &wire_ids,
        (&ledger, ledger.len()),
        &drifted_pins,
    )
    .expect_err("a moved preflight wire-id pin alone must fail");
    assert!(
        error.contains("Insert") && error.contains("protocol version change required"),
        "preflight pin drift must name the variant, got: {error}"
    );

    let mut drifted_scan = scan_ops.clone();
    drifted_scan.push(("Ghost".to_string(), "UpdateOp".to_string()));
    let error = verify_batch_op_sources(
        &drifted_scan,
        &json_ops,
        &classify,
        &activity,
        &wire_ids,
        (&ledger, ledger.len()),
        &pins,
    )
    .expect_err("a variant declared by the enum alone must fail");
    assert!(
        error.contains("protocol version change required"),
        "{error}"
    );
}

#[test]
fn only_the_sentinel_wildcard_is_skipped_in_the_index_table() {
    let rows = |fallback: &str| {
        let source = format!("{{ match op {{ BatchOp::Read(_) => 0, _ => {fallback}, }} }}");
        let block: syn::Block = syn::parse_str(&source).expect("synthetic table parses");
        variant_index_rows(&block, Path::new("synthetic"))
    };
    assert_eq!(
        rows("UNKNOWN_VARIANT_INDEX").expect("the sentinel arm is skipped"),
        vec![("Read".to_string(), 0)]
    );
    assert!(rows("0").is_err(), "a wildcard naming an index must fail");
}
