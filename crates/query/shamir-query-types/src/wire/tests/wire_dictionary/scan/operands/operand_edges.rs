//! SOURCE-DRIVEN derivation of the reachable dynamic operand edges, plus
//! the single two-directional completeness checker used by the completeness
//! test AND by every negative control.
//!
//! Discovery rule: for every type REACHED by the scanner's fixed-roots
//! closure (`reachable_syn(corpus(), FIXED_ROOTS)`), each SOURCE field (every
//! struct member and every enum-variant payload member of the scan entry
//! SELECTED FROM SOURCE, not from the snapshot) whose syn type AST contains
//! an exact `QueryValue` or `FilterValue` type-path segment — found
//! recursively through all wrappers and generic arguments (`Option`, `Vec`,
//! maps, `Box`, tuples, references, slices) — yields one edge. This is
//! deliberately source-driven: the snapshot tolerates append-only trailing
//! source members (`type_checks.rs` allows source entries after the
//! snapshot's last field), so a snapshot-field enumeration would MISS a new
//! trailing operand slot. Ambiguous type names resolve to their source
//! definition through the existing snapshot path pins
//! (`snapshot_path_for` + `scan_definition_at`), exactly as the
//! reachability closure does. The two operand types themselves carry no
//! in-crate source here (`QueryValue` is external, `FilterValue`'s own
//! recursive `Array` payload still yields its edge `FilterValue.Array.0`).
//!
//! Edge label format: `Owner.member` for struct members,
//! `Owner.Variant.member` for variant payload members; tuple-variant members
//! keep their positional member name (e.g. `QueryRecord.Direct.0`).
//! Traversal errors (malformed or unsupported member types) are propagated
//! to the caller through the checker instead of being silently dropped.

use std::collections::{BTreeMap, BTreeSet};

use syn::ext::IdentExt;
use syn::visit::Visit;

use super::super::wire_dictionary_scan_source::{collect_items, ScanEntry};
use super::super::wire_dictionary_scan_tests::{corpus, FIXED_ROOTS};
use super::super::wire_dictionary_scan_typegraph::{
    reachable_syn, scan_definition_at, snapshot_path_for,
};
use super::operand_registry::SlotClass;

/// The dynamic operand wire types: a member type is an operand slot iff its
/// syn type AST contains an exact type-path segment named `QueryValue` or
/// `FilterValue`.
const OPERAND_TYPE_NAMES: &[&str] = &["QueryValue", "FilterValue"];

/// `syn::visit` walker: reports whether ANY type path in the visited type
/// AST has a segment exactly named `QueryValue` or `FilterValue`. Segment
/// matching (not substring) is what makes generic nesting work:
/// `Option<Vec<Box<QueryValue>>>` contains the path `QueryValue` nested in
/// the generic arguments, while a type merely CONTAINING the text (e.g. a
/// longer identifier) must not match.
#[derive(Default)]
struct OperandSegmentFinder {
    found: bool,
}

impl<'ast> Visit<'ast> for OperandSegmentFinder {
    fn visit_type_path(&mut self, path: &'ast syn::TypePath) {
        if !self.found
            && path.qself.is_none()
            && path.path.segments.iter().any(|segment| {
                OPERAND_TYPE_NAMES.contains(&segment.ident.unraw().to_string().as_str())
            })
        {
            self.found = true;
        }
        syn::visit::visit_type_path(self, path);
    }
}

/// Whether the member type written as `ty_src` carries a dynamic operand
/// type anywhere in its (possibly generically nested) type AST.
fn member_mentions_operand(ty_src: &str) -> Result<bool, String> {
    let ty: syn::Type = syn::parse_str(ty_src).map_err(|error| {
        format!("operand-edge derivation: cannot parse member type `{ty_src}`: {error}")
    })?;
    let mut finder = OperandSegmentFinder::default();
    finder.visit_type(&ty);
    Ok(finder.found)
}

/// Add every operand edge of one scanned source entry (`owner` is the type
/// name) to `edges`. Member type parse errors propagate as `Err`.
fn collect_entry_edges(
    owner: &str,
    entry: &ScanEntry,
    edges: &mut BTreeSet<String>,
) -> Result<(), String> {
    for field in &entry.fields {
        if member_mentions_operand(&field.ty)? {
            edges.insert(format!("{owner}.{}", field.name));
        }
    }
    for variant in &entry.variants {
        for field in &variant.fields {
            if member_mentions_operand(&field.ty)? {
                edges.insert(format!("{owner}.{}.{}", variant.name, field.name));
            }
        }
    }
    Ok(())
}

/// The SOURCE scan entry of one reachable type name: a uniquely defined name
/// comes from the shared corpus scan; an ambiguous name (more than one
/// defining file) resolves through the existing snapshot path pin — the same
/// disambiguation `reachable_syn` performs — by re-scanning the pinned file
/// with `scan_definition_at`. Types with no in-crate source (external
/// snapshot entries, crate aliases) have no source fields and yield `None`.
fn source_entry_for(name: &str) -> Result<Option<ScanEntry>, String> {
    let c = corpus();
    if let Some(paths) = c.defining.get(name) {
        if paths.len() > 1 {
            let snapshot_type = c.snapshot.types.get(name).ok_or_else(|| {
                format!(
                    "ambiguous operand-edge type `{name}` has no snapshot entry to pin its definition"
                )
            })?;
            let pinned = snapshot_path_for(name, snapshot_type, paths)?;
            return Ok(scan_definition_at(&pinned, name)?.0);
        }
    }
    Ok(c.scan.get(name).cloned())
}

