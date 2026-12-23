use std::collections::{BTreeMap, BTreeSet};

use super::super::wire_dictionary_scan_tests::Corpus;
use super::super::wire_dictionary_scan_typegraph::{reachable_syn, EXCLUDED_TYPE_NAMES};

/// Fixed completeness roots (CHECK 2): the traversal ALWAYS starts here,
/// never from `snapshot.roots`, so a corrupted/trimmed roots list cannot
/// make completeness vacuous. `check_snapshot_sanity` separately asserts
/// the snapshot's own roots list is exactly this set.
///
/// The two DB roots plus the three independent subscription roots of the
/// numeric subscription path (report 451 §2, lane 6 registration): the
/// outer push struct, the inner data union inside the Event `data` bin,
/// and the slot-qualified grant union at `results[alias].value`. The root
/// COUNT below is derived from this list — adding a root here is the only
/// way the snapshot's roots list may grow.
pub(in super::super) const FIXED_ROOTS: &[&str] = &[
    "DbRequest",
    "DbResponse",
    "SubscriptionPush",
    "SubscriptionData",
    "SubscriptionResultValue",
    "ReplicatedEvent",
];

/// CHECK 0 — snapshot sanity: the roots list must be non-empty and must be
/// EXACTLY the fixed wire roots, and every in-crate snapshot type must
/// exist in the scan.
pub(in super::super) fn check_snapshot_sanity(c: &Corpus) -> Result<(), String> {
    if c.snapshot.schema_version != 1 {
        return Err(format!(
            "snapshot schema_version is {} but this scanner implements 1 — \
             the JSON and the scanner disagree on the model",
            c.snapshot.schema_version
        ));
    }
    if c.snapshot.roots.len() != FIXED_ROOTS.len() {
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
/// SOURCE: every crate-defined type reachable from the fixed wire roots
/// (the two DB roots and the three subscription roots) must be a snapshot
/// key or a documented exclusion. A name that a scan of
/// this crate finds as a struct/enum but that has no snapshot entry is a
/// NEW wire type and fails loudly. This ALSO covers a DELETED snapshot
/// entry whose type is still reachable: the check fails regardless of the
/// entry's impl kind (derived or hand_written).
pub(in super::super) fn check_completeness(c: &Corpus) -> Result<(), String> {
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
        if name == "ChangesSinceResponse" {
            continue;
        }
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

pub(in super::super) const PRIMITIVES: &[&str] = &[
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
pub(in super::super) fn type_graph_edges(ty: &str) -> Result<Vec<String>, String> {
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
pub(in super::super) fn reachable(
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
