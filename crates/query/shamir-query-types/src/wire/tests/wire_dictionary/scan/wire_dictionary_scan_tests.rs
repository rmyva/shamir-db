//! Wire-dictionary pinning test (WIRE-DICT-1; design §3.2).
//!
//! The protocol dictionary is the declaration order of every wire struct
//! field and enum variant. A `syn` scan rebuilds the table from crate source
//! and compares it with the committed snapshot:
//!
//! - CHECK 1 (order pin): every derived snapshot type must retain its kind,
//!   member names/order, effective wire names, source member types, and
//!   wire-shape serde attributes. Reorders, renames, retags, and adapter
//!   swaps require a protocol version change. Only trailing source members
//!   are tolerated; a shorter source is a removal, including middle
//!   truncation. All mismatches are reported together.
//! - CHECK 2 (completeness): starting from fixed roots [`DbRequest`,
//!   `DbResponse`], traversal follows member types, snapshot `requires`
//!   edges, and serde conversion targets. Every snapshot entry, including
//!   external entries, must be visited or carry `unreachable_reason`;
//!   reachable crate types missing from the snapshot fail regardless of
//!   impl kind. The snapshot roots list cannot shrink this traversal.
//! - CHECK 3 (hand-written impls): skips positional comparison, requires
//!   scan-visible types to exist, and still applies CHECK 2. Decode tests
//!   and WIRE-DICT-2 adapter tests cover manual-impl field-order drift.
//!
//! External entries are listed but their internal shape is not machine-
//! verified. They must be reached or explain their exclusion.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use serde::Deserialize;
use syn::visit::Visit;

use super::wire_dictionary_scan_source::{
    check_inline_qualified_type_references, collect_items, collect_rs_files, Member, ScanEntry,
    SerdeFlags,
};
use super::wire_dictionary_scan_typegraph::{
    reachable_syn, scan_definition_at, snapshot_pinned_path, EXCLUDED_TYPE_NAMES,
};

// ---------------------------------------------------------------------------
// Typed snapshot model (schema_version 1)
// ---------------------------------------------------------------------------

#[derive(Deserialize, Debug)]
pub(super) struct Snapshot {
    pub(super) schema_version: u32,
    pub(super) roots: Vec<String>,
    pub(super) types: BTreeMap<String, SnapshotType>,
}

#[derive(Deserialize, Debug)]
pub(super) struct SnapshotType {
    #[serde(rename = "crate")]
    pub(super) crate_name: String,
    /// OPTIONAL: an in-crate entry MUST carry a non-empty path and an
    /// external-crate entry MUST NOT — enforced by `validate_snapshot_model`.
    #[serde(default)]
    pub(super) path: Option<String>,
    pub(super) kind: String,
    #[serde(rename = "impl")]
    pub(super) impl_kind: String,
    pub(super) verdict: String,
    #[serde(default)]
    pub(super) reason: String,
    /// OPTIONAL non-empty justification for an in-crate entry the CHECK 2
    /// traversal cannot reach: function-local types (`Fields` inside
    /// `TransactionInfo::deserialize`), decode-only helpers
    /// (`CancelRequestWire`), and response-only/op-only payloads. Enforced
    /// by `check_completeness`: an in-crate entry must be REACHED or carry
    /// this reason — never neither.
    #[serde(default)]
    pub(super) unreachable_reason: String,
    /// Hand-written DECODE helpers this entry OWNS: functions-local structs
    /// / enums the scanner cannot see as top-level items. Each is VERIFIED
    /// against the named file by a `syn::visit` walk that descends into fn
    /// bodies; a missing definition fails the scan.
    #[serde(default)]
    pub(super) decode_helpers: Vec<SnapHelper>,
    /// REQUIRED snapshot entries this entry's decode depends on at the
    /// adapter level (e.g. the Cancel*Wire mirrors behind BatchOp,
    /// serde_bytes::ByteArray<16> behind the serde(with) hooks). Each name
    /// must resolve to a snapshot entry; the traversal follows the edge, so
    /// deleting a required entry fails CHECK 2 as an unreachable entry.
    #[serde(default)]
    pub(super) requires: Vec<String>,
    /// Structured serde attribute objects: `{"name", "value"}` with `value`
    /// present only for value-carrying attrs and directional attrs already
    /// split (`rename_serialize`, `rename_deserialize`, ...).
    #[serde(default)]
    pub(super) serde: Vec<SnapAttr>,
    #[serde(default)]
    pub(super) fields: Vec<SnapField>,
    #[serde(default)]
    pub(super) variants: Vec<SnapVariant>,
}

