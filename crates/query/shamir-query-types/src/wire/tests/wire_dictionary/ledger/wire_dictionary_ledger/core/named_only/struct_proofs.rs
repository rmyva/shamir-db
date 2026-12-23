//! Plain-struct drift proofs (moved from the former `core/named_only.rs`),
//! extended with the local-`Fields` mirror check for types classified as
//! `SourceImplKind::DerivedSerializeManualDeserialize`.

use syn::visit::Visit;

use crate::wire::tests::wire_dictionary::ledger::wire_dictionary_ledger::core::status::PLAIN_STRUCT_DRIFT_PROOFS;
use crate::wire::tests::wire_dictionary::scan::wire_dictionary_scan_tests::Corpus;
use crate::wire::tests::wire_dictionary::scan::wire_dictionary_scan_typegraph::{
    snapshot_path_for, source_impl_kind_at, SourceImplKind,
};

use super::attr_utils::{expr_attrs, impl_item_attrs, item_attrs};
use super::codec_evidence::{repository_root, tracked_test_file, validate_codec_call_evidence};

pub(in crate::wire::tests::wire_dictionary) fn validate_plain_struct_drift_proof_evidence(
    name: &str,
    test_path: &str,
    snapshot_kind: &str,
    source_kind: SourceImplKind,
    tracked: bool,
    test_text: Option<&str>,
    source_text: Option<&str>,
) -> Result<(), String> {
    if snapshot_kind != "struct" {
        return Err(format!(
            "plain-struct drift proof {name} requires snapshot kind struct"
        ));
    }
    match source_kind {
        SourceImplKind::PlainDerived => {}
        SourceImplKind::DerivedSerializeManualDeserialize => {
            // The real drift proof for this shape: the type's pinned source
            // must call exactly one decoded mirror struct via
            // `<Mirror>::deserialize(...)` inside the `deserialize` method of
            // `impl Deserialize for <Type>`, that mirror must be a unique
            // production declaration deriving `Deserialize`, and its
            // field-name sequence must equal the type's own, in order.
            let source = source_text.ok_or_else(|| {
                format!(
                    "plain-struct drift proof {name} with a derived Serialize and a manual Deserialize impl requires its pinned definition source"
                )
            })?;
            validate_local_fields_mirror(source, name)?;
        }
        _ => {
            return Err(format!(
                "plain-struct drift proof {name} requires plain-derived source"
            ))
        }
    }
    if !tracked {
        return Err(format!(
            "plain-struct drift proof {name} test path {test_path} is not tracked"
        ));
    }
    let text = test_text.ok_or_else(|| {
        format!("plain-struct drift proof {name} test path {test_path} is missing")
    })?;
    validate_codec_call_evidence("plain-struct", name, test_path, text)
}

/// Local DIRECT-item `cfg(test)` predicate for production scanning: only an
/// explicit `#[cfg(test)]` attribute hides an item or module/impl entirely.
/// `#[cfg_attr(test, derive(Deserialize))]` gates only its NESTED attribute —
/// the decorated struct stays a production declaration — so the shared
/// `attr_utils::is_cfg_test` (which also classifies `cfg_attr` predicates as
/// gates) must NOT be used for this item-level distinction.
fn item_is_cfg_test(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().any(|attr| {
        attr.path().is_ident("cfg")
            && attr
                .parse_args::<syn::Meta>()
                .is_ok_and(|meta| matches!(meta, syn::Meta::Path(ref p) if p.is_ident("test")))
    })
}

