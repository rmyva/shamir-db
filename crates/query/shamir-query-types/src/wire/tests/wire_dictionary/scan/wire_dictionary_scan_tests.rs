//! Wire-dictionary pinning test (WIRE-DICT-1; design §3.2).
//!
//! The protocol dictionary is the declaration order of every wire struct
//! field and enum variant. A `syn` scan rebuilds the table from crate source
//! and compares it with the committed snapshot:
//!
//! - CHECK 1 (order pin): every derived snapshot type must retain its kind,
//!   member names/order, effective wire names, source member types, and
//!   wire-shape serde attributes. Reorders, renames, retags, and adapter
//!   swaps require a protocol version change. The numbers of members, the
//!   explicit variant ids and the retired ids are exact. All mismatches are
//!   reported together.
//! - CHECK 2 (completeness): starting from fixed roots [`DbRequest`,
//!   `DbResponse`], traversal follows member types, snapshot `requires`
//!   edges, and serde conversion targets. Every snapshot entry, including
//!   external entries, must be visited or carry `unreachable_reason`;
//!   reachable crate types missing from the snapshot fail regardless of
//!   impl kind. The snapshot roots list cannot shrink this traversal.
//! - CHECK 3 (hand-written impls): skips positional comparison, requires
//!   scan-visible types to exist, and still applies CHECK 2. Their members
//!   are accounted for by name (`fixtures/hand_written_members_tests.rs`).
//!
//! What the scan cannot see, the numbers and bytes of handwritten codecs and
//! of external types, is proven on the bytes (`vectors/truth`). External
//! entries must be reached or explain their exclusion.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use serde::Deserialize;
use syn::visit::Visit;

use super::wire_dictionary_scan_authorization::check_inline_qualified_type_references;
use super::wire_dictionary_scan_source::{collect_items, collect_rs_files, ScanEntry};

pub(super) use super::parts::{
    check_all_types, check_completeness, check_one_type, check_snapshot_sanity, reachable,
    FIXED_ROOTS, PRIMITIVES,
};

// ---------------------------------------------------------------------------
// Typed snapshot model (schema_version 1)
// ---------------------------------------------------------------------------

#[derive(Deserialize, Debug)]
pub(in super::super) struct Snapshot {
    pub(super) schema_version: u32,
    pub(super) roots: Vec<String>,
    pub(in super::super) types: BTreeMap<String, SnapshotType>,
}

#[derive(Deserialize, Debug)]
pub(in super::super) struct SnapshotType {
    #[serde(rename = "crate")]
    pub(in super::super) crate_name: String,
    /// OPTIONAL: an in-crate entry MUST carry a non-empty path and an
    /// external-crate entry MUST NOT — enforced by `validate_snapshot_model`.
    #[serde(default)]
    pub(in super::super) path: Option<String>,
    pub(in super::super) kind: String,
    #[serde(rename = "impl")]
    pub(in super::super) impl_kind: String,
    pub(in super::super) verdict: String,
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
    pub(in super::super) serde: Vec<SnapAttr>,
    #[serde(default)]
    pub(in super::super) fields: Vec<SnapField>,
    #[serde(default)]
    pub(in super::super) variants: Vec<SnapVariant>,
    /// Retired numbers, refused by the codec.
    #[serde(default)]
    pub(in super::super) reserved: Vec<u64>,
}

/// One structured serde attribute from the snapshot (`{"name","value"}`).
#[derive(Deserialize, Debug, Clone, PartialEq, Eq)]
pub(in super::super) struct SnapAttr {
    pub(in super::super) name: String,
    /// Present ONLY for value-carrying attributes; flags carry none.
    #[serde(default)]
    pub(in super::super) value: Option<String>,
}

/// One hand-written decode helper owned by a snapshot entry.
#[derive(Deserialize, Debug, Clone)]
pub(super) struct SnapHelper {
    pub(in super::super) name: String,
    pub(super) file: String,
}

#[derive(Deserialize, Debug)]
pub(in super::super) struct SnapField {
    pub(in super::super) name: String,
    /// effective wire name pinned by the scanner's rename/rename_all rules
    #[serde(default)]
    pub(in super::super) wire: String,
    #[serde(rename = "type", default)]
    pub(in super::super) ty: String,
    #[serde(default)]
    pub(in super::super) serde: Vec<SnapAttr>,
}

#[derive(Deserialize, Debug)]
pub(in super::super) struct SnapVariant {
    pub(in super::super) name: String,
    /// The number of the variant, where it is not its position.
    #[serde(default)]
    pub(in super::super) id: Option<u64>,
    pub(in super::super) shape: String,
    /// effective wire name pinned by the scanner's rename/rename_all rules
    #[serde(default)]
    pub(in super::super) wire: String,
    #[serde(default)]
    pub(in super::super) serde: Vec<SnapAttr>,
    #[serde(default)]
    pub(in super::super) fields: Vec<SnapField>,
}

// ---------------------------------------------------------------------------
// Shared corpus (parsed once, shared by the checks)
// ---------------------------------------------------------------------------