/// One structured serde attribute from the snapshot (`{"name","value"}`).
#[derive(Deserialize, Debug, Clone, PartialEq, Eq)]
pub(super) struct SnapAttr {
    pub(super) name: String,
    /// Present ONLY for value-carrying attributes; flags carry none.
    #[serde(default)]
    pub(super) value: Option<String>,
}

/// One hand-written decode helper owned by a snapshot entry.
#[derive(Deserialize, Debug, Clone)]
pub(super) struct SnapHelper {
    pub(super) name: String,
    pub(super) file: String,
}

#[derive(Deserialize, Debug)]
pub(super) struct SnapField {
    pub(super) name: String,
    /// effective wire name pinned by the scanner's rename/rename_all rules
    #[serde(default)]
    pub(super) wire: String,
    #[serde(rename = "type", default)]
    pub(super) ty: String,
    #[serde(default)]
    pub(super) serde: Vec<SnapAttr>,
}

#[derive(Deserialize, Debug)]
pub(super) struct SnapVariant {
    pub(super) name: String,
    pub(super) shape: String,
    /// effective wire name pinned by the scanner's rename/rename_all rules
    #[serde(default)]
    pub(super) wire: String,
    #[serde(default)]
    pub(super) serde: Vec<SnapAttr>,
    #[serde(default)]
    pub(super) fields: Vec<SnapField>,
}

/// The canonical attribute PAIR set shape shared by the scanner's
/// `SerdeFlags::canonical()` and the snapshot's structured serde objects.
type SnapPairs = BTreeSet<(String, Option<String>)>;

/// The snapshot side of the CHECK 1 attribute compare: the structured
/// objects are ALREADY normalized — map each to its (name, value) pair.
/// No string splitting, no quote trimming: the JSON worker emits values
/// straight from syn tokenization.
fn snap_pairs(serde: &[SnapAttr]) -> SnapPairs {
    serde
        .iter()
        .map(|a| (a.name.clone(), a.value.clone()))
        .collect()
}

/// Fixed completeness roots (CHECK 2): the traversal ALWAYS starts here,
/// never from `snapshot.roots`, so a corrupted/trimmed roots list cannot
/// make completeness vacuous. `check_snapshot_sanity` separately asserts
/// the snapshot's own roots list is exactly this set.
pub(super) const FIXED_ROOTS: &[&str] = &["DbRequest", "DbResponse"];

fn sets_diff(expected: &SnapPairs, actual: &SnapPairs) -> String {
    let missing: Vec<&(String, Option<String>)> = expected.difference(actual).collect();
    let extra: Vec<&(String, Option<String>)> = actual.difference(expected).collect();
    let mut out = String::new();
    if !missing.is_empty() {
        out.push_str(&format!(" snapshot missing {missing:?};"));
    }
    if !extra.is_empty() {
        out.push_str(&format!(" snapshot has extra {extra:?};"));
    }
    out
}

// ---------------------------------------------------------------------------
// Shared corpus (parsed once, shared by the checks)
// ---------------------------------------------------------------------------

pub(in super::super) struct Corpus {
    pub(super) scan: BTreeMap<String, ScanEntry>,
    /// crate type alias name → target type string (`Item::Type`)
    pub(super) aliases: BTreeMap<String, String>,
    pub(super) snapshot: Snapshot,
    /// type name → defining files, ONE ENTRY PER DEFINITION: a name with a
    /// list longer than one is AMBIGUOUS (even if both definitions sit in
    /// the SAME file); any resolution to it fails unless the snapshot entry
    /// pins the qualifying path.
    pub(super) defining: BTreeMap<String, Vec<PathBuf>>,
}

fn snapshot_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(3)
        .expect("crate sits three levels below the repo root")
        .join("docs/guide-docs/client-server-protocol-spec/wire-dictionary.json")
}

pub(in super::super) fn batch_op_variant_payload_types() -> Vec<(String, String)> {
    let rec = corpus()
        .scan
        .get("BatchOp")
        .expect("BatchOp must be defined in the crate source");
    rec.variants
        .iter()
        .map(|variant| {
            assert_eq!(
                variant.fields.len(),
                1,
                "BatchOp variants are newtype-shaped; variant {} is not",
                variant.name
            );
            (variant.name.clone(), variant.fields[0].ty.clone())
        })
        .collect()
}