/// Does `attrs` introduce a PRODUCTION (non-test-gated) `Deserialize` derive?
/// `#[cfg_attr(test, derive(Deserialize))]` does NOT count; any other
/// `cfg_attr` predicate does. Local to this module on purpose: the shared
/// `attr_utils::has_derive` counts test-gated derives, which the mirror
/// identification rule must not.
fn production_derives_deserialize(attrs: &[syn::Attribute]) -> Result<bool, syn::Error> {
    fn derive_in_meta(meta: &syn::Meta) -> Result<bool, syn::Error> {
        let syn::Meta::List(list) = meta else {
            return Ok(false);
        };
        if !list.path.is_ident("derive") {
            return Ok(false);
        }
        let paths = list.parse_args_with(
            syn::punctuated::Punctuated::<syn::Path, syn::Token![,]>::parse_terminated,
        )?;
        Ok(paths.iter().any(|path| {
            path.segments
                .last()
                .is_some_and(|segment| segment.ident == "Deserialize")
        }))
    }
    let mut found = false;
    for attr in attrs {
        if attr.path().is_ident("derive") {
            // `#[derive(Debug, Deserialize)]` and similar multi-derive
            // payloads are NOT one `syn::Meta`: parse the comma-separated
            // path list so multi-path derives never fail as trailing tokens.
            let paths = attr.parse_args_with(
                syn::punctuated::Punctuated::<syn::Path, syn::Token![,]>::parse_terminated,
            )?;
            found |= paths.iter().any(|path| {
                path.segments
                    .last()
                    .is_some_and(|segment| segment.ident == "Deserialize")
            });
        } else if attr.path().is_ident("cfg_attr") {
            let metas = attr.parse_args_with(
                syn::punctuated::Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated,
            )?;
            // Direct cfg(test) gate: the nested derive is test-only.
            let gated_on_test = metas
                .first()
                .is_some_and(|meta| matches!(meta, syn::Meta::Path(p) if p.is_ident("test")));
            if gated_on_test {
                continue;
            }
            for nested in metas.iter().skip(1) {
                found |= derive_in_meta(nested)?;
            }
        }
    }
    Ok(found)
}

/// Field-level positional sequence analysis: report ALL differences of the
/// resolved mirror against the type's own field-name sequence, using proper
/// positional alignment (longest-common-subsequence), 1-based positions and
/// field NAMES in the user-facing diagnostics:
/// * a one-field insertion in the middle reports the mirror's EXTRA field at
///   its mirror position (never misreported as a removal);
/// * a one-field removal reports the MISSING field at its type position;
/// * a pure permutation (swap) reports the different order, naming every
///   displaced position with both field names.
fn mirror_sequence_diff(
    name: &str,
    mirror: &str,
    expected: &[String],
    actual: &[String],
) -> Option<String> {
    if expected == actual {
        return None;
    }
    // Pure order difference: same fields, same length, different sequence.
    if expected.len() == actual.len() {
        let mut sorted_expected = expected.to_vec();
        let mut sorted_actual = actual.to_vec();
        sorted_expected.sort();
        sorted_actual.sort();
        if sorted_expected == sorted_actual {
            let displaced: Vec<String> = expected
                .iter()
                .zip(actual.iter())
                .enumerate()
                .filter(|(_, (expected_field, actual_field))| expected_field != actual_field)
                .map(|(index, (expected_field, actual_field))| {
                    format!(
                        "field {} is `{actual_field}` in the mirror but `{expected_field}` on {name}",
                        index + 1
                    )
                })
                .collect();
            return Some(format!(
                "plain-struct drift proof {name}: the mirror struct `{mirror}` declares the fields in a different order: {}",
                displaced.join("; ")
            ));
        }
    }
    // Positional LCS diff for insertions and removals. `lcs[i][j]` is the
    // LCS length of expected[i..] vs actual[j..]; on ties prefer the
    // REMOVAL side so a middle insertion is never reported as a removal
    // (and vice versa) by a one-sided positional comparison.
    let n = expected.len();
    let m = actual.len();
    let mut lcs = vec![vec![0usize; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            lcs[i][j] = if expected[i] == actual[j] {
                lcs[i + 1][j + 1] + 1
            } else {
                lcs[i + 1][j].max(lcs[i][j + 1])
            };
        }
    }
    let mut differences = Vec::new();
    let mut i = 0;
    let mut j = 0;
    while i < n || j < m {
        if i < n && j < m && expected[i] == actual[j] {
            i += 1;
            j += 1;
        } else if j < m && (i == n || lcs[i + 1][j] < lcs[i][j + 1]) {
            differences.push(format!(
                "the mirror struct `{mirror}` carries the extra field `{}` at position {}, which {name} does not declare",
                actual[j],
                j + 1
            ));
            j += 1;
        } else {
            differences.push(format!(
                "field `{}` (position {}) is missing from the mirror struct `{mirror}`",
                expected[i],
                i + 1
            ));
            i += 1;
        }
    }
    Some(format!(
        "plain-struct drift proof {name}: the mirror struct `{mirror}` does not match the field sequence of {name}: {}",
        differences.join("; ")
    ))
}