pub(in super::super) struct Corpus {
    pub(in super::super) scan: BTreeMap<String, ScanEntry>,
    /// crate type alias name → target type string (`Item::Type`)
    pub(in super::super) aliases: BTreeMap<String, String>,
    pub(in super::super) snapshot: Snapshot,
    /// type name → defining files, ONE ENTRY PER DEFINITION: a name with a
    /// list longer than one is AMBIGUOUS (even if both definitions sit in
    /// the SAME file); any resolution to it fails unless the snapshot entry
    /// pins the qualifying path.
    pub(in super::super) defining: BTreeMap<String, Vec<PathBuf>>,
}

pub(in super::super) fn snapshot_file() -> PathBuf {
    super::wire_dictionary_scan_authorization::snapshot_file()
        .expect("wire snapshot path must resolve")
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
        let snapshot_value = super::wire_dictionary_scan_authorization::snapshot_json()
            .unwrap_or_else(|error| panic!("wire snapshot parse failed: {error}"));
        let snapshot_types = snapshot_value
            .get("types")
            .and_then(serde_json::Value::as_object)
            .unwrap_or_else(|| {
                panic!(
                    "snapshot {} has no `types` object",
                    snapshot_file().display()
                )
            });
        let types = snapshot_types
            .iter()
            .map(|(name, value)| {
                let ty: SnapshotType =
                    serde_json::from_value(value.clone()).unwrap_or_else(|error| {
                        panic!(
                            "cannot decode snapshot type {name} in {}: {error}",
                            snapshot_file().display()
                        )
                    });
                (name.clone(), ty)
            })
            .collect();
        let roots = snapshot_value
            .get("roots")
            .and_then(serde_json::Value::as_array)
            .unwrap_or_else(|| {
                panic!(
                    "snapshot {} has no `roots` array",
                    snapshot_file().display()
                )
            })
            .iter()
            .map(|root| {
                root.as_str()
                    .unwrap_or_else(|| panic!("snapshot root is not a string"))
                    .to_owned()
            })
            .collect();
        let schema_version = snapshot_value
            .get("schema_version")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or_else(|| {
                panic!(
                    "snapshot {} has no integer schema_version",
                    snapshot_file().display()
                )
            }) as u32;
        let snapshot = Snapshot {
            schema_version,
            roots,
            types,
        };
        validate_snapshot_model(&snapshot)
            .unwrap_or_else(|error| panic!("snapshot model violation: {error}"));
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
/// `TransactionInfo::deserialize`, and `nonzero_u64_wire::Wire` inside the
/// durability hook.)
pub(super) fn verify_decode_helpers(snapshot: &Snapshot) -> Result<(), String> {
    for (owner, t) in &snapshot.types {
        for h in &t.decode_helpers {
            // Snapshot `file` is crate-relative, like the entry `path`. A pin
            // naming a retired flat file resolves to the module FOLDER it used
            // to name: `<module>.rs` candidates are the folder's `mod.rs` and
            // every source file under `<module>/`.
            let mut candidates = owner_file_candidates(&h.file);
            if candidates.is_empty() {
                candidates.push(Path::new(env!("CARGO_MANIFEST_DIR")).join(&h.file));
            }
            let mut found: Option<String> = None;
            let mut read_errors = Vec::new();
            for file in &candidates {
                let text = match fs::read_to_string(file) {
                    Ok(text) => text,
                    Err(e) => {
                        read_errors.push(format!("{}: {e}", file.display()));
                        continue;
                    }
                };
                let ast = match syn::parse_file(&text) {
                    Ok(ast) => ast,
                    Err(e) => {
                        read_errors.push(format!("cannot parse {}: {e}", file.display()));
                        continue;
                    }
                };
                let mut finder = HelperFinder {
                    name: &h.name,
                    found: false,
                };
                finder.visit_file(&ast);
                if finder.found {
                    found = Some(file.display().to_string());
                    break;
                }
            }
            if found.is_none() {
                return Err(format!(
                    "decode helper `{}` is NOT defined (as a struct or enum with exactly that \
                     name) under pin {} (tried {} {} — read errors: {}) — owner snapshot type \
                     {owner} claims it",
                    h.name,
                    h.file,
                    candidates.len(),
                    if candidates.len() == 1 {
                        "file"
                    } else {
                        "files"
                    },
                    if read_errors.is_empty() {
                        "none".to_string()
                    } else {
                        read_errors.join("; ")
                    },
                ));
            }
        }
    }
    Ok(())
}

/// Candidate owner files for a crate-relative `src/...` pin: the pin as-is,
/// then — when the pin names a module that is now a FOLDER — the folder's
/// `mod.rs` and every `.rs` file under the folder, in deterministic order.
fn owner_file_candidates(pin: &str) -> Vec<PathBuf> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let direct = root.join(pin);
    let mut out = Vec::new();
    if direct.is_file() {
        out.push(direct);
        return out;
    }
    let folder = match pin.strip_suffix(".rs") {
        Some(stem) => root.join(stem),
        None => root.join(pin),
    };
    let mod_rs = folder.join("mod.rs");
    if mod_rs.is_file() {
        out.push(mod_rs);
    }
    if folder.is_dir() {
        let mut files = Vec::new();
        if collect_rs_files(&folder, &mut files).is_ok() {
            files.sort();
            out.extend(files);
        }
    }
    out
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