pub(in super::super) fn corpus() -> &'static Corpus {
    static CORPUS: OnceLock<Corpus> = OnceLock::new();
    CORPUS.get_or_init(|| {
        let src_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = Vec::new();
        collect_rs_files(&src_root, &mut files)
            .unwrap_or_else(|e| panic!("source walk failed: {e}"));
        // deterministic order: ambiguity detection and error messages must
        // not depend on read_dir order
        files.sort();
        assert!(
            files.len() > 50,
            "scanner found only {} source files under {} — walk is broken",
            files.len(),
            src_root.display()
        );
        let mut scan = BTreeMap::new();
        let mut aliases = BTreeMap::new();
        let mut defining: BTreeMap<String, Vec<PathBuf>> = BTreeMap::new();
        // serde attribute parse errors are COLLECTED during the walk and
        // must be empty — each message already names its file and item.
        let mut errs = Vec::new();
        for file in files {
            let text = fs::read_to_string(&file)
                .unwrap_or_else(|e| panic!("cannot read {}: {e}", file.display()));
            let ast = syn::parse_file(&text)
                .unwrap_or_else(|e| panic!("cannot parse {}: {e}", file.display()));
            collect_items(
                &ast.items,
                &mut scan,
                &mut aliases,
                &mut defining,
                &file,
                &mut errs,
            );
        }
        check_inline_qualified_type_references(&defining, &mut errs);
        assert!(
            errs.is_empty(),
            "malformed serde attributes found during scan:\n{}",
            errs.join("\n")
        );
        assert!(
            scan.len() > 100,
            "scanner found only {} type definitions under {} — walk is broken",
            scan.len(),
            src_root.display()
        );
        let path = snapshot_path();
        let text = fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("cannot read snapshot {}: {e}", path.display()));
        let snapshot: Snapshot = serde_json::from_str(&text)
            .unwrap_or_else(|e| panic!("cannot parse snapshot {}: {e}", path.display()));
        validate_snapshot_model(&snapshot)
            .unwrap_or_else(|e| panic!("snapshot model violation: {e}"));
        verify_decode_helpers(&snapshot)
            .unwrap_or_else(|e| panic!("decode-helper verification failed: {e}"));
        Corpus {
            scan,
            aliases,
            snapshot,
            defining,
        }
    })
}

/// Parse-stage snapshot-model validation: an in-crate entry MUST carry a
/// non-empty `path`, an EXTERNAL entry MUST NOT (it has no source file in
/// this crate — the model reflects that instead of inventing paths).
fn validate_snapshot_model(snapshot: &Snapshot) -> Result<(), String> {
    for (name, t) in &snapshot.types {
        if t.crate_name == "shamir-query-types" {
            match &t.path {
                Some(p) if !p.is_empty() => {}
                _ => {
                    return Err(format!(
                        "snapshot type {name} (crate {}) is missing a non-empty `path` — \
                         every in-crate entry must name its source file",
                        t.crate_name
                    ))
                }
            }
        } else if t.path.is_some() {
            return Err(format!(
                "external snapshot type {name} (crate {}) must not carry a `path`",
                t.crate_name
            ));
        }
        // FAIL CLOSED: a variant-level serde `default` is not a serde
        // attribute at all — rejected in ANY entry, including hand_written
        // and external ones (the scanner rejects it in source symmetrically).
        for v in &t.variants {
            if v.serde.iter().any(|a| a.name == "default") {
                return Err(format!(
                    "snapshot type {name} variant `{}` carries a serde `default` attribute — \
                     not a real serde attribute; remove it from the JSON",
                    v.name
                ));
            }
        }
        // A requires edge contradicts the owner's unreachable claim.
        if !t.requires.is_empty() && !t.unreachable_reason.is_empty() {
            return Err(format!(
                "snapshot type {name} has `requires` entries and a non-empty `unreachable_reason`"
            ));
        }
        // Every required entry name must resolve to a snapshot entry:
        // `requires` is a hard edge of the CHECK 2 graph, so a dangling name
        // is a corrupt dictionary.
        for r in &t.requires {
            if !snapshot.types.contains_key(r) {
                return Err(format!(
                    "snapshot type {name} requires `{r}` but no snapshot entry of that name \
                     exists — the requires edge is dangling"
                ));
            }
        }
        // Each decode helper needs a file to verify against.
        for h in &t.decode_helpers {
            if h.name.is_empty() || h.file.is_empty() {
                return Err(format!(
                    "snapshot type {name} carries a decode_helper with an empty name or file"
                ));
            }
        }
    }
    Ok(())
}