/// Every PRODUCTION (non-`cfg(test)`) struct declaration in the pinned file,
/// keyed by name, with each declaration's field-name sequence (and whether it
/// uses named fields at all) plus whether ANY production declaration derives
/// `Deserialize` (test-gated `cfg_attr(test, derive(...))` does not count).
#[derive(Default)]
struct ProductionStructScan {
    structs: std::collections::BTreeMap<String, Vec<(bool, Vec<String>)>>,
    derives_deserialize: std::collections::BTreeMap<String, bool>,
    errors: Vec<String>,
}

impl ProductionStructScan {
    fn record(&mut self, item: &syn::ItemStruct) {
        let unnamed_fields = item.fields.iter().any(|field| field.ident.is_none());
        let fields: Vec<String> = item
            .fields
            .iter()
            .filter_map(|field| field.ident.as_ref().map(|ident| ident.to_string()))
            .collect();
        self.structs
            .entry(item.ident.to_string())
            .or_default()
            .push((unnamed_fields, fields));
        match production_derives_deserialize(&item.attrs) {
            Ok(derives) => {
                *self
                    .derives_deserialize
                    .entry(item.ident.to_string())
                    .or_default() |= derives;
            }
            Err(error) => self.errors.push(error.to_string()),
        }
    }
}

impl<'ast> Visit<'ast> for ProductionStructScan {
    fn visit_item_mod(&mut self, item: &'ast syn::ItemMod) {
        if item_is_cfg_test(&item.attrs) {
            return;
        }
        syn::visit::visit_item_mod(self, item);
    }

    fn visit_item(&mut self, node: &'ast syn::Item) {
        if !item_is_cfg_test(item_attrs(node)) {
            syn::visit::visit_item(self, node);
        }
    }

    fn visit_item_struct(&mut self, item: &'ast syn::ItemStruct) {
        if item_is_cfg_test(&item.attrs) {
            return;
        }
        self.record(item);
    }
}

/// Finds the explicit decoded-mirror call `<Mirror>::deserialize(...)`
/// inside the `deserialize` method of `impl Deserialize for <type>`.
/// `cfg(test)`-gated impls, methods and statements are invisible.
struct DecodeTargetFinder<'a> {
    type_name: &'a str,
    targets: Vec<String>,
    in_matching_impl: bool,
    in_deserialize_fn: bool,
}

impl DecodeTargetFinder<'_> {
    fn record_call(&mut self, path: &syn::Path) {
        if path.segments.len() != 2 {
            return;
        }
        let target = &path.segments[0].ident;
        let method = &path.segments[1].ident;
        if method == "deserialize" && !self.targets.iter().any(|seen| seen == &target.to_string()) {
            self.targets.push(target.to_string());
        }
    }
}