/// Every reachable source operand edge: the fixed-roots reachability closure
/// selects the owners, and each owner's SOURCE fields (struct members and
/// enum-variant payload members alike) are walked with the syn type-AST
/// matcher above — so append-only trailing source members are discovered
/// even though the snapshot does not pin them yet.
pub(super) fn derive_operand_edges() -> Result<BTreeSet<String>, String> {
    derive_operand_edges_with_overrides(&BTreeMap::new())
}

/// THE live discovery path, with the SOURCE entries of the named types
/// replaced by `overrides` (reachability, snapshot and every other type stay
/// the real ones). The negative controls use this to prove that a source
/// change the snapshot does not pin yet is discovered by the very walk the
/// completeness test runs; an empty map is exactly `derive_operand_edges`.
pub(super) fn derive_operand_edges_with_overrides(
    overrides: &BTreeMap<String, ScanEntry>,
) -> Result<BTreeSet<String>, String> {
    let c = corpus();
    let reached = reachable_syn(c, FIXED_ROOTS)?;
    let mut edges = BTreeSet::new();
    for name in &reached {
        let entry = match overrides.get(name) {
            Some(entry) => Some(entry.clone()),
            None => source_entry_for(name)?,
        };
        if let Some(entry) = entry {
            collect_entry_edges(name, &entry, &mut edges)?;
        }
    }
    assert!(
        edges.len() > 5,
        "operand-edge derivation collapsed: only {} edges found — the source walk is broken",
        edges.len()
    );
    Ok(edges)
}

/// Scan an IN-MEMORY source snippet with the real scan machinery
/// (`syn::parse_file` + `collect_items`) and return its entries, to be used as
/// `overrides` of the live discovery walk. No fixture files are read or
/// written; the snippet is a `&str` in the calling test. Scan errors
/// (malformed serde attributes, unsupported types) propagate as `Err`.
pub(super) fn scan_entries_from_source(
    source: &str,
) -> Result<BTreeMap<String, ScanEntry>, String> {
    let ast = syn::parse_file(source)
        .map_err(|error| format!("cannot parse synthetic operand-edge source: {error}"))?;
    let file = std::path::Path::new("<synthetic-operand-edge-fixture.rs>");
    let mut scan = BTreeMap::new();
    let mut aliases = BTreeMap::new();
    let mut defining = BTreeMap::new();
    let mut errors = Vec::new();
    collect_items(
        &ast.items,
        &mut scan,
        &mut aliases,
        &mut defining,
        file,
        &mut errors,
    );
    if !errors.is_empty() {
        return Err(format!(
            "synthetic operand-edge source has scan errors:
{}",
            errors.join(
                "
"
            )
        ));
    }
    Ok(scan)
}

/// THE completeness checker, shared by every operand-registry test (for
/// BOTH dynamic operand types — `QueryValue` and `FilterValue` slots alike):
///
/// - every derived edge must appear in `rows` with a class (a synthetic
///   unclassified edge — a derived edge dropped from the rows — fails here);
/// - every row must name a derived edge (a stale row naming an edge that no
///   longer exists fails here).
pub(super) fn check_operand_registry(rows: &BTreeMap<String, SlotClass>) -> Result<(), String> {
    let derived = derive_operand_edges()
        .map_err(|error| format!("operand-edge derivation traversal failed: {error}"))?;
    check_operand_registry_against(rows, &derived)
}

/// The SAME checker over the SAME live discovery walk, with the source
/// entries named in `overrides` replaced (the in-memory negative control in
/// `operand_registry_tests`): nothing about discovery or the classification
/// rules changes, only the source of the overridden types.
pub(super) fn check_operand_registry_with_overrides(
    rows: &BTreeMap<String, SlotClass>,
    overrides: &BTreeMap<String, ScanEntry>,
) -> Result<(), String> {
    let derived = derive_operand_edges_with_overrides(overrides)
        .map_err(|error| format!("operand-edge derivation traversal failed: {error}"))?;
    check_operand_registry_against(rows, &derived)
}

fn check_operand_registry_against(
    rows: &BTreeMap<String, SlotClass>,
    derived: &BTreeSet<String>,
) -> Result<(), String> {
    let mut errs = Vec::new();
    for edge in derived {
        if !rows.contains_key(edge) {
            errs.push(format!(
                "unclassified operand edge `{edge}`: no registry row"
            ));
        }
    }
    for edge in rows.keys() {
        if !derived.contains(edge) {
            errs.push(format!(
                "stale operand-registry row `{edge}`: no such reachable source operand edge"
            ));
        }
    }
    if errs.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "operand-registry classification is incomplete or stale:\n{}",
            errs.join("\n")
        ))
    }
}