/// VERIFY each hand-written decode helper named by a snapshot entry: parse
/// the named file and walk the WHOLE syntax tree with `syn::visit` — the
/// visitor descends into fn bodies and inline modules — confirming a struct
/// or enum with EXACTLY that name is defined there. A missing definition
/// fails, naming owner + helper + file. (This is what pins the
/// function-local helpers the top-level scan cannot see: `Fields` inside
/// `TransactionInfo::deserialize`, `StringOrSeq` inside `de_field_path`,
/// `nonzero_u64_wire::Wire` inside the durability hook.)
pub(super) fn verify_decode_helpers(snapshot: &Snapshot) -> Result<(), String> {
    for (owner, t) in &snapshot.types {
        for h in &t.decode_helpers {
            // Snapshot `file` is crate-relative, like the entry `path`.
            let file = Path::new(env!("CARGO_MANIFEST_DIR")).join(&h.file);
            let text = fs::read_to_string(&file).map_err(|e| {
                format!(
                    "decode helper `{}` of snapshot type {owner}: cannot read its owner file \
                     {}: {e}",
                    h.name,
                    file.display()
                )
            })?;
            let ast = syn::parse_file(&text).map_err(|e| {
                format!(
                    "decode helper `{}` of snapshot type {owner}: cannot parse {}: {e}",
                    h.name,
                    file.display()
                )
            })?;
            let mut finder = HelperFinder {
                name: &h.name,
                found: false,
            };
            finder.visit_file(&ast);
            if !finder.found {
                return Err(format!(
                    "decode helper `{}` is NOT defined (as a struct or enum with exactly that \
                     name) in {} — owner snapshot type {owner} claims it",
                    h.name,
                    file.display()
                ));
            }
        }
    }
    Ok(())
}

/// `syn::visit::Visit` walker that finds a struct/enum definition ANYWHERE
/// in a file — top level, inside fn bodies (ItemFn blocks are visited), or
/// inside inline modules.
struct HelperFinder<'a> {
    name: &'a str,
    found: bool,
}
impl<'a> Visit<'_> for HelperFinder<'a> {
    fn visit_item_struct(&mut self, i: &syn::ItemStruct) {
        if i.ident == self.name {
            self.found = true;
        }
        syn::visit::visit_item_struct(self, i);
    }
    fn visit_item_enum(&mut self, i: &syn::ItemEnum) {
        if i.ident == self.name {
            self.found = true;
        }
        syn::visit::visit_item_enum(self, i);
    }
}

// ---------------------------------------------------------------------------
// Type-graph edge extraction (CHECK 2)
// ---------------------------------------------------------------------------