impl<'ast> Visit<'ast> for DecodeTargetFinder<'_> {
    fn visit_item_impl(&mut self, item: &'ast syn::ItemImpl) {
        if item_is_cfg_test(&item.attrs) {
            return;
        }
        let matches = match item.self_ty.as_ref() {
            syn::Type::Path(type_path) => type_path
                .path
                .segments
                .last()
                .is_some_and(|segment| segment.ident == self.type_name),
            _ => false,
        } && item.trait_.as_ref().is_some_and(|(_, trait_path, _)| {
            trait_path
                .segments
                .last()
                .is_some_and(|segment| segment.ident == "Deserialize")
        });
        let previous = self.in_matching_impl;
        self.in_matching_impl = matches;
        syn::visit::visit_item_impl(self, item);
        self.in_matching_impl = previous;
    }

    fn visit_impl_item(&mut self, node: &'ast syn::ImplItem) {
        if !item_is_cfg_test(impl_item_attrs(node)) {
            syn::visit::visit_impl_item(self, node);
        }
    }

    fn visit_impl_item_fn(&mut self, item: &'ast syn::ImplItemFn) {
        if !self.in_matching_impl || item_is_cfg_test(&item.attrs) {
            return;
        }
        let previous = self.in_deserialize_fn;
        self.in_deserialize_fn = item.sig.ident == "deserialize";
        syn::visit::visit_impl_item_fn(self, item);
        self.in_deserialize_fn = previous;
    }

    fn visit_item(&mut self, node: &'ast syn::Item) {
        if !item_is_cfg_test(item_attrs(node)) {
            syn::visit::visit_item(self, node);
        }
    }

    fn visit_stmt(&mut self, node: &'ast syn::Stmt) {
        let attrs = match node {
            syn::Stmt::Local(local) => Some(local.attrs.as_slice()),
            syn::Stmt::Item(item) => Some(item_attrs(item)),
            syn::Stmt::Expr(expr, _) => Some(expr_attrs(expr)),
            syn::Stmt::Macro(mac) => Some(mac.attrs.as_slice()),
        };
        if !attrs.is_some_and(item_is_cfg_test) {
            syn::visit::visit_stmt(self, node);
        }
    }

    fn visit_expr(&mut self, node: &'ast syn::Expr) {
        if item_is_cfg_test(expr_attrs(node)) {
            return;
        }
        if self.in_deserialize_fn {
            if let syn::Expr::Call(call) = node {
                if let syn::Expr::Path(path) = &*call.func {
                    if path.qself.is_none() {
                        self.record_call(&path.path);
                    }
                }
            }
        }
        syn::visit::visit_expr(self, node);
    }
}

