use std::collections::BTreeSet;

use super::super::wire_dictionary_scan_source::{Member, ScanEntry};
use super::super::wire_dictionary_scan_tests::{Corpus, SnapAttr, SnapField, SnapshotType};
use super::super::wire_dictionary_scan_typegraph::{
    scan_definition_at, snapshot_pinned_path_result, source_impl_kind_at, SourceImplKind,
};
use super::serde_flags::SerdeFlags;
use super::variant_wire;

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

/// CHECK 1 name comparison is rename-aware: a snapshot field name matches
/// either the Rust identifier or any of its `rename`/`alias` values.
fn name_matches(source: &str, snapshot: &str, flags: &SerdeFlags) -> bool {
    source == snapshot || flags.has_rename(snapshot)
}

/// CHECK 1 driver — order pin for every in-crate snapshot type, including
/// unreachable entries that resolve to exact top-level source definitions.
/// Snapshot-only function-local/decode helpers remain outside this scan.
/// The driver collects all mismatches and asserts empty with the full list.
pub(in super::super) fn check_all_types(c: &Corpus) -> Vec<String> {
    let mut mism = Vec::new();
    for (name, snap) in &c.snapshot.types {
        if snap.crate_name != "shamir-query-types" {
            continue; // external type shape is not machine-verified by this crate scan
        }
        let unreachable = !snap.unreachable_reason.is_empty();
        let paths = c.defining.get(name).map(Vec::as_slice).unwrap_or_default();
        let path = match snapshot_pinned_path_result(name, snap, paths) {
            Ok(path) => path,
            // Unreachable snapshot-only helpers and stale/external metadata are
            // not source-defined top-level types; leave them to their own checks.
            Err(_) if unreachable => continue,
            Err(error) => {
                mism.push(error);
                continue;
            }
        };
        let source_kind = match source_impl_kind_at(path, name) {
            Ok(kind) => kind,
            // A pinned path that cannot be classified is unavailable for this
            // order check; do not make unrelated unreachable metadata regress.
            Err(_) if unreachable => continue,
            Err(error) => {
                mism.push(error);
                continue;
            }
        };
        if snap.impl_kind == "hand_written" && !c.scan.contains_key(name) {
            mism.push(format!(
                "hand-written wire type {name} is in the snapshot but has no scan entry — protocol version change required"
            ));
            continue;
        }
        if source_kind == SourceImplKind::HandWritten && snap.impl_kind == "hand_written" {
            continue; // hand-written wire shape retains its explicit oracle
        }
        let rec = if paths.len() > 1 {
            match scan_definition_at(path, name) {
                Ok((Some(rec), _)) => rec,
                Ok((None, _)) => {
                    mism.push(format!(
                        "snapshot path pin for ambiguous wire type {name} selects {}, but no scan entry was found there — \
                         protocol version change required",
                        path.display()
                    ));
                    continue;
                }
                Err(error) => {
                    mism.push(format!("cannot rescan pinned wire type {name}: {error}"));
                    continue;
                }
            }
        } else {
            match c.scan.get(name) {
                Some(rec) => rec.clone(),
                None => {
                    mism.push(format!(
                        "wire type {name} is in the snapshot but no longer defined in the crate — \
                         protocol version change required"
                    ));
                    continue;
                }
            }
        };
        check_classified_type(name, snap, &rec, source_kind, &mut mism);
    }
    mism
}

/// Report only the two explicit cross-kind disagreements. Source classification
/// controls declaration-order comparison; handwritten Serialize + Deserialize
/// retains its external shape oracle. A snapshot entry that lists `decode_helpers`
/// marks a plain derive whose `Deserialize` delegates a field to a hand-written helper
/// (`Filter`, `DurabilityOverride`): its source is plain-derived by design, so that
/// pair is no disagreement and its declaration order is still pinned below.
fn check_classified_type(
    name: &str,
    snap: &SnapshotType,
    rec: &ScanEntry,
    source_kind: SourceImplKind,
    mism: &mut Vec<String>,
) {
    let derived_with_helpers = source_kind == SourceImplKind::PlainDerived
        && snap.impl_kind == "hand_written"
        && !snap.decode_helpers.is_empty();
    let classification_mismatch = !derived_with_helpers
        && matches!(
            (source_kind, snap.impl_kind.as_str()),
            (SourceImplKind::PlainDerived, "hand_written")
                | (SourceImplKind::HandWritten, "derived")
        );
    if classification_mismatch {
        mism.push(format!(
            "wire type {name}: snapshot impl={} but source impl={} — \
             implementation classification mismatch",
            snap.impl_kind,
            source_kind.label()
        ));
    }
    if source_kind == SourceImplKind::WireCodecDerived {
        let retired = retired_keys(&rec.container);
        if !retired.is_empty() {
            mism.push(format!(
                "wire type {name}: WireCodec source carries retired serde container \
                 attributes {retired:?}"
            ));
        }
        check_one_type(name, snap, &with_retired_attrs(snap, rec), mism);
    } else if source_kind.pins_declaration_order() {
        check_one_type(name, snap, rec, mism);
    }
}

/// Container serde keys that only shaped the removed named form.
fn retired_keys(flags: &SerdeFlags) -> Vec<String> {
    flags
        .canonical()
        .into_iter()
        .map(|(key, _)| key)
        .filter(|key| {
            matches!(key.as_str(), "remote" | "tag" | "content" | "untagged")
                || (key.starts_with("rename_all") && !key.starts_with("rename_all_fields"))
        })
        .collect()
}

/// The snapshot keeps the named layout of the enums converted under
/// `remote = "Self"`, which their numeric-only source no longer declares:
/// restore it before the compare. Every other attribute stays source-owned.
fn with_retired_attrs(snap: &SnapshotType, rec: &ScanEntry) -> ScanEntry {
    let mut restored = rec.clone();
    if !snap.serde.iter().any(|attr| attr.name == "remote") {
        return restored;
    }
    for attr in &snap.serde {
        match attr.name.as_str() {
            "remote" => restored.container.remote = attr.value.clone(),
            "tag" => restored.container.tag = attr.value.clone(),
            "content" => restored.container.content = attr.value.clone(),
            "untagged" => restored.container.untagged = true,
            "rename_all" => restored.container.rename_all = attr.value.clone(),
            _ => {}
        }
    }
    let rule = restored.container.rename_all.clone();
    for variant in &mut restored.variants {
        variant.wire = variant_wire(&variant.name, variant.flags.rename(), rule.as_deref());
    }
    restored
}

fn fail(mism: &mut Vec<String>, type_name: &str, position: &str, expected: &str, actual: &str) {
    mism.push(format!(
        "wire type {type_name} at {position}: expected {expected}, actual {actual} — \
         protocol version change required"
    ));
}

/// CHECK 1 — order pin for one derived type. Reports ALL mismatches by
/// pushing into `mism` (never early-returns past a list-length guard).
pub(in super::super) fn check_one_type(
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