/// Split on commas at bracket depth 0 only.
fn split_top_level(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    for (i, b) in s.as_bytes().iter().enumerate() {
        match b {
            b'<' | b'(' | b'[' => depth += 1,
            b'>' | b')' | b']' => depth = depth.saturating_sub(1),
            b',' if depth == 0 => {
                out.push(s[start..i].trim().to_string());
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(s[start..].trim().to_string());
    out
}

pub(super) const PRIMITIVES: &[&str] = &[
    "u8", "u16", "u32", "u64", "u128", "i8", "i16", "i32", "i64", "i128", "bool", "String", "char",
    "f32", "f64", "usize", "isize",
];

/// Extract EVERY named type argument / tuple element reachable inside a
/// member type string, recursively:
///
/// - `Vec<(A, Missing)>` → `[A, Missing]` (tuple elements at any depth)
/// - `TMap<A, String>` → `[A, String]` (ALL generic arguments, not just the
///   last); `Option<T>` / `Box<T>` / `HashMap<K, V>` likewise resolve every
///   argument. Generic CONTAINER names themselves are not returned (they
///   are std/external wrappers, never wire keys); only a non-generic path
///   yields itself, so `ByteBuf` → `[ByteBuf]`.
/// - slices/arrays `[T]` / `[T; N]` → `[T]`'s element
/// - lifetimes and const generic arguments carry no wire types and are
///   dropped
///
/// An UNSUPPORTED (`#unsupported-type#`) or MALFORMED type string is an
/// `Err` naming the type — check_completeness fails loudly with the field
/// context, it never silently skips.
pub(super) fn type_graph_edges(ty: &str) -> Result<Vec<String>, String> {
    let t = ty.trim();
    if t.is_empty() {
        return Err("empty type string".to_string());
    }
    if t.contains("#unsupported") {
        return Err(format!("unsupported type string `{t}`"));
    }
    if let Some(rest) = t.strip_prefix('&') {
        let rest = rest.trim_start();
        let rest = rest.strip_prefix("mut ").unwrap_or(rest).trim_start();
        return type_graph_edges(rest);
    }
    if let Some(rest) = t.strip_prefix('[') {
        // slice `[T]` or array `[T; N]`
        let inner = match rest.find(';') {
            Some(semi) => &rest[..semi],
            None => match rest.strip_suffix(']') {
                Some(x) => x,
                None => return Err(format!("malformed array/slice type `{t}`")),
            },
        };
        return type_graph_edges(inner.trim());
    }
    if t.starts_with('(') && t.ends_with(')') {
        let mut out = Vec::new();
        for el in split_top_level(&t[1..t.len() - 1]) {
            out.extend(type_graph_edges(&el)?);
        }
        return Ok(out);
    }
    // split trailing generic arguments off the base path
    match t.find('<') {
        Some(open) => {
            if !t.ends_with('>') {
                return Err(format!("malformed generic type `{t}` (unbalanced <>)"));
            }
            let mut out = Vec::new();
            for arg in split_top_level(&t[open + 1..t.len() - 1]) {
                // strip associated-type bindings `Item = T`
                let arg = match arg.split_once('=') {
                    Some((lhs, rhs)) if !lhs.contains('<') => rhs.trim(),
                    _ => arg.as_str(),
                };
                // lifetimes and const generic args carry no wire types
                if arg.starts_with('\'') || arg.chars().next().is_some_and(|c| c.is_ascii_digit()) {
                    continue;
                }
                out.extend(type_graph_edges(arg)?);
            }
            Ok(out)
        }
        None => {
            let name = t.rsplit("::").next().unwrap_or(t).trim();
            if name.is_empty() {
                Err(format!("malformed type `{t}` (no name)"))
            } else {
                Ok(vec![name.to_string()])
            }
        }
    }
}

/// Pure reachability closure over `defs` (type name → (field label, member
/// type string) pairs; crate type aliases map to a single target). Returns
/// every name transitively reachable from `roots`, including the roots, or
/// an `Err` naming the type AND field of any unsupported/malformed member
/// type string.
///
/// Termination: a `visited` set guards the worklist.
///
/// `QueryValue` is a TERMINAL node: its hand-written serde impl is
/// self-describing (raw scalars, sequences and maps — no per-field keys),
/// so its members are deliberately kept out of the closure.
pub(super) fn reachable(
    roots: &[&str],
    defs: &BTreeMap<String, Vec<(String, String)>>,
) -> Result<BTreeSet<String>, String> {
    let mut visited: BTreeSet<String> = BTreeSet::new();
    let mut worklist: Vec<String> = roots.iter().map(|r| r.to_string()).collect();
    while let Some(name) = worklist.pop() {
        if !visited.insert(name.clone()) {
            continue;
        }
        // QueryValue's impl is self-describing — stop there (see doc comment).
        if name == "QueryValue" {
            continue;
        }
        if let Some(members) = defs.get(&name) {
            for (label, member) in members {
                for edge in
                    type_graph_edges(member).map_err(|e| format!("in {name} ({label}): {e}"))?
                {
                    if !visited.contains(&edge) {
                        worklist.push(edge);
                    }
                }
            }
        }
    }
    Ok(visited)
}

// ---------------------------------------------------------------------------
// Checks (Result-returning; thin panicking wrappers live in the #[test]s)
// ---------------------------------------------------------------------------

/// CHECK 0 — snapshot sanity: the roots list must be non-empty and must be
/// EXACTLY the fixed wire roots, and every in-crate snapshot type must
/// exist in the scan.
pub(super) fn check_snapshot_sanity(c: &Corpus) -> Result<(), String> {
    if c.snapshot.schema_version != 1 {
        return Err(format!(
            "snapshot schema_version is {} but this scanner implements 1 — \
             the JSON and the scanner disagree on the model",
            c.snapshot.schema_version
        ));
    }
    if c.snapshot.roots.len() != 2 {
        return Err(format!(
            "snapshot roots list must hold exactly {} fixed roots, got {} entries {:?} — \
             wire-dictionary.json is corrupted — protocol version change required",
            FIXED_ROOTS.len(),
            c.snapshot.roots.len(),
            c.snapshot.roots
        ));
    }
    let root_set: BTreeSet<&str> = c.snapshot.roots.iter().map(|s| s.as_str()).collect();
    if root_set.len() != c.snapshot.roots.len() {
        return Err(format!(
            "snapshot roots list contains duplicates {:?} — wire-dictionary.json is corrupted \
             — protocol version change required",
            c.snapshot.roots
        ));
    }
    let required: BTreeSet<&str> = FIXED_ROOTS.iter().copied().collect();
    if root_set != required {
        return Err(format!(
            "snapshot roots must be exactly {required:?}, got {root_set:?} — \
             wire-dictionary.json is corrupted — protocol version change required"
        ));
    }
    // Every fixed root name must have a scanned definition (or be a crate alias):
    // a seeded root name without a definition cannot start a traversal.
    for r in &c.snapshot.roots {
        if !c.scan.contains_key(r) && !c.aliases.contains_key(r) {
            return Err(format!(
                "snapshot root `{r}` has no definition in the scanned crate — the traversal \
                 cannot start from it — protocol version change required"
            ));
        }
    }
    // Truncation guard. NOTE: we deliberately do NOT assert
    // `snapshot.types.len() >= scan.len()`: the scanner sees EVERY type
    // defined in the crate, including non-wire helpers and cfg(test)
    // fixture types that the snapshot intentionally omits, so the raw
    // inequality would false-positive. The real truncation guard is the
    // reverse direction, enforced by CHECK 1 + CHECK 3: every snapshot
    // type must still exist in the scan, so deleting a snapshot entry
    // (or shrinking the snapshot) always fails. EXEMPTION: an entry with a
    // non-empty `unreachable_reason` is skipped here — function-local
    // decode helpers are no longer top-level entries (they are owned and
    // VERIFIED via `decode_helpers`), so what legitimately remains are
    // entries the scan cannot see at all, each documenting why.
    for (name, snap) in &c.snapshot.types {
        if snap.crate_name != "shamir-query-types" {
            continue;
        }
        if !snap.unreachable_reason.is_empty() {
            continue; // fn-internal / decode-only: scan-existence is not applicable
        }
        if !c.scan.contains_key(name) && !c.aliases.contains_key(name) {
            return Err(format!(
                "snapshot type {name} is neither scanned nor a known crate alias — \
                 snapshot and scanner disagree on what this crate defines — \
                 protocol version change required"
            ));
        }
    }
    Ok(())
}

/// CHECK 2 — real completeness from the FIXED roots, computed in the
/// SOURCE: every crate-defined type reachable from DbRequest/DbResponse
/// must be a snapshot key or a documented exclusion. A name that a scan of
/// this crate finds as a struct/enum but that has no snapshot entry is a
/// NEW wire type and fails loudly. This ALSO covers a DELETED snapshot
/// entry whose type is still reachable: the check fails regardless of the
/// entry's impl kind (derived or hand_written).
pub(super) fn check_completeness(c: &Corpus) -> Result<(), String> {
    let reached =
        reachable_syn(c, FIXED_ROOTS).map_err(|e| format!("completeness traversal failed: {e}"))?;
    // A reason is stale when the entry is reached or explicitly required.
    let explicitly_required: BTreeSet<&str> = c
        .snapshot
        .types
        .values()
        .flat_map(|owner| owner.requires.iter().map(String::as_str))
        .collect();
    let mut stale_reasons = Vec::new();
    for (name, snap) in &c.snapshot.types {
        if !snap.unreachable_reason.is_empty()
            && (reached.contains(name) || explicitly_required.contains(name.as_str()))
        {
            stale_reasons.push(name.as_str());
        }
    }
    if !stale_reasons.is_empty() {
        return Err(format!(
            "snapshot types {stale_reasons:?} are reachable or explicitly required but still carry a non-empty `unreachable_reason`"
        ));
    }
    for (name, snap) in &c.snapshot.types {
        if !reached.contains(name) && snap.unreachable_reason.is_empty() {
            return Err(format!(
                "snapshot type {name} is NOT reachable from the fixed roots {FIXED_ROOTS:?} \
                 and carries no `unreachable_reason` — the completeness check cannot \
                 account for it; document why it is unreachable or fix the dictionary — \
                 protocol version change required"
            ));
        }
    }
    for name in reached {
        if c.snapshot.types.contains_key(&name)
            || PRIMITIVES.contains(&name.as_str())
            || EXCLUDED_TYPE_NAMES.contains(&name.as_str())
        {
            continue;
        }
        return Err(format!(
            "new wire type {name} reachable from the fixed roots {FIXED_ROOTS:?} but missing \
             from wire-dictionary.json — add it or exclude it deliberately{}",
            if c.scan.contains_key(&name) {
                " (found in this crate by the source scanner)".to_string()
            } else {
                // external-crate types are LISTED in the snapshot but their
                // internal shape is NOT machine-verified by this scan
                " (external crate type — LISTED in the snapshot but its internal \
                 shape is NOT machine-verified)"
                    .to_string()
            }
        ));
    }
    Ok(())
}

/// CHECK 1 name comparison is rename-aware: a snapshot field name matches
/// either the Rust identifier or any of its `rename`/`alias` values.
fn name_matches(source: &str, snapshot: &str, flags: &SerdeFlags) -> bool {
    source == snapshot || flags.has_rename(snapshot)
}

/// CHECK 1 driver — order pin for every in-crate snapshot type: derived
/// shape comparisons plus missing-scan mismatches for hand-written types,
/// reporting ALL mismatches in ONE failure. Function-local helpers carrying
/// `unreachable_reason` are not expected in the scan. The driver collects
/// all snapshot entries and asserts empty with the full list.
pub(super) fn check_all_types(c: &Corpus) -> Vec<String> {
    let mut mism = Vec::new();
    for (name, snap) in &c.snapshot.types {
        if snap.crate_name != "shamir-query-types" {
            continue; // deliberately skipped: external type shape is not machine-verified by this crate scan
        }
        if snap.impl_kind == "hand_written" {
            if snap.unreachable_reason.is_empty() && !c.scan.contains_key(name) {
                mism.push(format!(
                    "hand-written wire type {name} is in the snapshot but has no scan entry — \
                     protocol version change required"
                ));
            }
            continue; // handwritten wire shape has no positional derived-shape comparison
        }
        if !snap.unreachable_reason.is_empty() {
            continue; // function-local/decode-only definitions are verified separately
        }
        let mut selected_entry = None;
        if snap.unreachable_reason.is_empty()
            && c.defining.get(name).is_some_and(|paths| paths.len() > 1)
        {
            let paths = c.defining.get(name).expect("ambiguity was checked");
            let Some(path) = snapshot_pinned_path(snap, paths) else {
                mism.push(format!(
                    "ambiguous wire type {name} has no unique exact snapshot path pin — \
                     protocol version change required"
                ));
                continue;
            };
            match scan_definition_at(path, name) {
                Ok((Some(rec), _)) => selected_entry = Some(rec),
                Ok((None, _)) => {
                    mism.push(format!(
                        "snapshot path pin for ambiguous wire type {name} selects {}, but no scan entry was found there — \
                         protocol version change required",
                        path.display()
                    ));
                    continue;
                }
                Err(e) => {
                    mism.push(format!("cannot rescan pinned wire type {name}: {e}"));
                    continue;
                }
            }
        }
        let rec = match selected_entry.as_ref().or_else(|| c.scan.get(name)) {
            Some(rec) => rec,
            None => {
                mism.push(format!(
                    "wire type {name} is in the snapshot but no longer defined in the crate — \
                     protocol version change required"
                ));
                continue;
            }
        };
        check_one_type(name, snap, rec, &mut mism);
    }
    mism
}

fn fail(mism: &mut Vec<String>, type_name: &str, position: &str, expected: &str, actual: &str) {
    mism.push(format!(
        "wire type {type_name} at {position}: expected {expected}, actual {actual} — \
         protocol version change required"
    ));
}

/// CHECK 1 — order pin for one derived type. Reports ALL mismatches by
/// pushing into `mism` (never early-returns past a list-length guard).
pub(super) fn check_one_type(
    name: &str,
    snap: &SnapshotType,
    rec: &ScanEntry,
    mism: &mut Vec<String>,
) {
    if rec.kind != snap.kind {
        fail(
            mism,
            name,
            "type kind",
            &format!("kind {}", snap.kind),
            &format!("kind {}", rec.kind),
        );
    }
    // container-level serde attributes: normalized set equality
    let expected = rec.container.canonical();
    let actual = snap_pairs(&snap.serde);
    if expected != actual {
        fail(
            mism,
            name,
            "container serde attributes",
            &format!("exactly {expected:?}"),
            &format!("exactly {actual:?} ({})", sets_diff(&expected, &actual)),
        );
    }
    if snap.kind == "enum" {
        check_variants(name, snap, rec, mism);
    } else {
        // struct / newtype / tuple / unit — all compare their field lists
        check_fields(name, "field list", &snap.fields, &rec.fields, mism);
    }
}

fn check_fields(
    type_name: &str,
    position: &str,
    snap_fields: &[SnapField],
    src_fields: &[Member],
    mism: &mut Vec<String>,
) {
    let snapshot_len = snap_fields.len();
    if snapshot_len > src_fields.len() {
        // The snapshot expects more members: source removal/truncation is a
        // wire change; only source-side trailing appends are allowed.
        fail(
            mism,
            type_name,
            &format!("{position} field list length"),
            &format!(
                "exactly {snapshot_len} fields (append-only: source may only ADD trailing \
                 members; a truncation or field removal — protocol version change required)"
            ),
            &format!(
                "only {} fields (source shortened or truncated)",
                src_fields.len()
            ),
        );
    }
    for i in 0..snap_fields.len().min(src_fields.len()) {
        let snap_field = &snap_fields[i];
        let src = &src_fields[i];
        let position = &format!("{position} field #{i}");
        if !name_matches(&src.name, &snap_field.name, &src.flags) {
            fail(
                mism,
                type_name,
                position,
                &format!("field named `{}`", snap_field.name),
                &format!("field named `{}`", src.name),
            );
        }
        // effective wire name: scanner-computed vs pinned
        if src.wire != snap_field.wire {
            fail(
                mism,
                type_name,
                position,
                &format!("wire name `{}`", snap_field.wire),
                &format!(
                    "wire name `{}` (rename/rename_all computed from source)",
                    src.wire
                ),
            );
        }
        // member type as written in source
        if src.ty != snap_field.ty {
            fail(
                mism,
                type_name,
                position,
                &format!("type `{}`", snap_field.ty),
                &format!("type `{}`", src.ty),
            );
        }
        // full wire-shape attribute set: normalized set equality
        let expected = src.flags.canonical();
        let actual = snap_pairs(&snap_field.serde);
        if expected != actual {
            fail(
                mism,
                type_name,
                &format!("{position} (`{}`) serde attributes", snap_field.name),
                &format!("exactly {expected:?}"),
                &format!("exactly {actual:?} ({})", sets_diff(&expected, &actual)),
            );
        }
    }
    // source entries after the snapshot's last field: append-only, allowed
}

fn check_variants(type_name: &str, snap: &SnapshotType, rec: &ScanEntry, mism: &mut Vec<String>) {
    let snapshot_len = snap.variants.len();
    if snapshot_len > rec.variants.len() {
        // Snapshot-longer is a source removal/truncation, not an append.
        fail(
            mism,
            type_name,
            "variant list length",
            &format!(
                "exactly {snapshot_len} variants (append-only: source may only ADD trailing \
                 variants; a truncation or variant removal — protocol version change required)"
            ),
            &format!(
                "only {} variants (source shortened or truncated)",
                rec.variants.len()
            ),
        );
    }
    for i in 0..snap.variants.len().min(rec.variants.len()) {
        let snap_variant = &snap.variants[i];
        let src = &rec.variants[i];
        let position = &format!("variant #{i}");
        if !name_matches(&src.name, &snap_variant.name, &src.flags) {
            fail(
                mism,
                type_name,
                position,
                &format!("variant named `{}`", snap_variant.name),
                &format!("variant named `{}`", src.name),
            );
        }
        if src.wire != snap_variant.wire {
            fail(
                mism,
                type_name,
                &format!("{position} (`{}`) wire name", snap_variant.name),
                &format!("wire name `{}`", snap_variant.wire),
                &format!(
                    "wire name `{}` (rename/rename_all computed from source)",
                    src.wire
                ),
            );
        }
        if src.shape != snap_variant.shape {
            fail(
                mism,
                type_name,
                &format!("{position} (`{}`) shape", snap_variant.name),
                &format!("shape {}", snap_variant.shape),
                &format!("shape {}", src.shape),
            );
        }
        let expected = src.flags.canonical();
        let actual = snap_pairs(&snap_variant.serde);
        if expected != actual {
            fail(
                mism,
                type_name,
                &format!("{position} (`{}`) serde attributes", snap_variant.name),
                &format!("exactly {expected:?}"),
                &format!("exactly {actual:?} ({})", sets_diff(&expected, &actual)),
            );
        }
        // variant payload fields, same positional + wire-name + attr rules
        check_fields(
            type_name,
            &format!("variant #{} (`{}`)", i, snap_variant.name),
            &snap_variant.fields,
            &src.fields,
            mism,
        );
    }
}

/// CHECK 3 — hand-written impls: existence only for scan-visible entries;
/// function-local helpers with `unreachable_reason` are not expected in the
/// top-level scan. Their wire shape comes from the manual impl, plus CHECK 2.
pub(super) fn check_hand_written_exist(c: &Corpus) -> Result<(), String> {
    for (name, snap) in &c.snapshot.types {
        if snap.crate_name != "shamir-query-types" || snap.impl_kind != "hand_written" {
            continue;
        }
        if snap.unreachable_reason.is_empty() && !c.scan.contains_key(name) {
            return Err(format!(
                "hand-written wire type {name} (verdict `{}`, reason `{}`) is in the snapshot \
                 but no longer defined in the crate — protocol version change required",
                snap.verdict, snap.reason
            ));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// The tests themselves
// ---------------------------------------------------------------------------