/// The machine drift proof for `DerivedSerializeManualDeserialize`.
///
/// SELECTED-MIRROR IDENTIFICATION RULE (replaces the former file-wide
/// "find any matching fields" scan): inside the production
/// `impl<'de> Deserialize<'de> for <Type>` — its `deserialize` method only —
/// there must be EXACTLY ONE DISTINCT explicit associated call of the
/// prescribed shape `Fields::deserialize(deserializer)`. That call's struct
/// name is resolved among the PRODUCTION struct declarations of the same
/// pinned file; the resolved declaration must be unique by name, derive
/// `Deserialize` (not only via a test-gated `cfg_attr(test, derive(...))`),
/// use named fields, and its field-name sequence must equal the target
/// type's declared sequence in exact order. `cfg(test)`-gated items,
/// statements and expressions are invisible to both halves. If the named
/// struct has no unique production declaration, the proof FAILS CLOSED:
/// no unrelated struct is ever substituted just because its field names
/// happen to match.
fn validate_local_fields_mirror(source: &str, name: &str) -> Result<(), String> {
    let ast = syn::parse_file(source)
        .map_err(|error| format!("cannot parse pinned source of {name}: {error}"))?;
    let mut scan = ProductionStructScan::default();
    scan.visit_file(&ast);
    if let Some(error) = scan.errors.first() {
        return Err(format!("plain-struct drift proof {name}: {error}"));
    }
    let target_declarations = scan.structs.get(name).ok_or_else(|| {
        format!("plain-struct drift proof {name} has no struct definition in its pinned source")
    })?;
    if target_declarations.len() != 1 {
        return Err(format!(
            "plain-struct drift proof {name} must have exactly one struct definition in its pinned source"
        ));
    }
    let (target_unnamed, expected) = &target_declarations[0];
    if *target_unnamed {
        return Err(format!(
            "plain-struct drift proof {name}: the target struct `{name}` carries unnamed fields; a field-name sequence proof requires named fields"
        ));
    }
    let mut finder = DecodeTargetFinder {
        type_name: name,
        targets: Vec::new(),
        in_matching_impl: false,
        in_deserialize_fn: false,
    };
    finder.visit_file(&ast);
    let distinct = finder.targets.len();
    if distinct == 0 {
        return Err(format!(
            "plain-struct drift proof {name}: no identifiable decoded struct target — the `deserialize` method of `impl Deserialize for {name}` must contain exactly one explicit call of the shape `Fields::deserialize(deserializer)`"
        ));
    }
    if distinct > 1 {
        return Err(format!(
            "plain-struct drift proof {name}: more than one distinct decoded struct target is called inside `impl Deserialize for {name}`: {} — the decoded mirror must be unique",
            finder.targets.join(", ")
        ));
    }
    let mirror = &finder.targets[0];
    let mirror_declarations = scan.structs.get(mirror).ok_or_else(|| {
        format!(
            "plain-struct drift proof {name}: the decoded struct `{mirror}` is not uniquely declared as a production struct in the pinned source; refusing to substitute an unrelated struct just because field names match"
        )
    })?;
    if mirror_declarations.len() != 1 {
        return Err(format!(
            "plain-struct drift proof {name}: the decoded struct `{mirror}` is not uniquely declared as a production struct in the pinned source ({} declarations); refusing to substitute an unrelated struct just because field names match",
            mirror_declarations.len()
        ));
    }
    let (mirror_unnamed, actual) = &mirror_declarations[0];
    if *mirror_unnamed {
        return Err(format!(
            "plain-struct drift proof {name}: the decoded struct `{mirror}` carries unnamed fields; a field-name sequence proof requires named fields"
        ));
    }
    if !scan
        .derives_deserialize
        .get(mirror)
        .copied()
        .unwrap_or(false)
    {
        return Err(format!(
            "plain-struct drift proof {name}: the decoded struct `{mirror}` called as `{mirror}::deserialize` does not derive Deserialize in production (a derive introduced only under cfg(test) / cfg_attr(test, derive(...)) does not count)"
        ));
    }
    match mirror_sequence_diff(name, mirror, expected, actual) {
        Some(difference) => Err(difference),
        None => Ok(()),
    }
}

pub(in crate::wire::tests::wire_dictionary) fn validate_plain_struct_drift_proofs_for(
    corpus: &Corpus,
    proofs: &[(&str, &str)],
) -> Result<(), String> {
    let root = repository_root()?;
    for (name, test_path) in proofs {
        let snapshot = corpus
            .snapshot
            .types
            .get(*name)
            .ok_or_else(|| format!("plain-struct drift proof {name} is not a snapshot type"))?;
        let definitions = corpus
            .defining
            .get(*name)
            .ok_or_else(|| format!("plain-struct drift proof {name} has no source definition"))?;
        let source_path = snapshot_path_for(name, snapshot, definitions)?;
        let source_kind = source_impl_kind_at(&source_path, name)?;
        let source = std::fs::read_to_string(&source_path).map_err(|error| {
            format!(
                "cannot read pinned source {}: {error}",
                source_path.display()
            )
        })?;
        let text = tracked_test_file(&root, test_path)?;
        validate_plain_struct_drift_proof_evidence(
            name,
            test_path,
            &snapshot.kind,
            source_kind,
            text.is_some(),
            text.as_deref(),
            Some(&source),
        )?;
    }
    Ok(())
}

pub(in crate::wire::tests::wire_dictionary) fn validate_plain_struct_drift_proofs(
    corpus: &Corpus,
) -> Result<(), String> {
    validate_plain_struct_drift_proofs_for(corpus, PLAIN_STRUCT_DRIFT_PROOFS)
}
