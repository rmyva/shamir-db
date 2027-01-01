//! syn::Type-based completeness walk for the wire-dictionary pinning test
//! (WIRE-DICT-1, CHECK 2). Split out of `wire_dictionary_scan_tests.rs`
//! (file size cap): the transparent-wrapper allowlist, the per-head edge
//! rules, ambiguous-name disambiguation and the `reachable_syn` closure.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use syn::ext::IdentExt;
use syn::visit::Visit;

use super::wire_dictionary_scan_source::{collect_items, ScanEntry};
pub(super) use super::wire_dictionary_scan_tests::{Corpus, SnapshotType, PRIMITIVES};

/// Transparent-wrapper / container heads the completeness walk DOES NOT
/// treat as wire names: it recurses into ALL their type arguments instead.
/// (`&T`, slices `[T]`, arrays `[T; N]` and tuples `(A, B, ...)` are handled
/// structurally by the syn walker; `()` contributes nothing and must NOT
/// fail.)
const WRAPPER_HEADS: &[&str] = &[
    "Box", "Arc", "Rc", "Option", "Vec", "VecDeque", "HashMap", "BTreeMap", "HashSet", "BTreeSet",
    "IndexMap", "IndexSet",
];

/// Map/set heads with their own snapshot entry (e.g. TMap/TSet); args followed.
const MAPSET_HEADS: &[&str] = &["TMap", "TSet"];

pub(in crate::wire::tests::wire_dictionary) fn source_impl_kind_from_source(
    source: &str,
    type_name: &str,
) -> Result<SourceImplKind, String> {
    let ast = syn::parse_file(source)
        .map_err(|error| format!("cannot parse implementation source: {error}"))?;
    let mut finder = SourceImplFinder {
        type_name,
        ..SourceImplFinder::default()
    };
    finder.visit_file(&ast);
    if finder.definition_count == 0 {
        return Err(format!("source does not define type `{type_name}`"));
    }
    if finder.definition_count != 1 {
        return Err(format!(
            "source defines type `{type_name}` {} times; implementation classification requires one exact definition",
            finder.definition_count
        ));
    }
    Ok(finder.classify())
}

/// Local, cycle-free cfg-test detector: scan/typegraph must NOT import the
/// ledger tree's `attr_utils` (that would create a scan -> ledger module
/// cycle), so the check is duplicated here. For ITEM gating only a DIRECT
/// `#[cfg(test)]` counts: a `cfg_attr(test, derive(Deserialize))` attribute
/// adds a derive in test builds but leaves the item a PRODUCTION declaration,
/// so it must never hide the whole item; the nested-derive skip is handled
/// separately inside `inspect_attribute_meta`.
fn attrs_have_cfg_test(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().any(|attr| {
        if attr.path().is_ident("cfg") {
            return attr
                .parse_args::<syn::Meta>()
                .is_ok_and(|meta| matches!(&meta, syn::Meta::Path(p) if p.is_ident("test")));
        }
        // NOTE: no `cfg_attr` branch here on purpose: a `cfg_attr(test, ...)`
        // attribute gates only its NESTED attribute (skipped in
        // `inspect_attribute_meta`), never the item it decorates.
        false
    })
}

pub(in crate::wire::tests::wire_dictionary) fn source_impl_kind_at(
    path: &Path,
    type_name: &str,
) -> Result<SourceImplKind, String> {
    let source = fs::read_to_string(path).map_err(|error| {
        format!(
            "cannot read implementation source {}: {error}",
            path.display()
        )
    })?;
    source_impl_kind_from_source(&source, type_name)
        .map_err(|error| format!("cannot classify source implementation for {type_name}: {error}"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::wire::tests::wire_dictionary) enum SourceImplKind {
    PlainDerived,
    WireCodecDerived,
    HandWritten,
    /// `#[derive(Serialize)]` only (no `derive(Deserialize)`), a hand-written
    /// `impl Deserialize` for the type, no `impl Serialize`, no `WireCodec`,
    /// and no `serde(remote)`: the encode half is a plain derive while the
    /// decode half is a hand-written impl over a local `Fields` mirror
    /// struct (for `TransactionInfo`). The derived `Serialize` writes the
    /// type's declared field order, so this kind STILL PINS DECLARATION
    /// ORDER via the generic snapshot-vs-scan positional compare; the
    /// local-`Fields` mirror proof covers decoder field-order drift on top.
    /// STRUCTS ONLY: an enum can never take this kind (derive(Serialize) +
    /// `impl Deserialize` on an enum classifies as `Mixed`).
    DerivedSerializeManualDeserialize,
    Mixed,
}

impl SourceImplKind {
    pub(in crate::wire::tests::wire_dictionary) fn label(self) -> &'static str {
        match self {
            Self::PlainDerived => "plain-derived",
            Self::WireCodecDerived => "WireCodec-derived",
            Self::HandWritten => "hand-written",
            Self::DerivedSerializeManualDeserialize => "derived-serialize/manual-deserialize",
            Self::Mixed => "mixed/incomplete",
        }
    }

    pub(in crate::wire::tests::wire_dictionary) fn pins_declaration_order(self) -> bool {
        // Every kind whose representation depends on declaration order is
        // pinned. `DerivedSerializeManualDeserialize` derives `Serialize`, so
        // the declared field/variant sequence directly determines the encoded
        // bytes and is asserted by `check_one_type` against the snapshot; the
        // separate local-`Fields` mirror proof covers only decoder field-order
        // drift and does not replace the snapshot-vs-Serialize order pin.
        matches!(
            self,
            Self::PlainDerived | Self::WireCodecDerived | Self::DerivedSerializeManualDeserialize
        )
    }
}

#[derive(Default)]
struct SourceImplFinder<'a> {
    type_name: &'a str,
    definition_count: usize,
    /// Whether the (last seen) matching definition is a struct. Only a struct
    /// may take the `DerivedSerializeManualDeserialize` classification: an
    /// enum with `derive(Serialize)` + `impl Deserialize` stays `Mixed`.
    definition_is_struct: bool,
    derive_serialize: bool,
    derive_deserialize: bool,
    derive_wire_codec: bool,
    remote_value: Option<String>,
    impl_serialize: bool,
    impl_deserialize: bool,
}

impl SourceImplFinder<'_> {
    fn classify(&self) -> SourceImplKind {
        let has_derive = self.derive_serialize || self.derive_deserialize || self.derive_wire_codec;
        let has_impl = self.impl_serialize || self.impl_deserialize;
        if has_derive && has_impl {
            // Exactly this shape, checked BEFORE the generic Mixed branch:
            // derive(Serialize) only, a hand-written Deserialize impl, no
            // Serialize impl, no WireCodec derive, and no
            // serde(remote). Every other derive+impl combination stays Mixed.
            if self.derive_serialize
                && !self.derive_deserialize
                && !self.derive_wire_codec
                && self.remote_value.is_none()
                && self.impl_deserialize
                && !self.impl_serialize
                && self.definition_is_struct
            {
                return SourceImplKind::DerivedSerializeManualDeserialize;
            }
            return SourceImplKind::Mixed;
        }
        // Retired named-form attributes on such a type are CHECK 1 mismatches.
        if self.derive_wire_codec {
            return SourceImplKind::WireCodecDerived;
        }
        if self.derive_serialize && self.derive_deserialize {
            return if self.remote_value.is_none() {
                SourceImplKind::PlainDerived
            } else {
                SourceImplKind::Mixed
            };
        }
        if self.impl_serialize && self.impl_deserialize {
            return if self
                .remote_value
                .as_deref()
                .is_none_or(|remote| remote == "Self")
            {
                SourceImplKind::HandWritten
            } else {
                SourceImplKind::Mixed
            };
        }
        SourceImplKind::Mixed
    }

    fn inspect_definition(&mut self, ident: &syn::Ident, attrs: &[syn::Attribute]) {
        if ident.unraw() != self.type_name {
            return;
        }
        self.definition_count += 1;
        self.definition_is_struct = false;
        for attr in attrs {
            self.inspect_attribute_meta(&attr.meta);
        }
    }

    fn inspect_attribute_meta(&mut self, meta: &syn::Meta) {
        let syn::Meta::List(list) = meta else {
            return;
        };
        if list.path.is_ident("derive") {
            let parsed = list.parse_args_with(
                syn::punctuated::Punctuated::<syn::Path, syn::Token![,]>::parse_terminated,
            );
            if let Ok(paths) = parsed {
                self.inspect_derive_paths(&paths);
            }
        } else if list.path.is_ident("serde") {
            let parsed = list.parse_args_with(
                syn::punctuated::Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated,
            );
            if let Ok(metas) = parsed {
                for meta in metas {
                    if let syn::Meta::NameValue(value) = meta {
                        if value.path.is_ident("remote") {
                            if let syn::Expr::Lit(expr) = value.value {
                                if let syn::Lit::Str(remote) = expr.lit {
                                    self.remote_value = Some(remote.value());
                                }
                            }
                        }
                    }
                }
            }
        } else if list.path.is_ident("cfg_attr") {
            let parsed = list.parse_args_with(
                syn::punctuated::Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated,
            );
            if let Ok(metas) = parsed {
                // A cfg(test)-gated nested attribute (e.g.
                // `cfg_attr(test, derive(Deserialize))`) must NOT be counted
                // toward the classification: only a DIRECT cfg(test) is
                // recognized as the gate, any other predicate is recursed
                // into as before.
                let gated_on_test = matches!(
                    metas.first(),
                    Some(syn::Meta::Path(p)) if p.is_ident("test")
                );
                if !gated_on_test {
                    for nested in metas.iter().skip(1) {
                        self.inspect_attribute_meta(nested);
                    }
                }
            }
        }
    }

    fn inspect_derive_paths(
        &mut self,
        paths: &syn::punctuated::Punctuated<syn::Path, syn::Token![,]>,
    ) {
        for path in paths {
            if let Some(last) = path.segments.last() {
                match last.ident.to_string().as_str() {
                    "Serialize" => self.derive_serialize = true,
                    "Deserialize" => self.derive_deserialize = true,
                    "WireCodec" => self.derive_wire_codec = true,
                    _ => {}
                }
            }
        }
    }
}

impl<'ast> Visit<'ast> for SourceImplFinder<'_> {
    fn visit_item_mod(&mut self, item: &'ast syn::ItemMod) {
        // Test-only code must not influence the classification: a
        // `#[cfg(test)]` module's types, derives and impls are invisible
        // here (a test-only `impl Deserialize` must never take the new
        // `DerivedSerializeManualDeserialize` kind, and a test-gated struct
        // must not satisfy the uniqueness checks).
        if attrs_have_cfg_test(&item.attrs) {
            return;
        }
        syn::visit::visit_item_mod(self, item);
    }

    fn visit_item_struct(&mut self, item: &'ast syn::ItemStruct) {
        if attrs_have_cfg_test(&item.attrs) {
            return;
        }
        self.inspect_definition(&item.ident, &item.attrs);
        if item.ident.unraw() == self.type_name {
            self.definition_is_struct = true;
        }
        syn::visit::visit_item_struct(self, item);
    }

    fn visit_item_enum(&mut self, item: &'ast syn::ItemEnum) {
        if attrs_have_cfg_test(&item.attrs) {
            return;
        }
        self.inspect_definition(&item.ident, &item.attrs);
        syn::visit::visit_item_enum(self, item);
    }

    fn visit_item_impl(&mut self, item: &'ast syn::ItemImpl) {
        // A `#[cfg(test)]` impl (e.g. a test-only `impl Deserialize`) is
        // invisible to the classification. A PRODUCTION impl stays counted
        // regardless of its methods: nested `#[cfg(test)]` methods inside a
        // production impl never convert the impl itself (the impl-level
        // flags are set here, before any method is visited).
        if attrs_have_cfg_test(&item.attrs) {
            return;
        }
        let matching_type = match item.self_ty.as_ref() {
            syn::Type::Path(path) => path
                .path
                .segments
                .last()
                .is_some_and(|segment| segment.ident.unraw() == self.type_name),
            _ => false,
        };
        if matching_type {
            if let Some((_, trait_path, _)) = &item.trait_ {
                if let Some(trait_name) = trait_path
                    .segments
                    .last()
                    .map(|segment| segment.ident.to_string())
                {
                    match trait_name.as_str() {
                        "Serialize" => self.impl_serialize = true,
                        "Deserialize" => self.impl_deserialize = true,
                        _ => {}
                    }
                }
            }
        }
        syn::visit::visit_item_impl(self, item);
    }
}

pub(super) fn syn_type_edges(
    ty: &syn::Type,
    allowed_heads: &BTreeSet<String>,
    generic_aliases: &BTreeSet<String>,
    definitions: &std::collections::BTreeMap<String, Vec<PathBuf>>,
    pinned_paths: &std::collections::BTreeMap<String, PathBuf>,
) -> Result<Vec<String>, String> {
    match ty {
        syn::Type::Reference(r) => syn_type_edges(
            &r.elem,
            allowed_heads,
            generic_aliases,
            definitions,
            pinned_paths,
        ),
        syn::Type::Slice(s) => syn_type_edges(
            &s.elem,
            allowed_heads,
            generic_aliases,
            definitions,
            pinned_paths,
        ),
        syn::Type::Array(a) => syn_type_edges(
            &a.elem,
            allowed_heads,
            generic_aliases,
            definitions,
            pinned_paths,
        ),
        syn::Type::Paren(p) => syn_type_edges(
            &p.elem,
            allowed_heads,
            generic_aliases,
            definitions,
            pinned_paths,
        ),
        syn::Type::Group(g) => syn_type_edges(
            &g.elem,
            allowed_heads,
            generic_aliases,
            definitions,
            pinned_paths,
        ),
        syn::Type::Tuple(t) => {
            let mut out = Vec::new();
            for element in &t.elems {
                out.extend(syn_type_edges(
                    element,
                    allowed_heads,
                    generic_aliases,
                    definitions,
                    pinned_paths,
                )?);
            }
            Ok(out)
        }
        syn::Type::Path(p) if p.qself.is_none() => {
            path_edges(
                &p.path,
                allowed_heads,
                generic_aliases,
                definitions,
                pinned_paths,
            )
        }
        other => Err(format!("unsupported type `{}` (bare Fn / macro / impl Trait / raw pointer / trait object / qself are not wire types)", ty_to_string(other))),
    }
}

fn path_edges(
    path: &syn::Path,
    allowed_heads: &BTreeSet<String>,
    generic_aliases: &BTreeSet<String>,
    definitions: &std::collections::BTreeMap<String, Vec<PathBuf>>,
    pinned_paths: &std::collections::BTreeMap<String, PathBuf>,
) -> Result<Vec<String>, String> {
    let last = path
        .segments
        .last()
        .ok_or_else(|| "malformed empty path type".to_string())?;
    let head = last.ident.unraw().to_string();
    let qualified = path.segments.len() > 1;
    if qualified {
        // Only an AMBIGUOUS name needs the exact pin; a unique definition resolves by name (re-exports such as
        // `crate::wire::repl::ReplRequest` name a module that is not the defining file's own path).
        if let Some(paths) = definitions.get(&head).filter(|paths| paths.len() > 1) {
            let display = super::wire_dictionary_scan_typegraph::path_to_string(&None, path);
            let candidates: Vec<String> = paths.iter().map(|p| p.display().to_string()).collect();
            let Some(pinned_path) = pinned_paths.get(&head) else {
                return Err(format!(
                    "qualified type path `{display}` has no unique exact snapshot path pin for `{head}`; candidate definitions: {candidates:?}"
                ));
            };
            let qualified_modules = qualified_module_path(path);
            let matching: Vec<&PathBuf> = qualified_modules
                .as_ref()
                .map(|modules| {
                    paths
                        .iter()
                        .filter(|candidate| source_module_path(candidate).as_ref() == Some(modules))
                        .collect()
                })
                .unwrap_or_default();
            if matching.len() != 1 || matching[0] != pinned_path {
                return Err(format!(
                    "qualified type path `{display}` does not resolve to the unique pinned definition `{}`; candidate definitions: {candidates:?}",
                    pinned_path.display()
                ));
            }
        }
    }
    let wrapper = WRAPPER_HEADS.contains(&head.as_str());
    let mapset = MAPSET_HEADS.contains(&head.as_str());
    if !allowed_heads.contains(&head) && !wrapper {
        return Err(format!(
            "type path `{}` resolves to no snapshot entry, crate scan entry, alias or primitive",
            super::wire_dictionary_scan_typegraph::path_to_string(&None, path)
        ));
    }
    match &last.arguments {
        syn::PathArguments::None => Ok(vec![head]),
        syn::PathArguments::AngleBracketed(args) => {
            if generic_aliases.contains(&head) {
                return Err(format!("generic type alias `{head}<...>` used with arguments — generic aliases are not modelable wire types"));
            }
            let mut out = Vec::new();
            if mapset {
                if !allowed_heads.contains(&head) {
                    return Err(format!("generic type head `{head}` resolves to no snapshot entry, crate scan entry, alias or primitive"));
                }
                out.push(head.clone());
            } else if !wrapper {
                out.push(head.clone());
            }
            for arg in &args.args {
                match arg {
                    syn::GenericArgument::Type(t) => {
                        out.extend(syn_type_edges(
                            t,
                            allowed_heads,
                            generic_aliases,
                            definitions,
                            pinned_paths,
                        )?);
                    }
                    syn::GenericArgument::Lifetime(_) | syn::GenericArgument::Const(_) => {}
                    _ => return Err(format!("unsupported generic argument in `{head}<...>`")),
                }
            }
            Ok(out)
        }
        syn::PathArguments::Parenthesized(_) => Err(format!(
            "unsupported Fn-style type `{head}(...)` — not a wire type"
        )),
    }
}

fn qualified_module_path(path: &syn::Path) -> Option<Vec<String>> {
    let mut modules: Vec<String> = path
        .segments
        .iter()
        .take(path.segments.len().checked_sub(1)?)
        .map(|segment| segment.ident.unraw().to_string())
        .collect();
    if modules.first().is_some_and(|segment| segment == "crate") {
        modules.remove(0);
    }
    if modules
        .iter()
        .any(|segment| segment == "self" || segment == "super")
    {
        return None;
    }
    Some(modules)
}

/// Convert a defining source file to its exact Rust module path below this crate's `src`.
/// No suffix matching is used: qualified paths must identify all module components.
fn source_module_path(path: &Path) -> Option<Vec<String>> {
    let crate_src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let relative = if path.is_absolute() {
        path.strip_prefix(&crate_src).ok()?.to_path_buf()
    } else if path
        .components()
        .next()
        .is_some_and(|component| component.as_os_str() == std::ffi::OsStr::new("src"))
    {
        path.strip_prefix("src").ok()?.to_path_buf()
    } else {
        path.to_path_buf()
    };
    let mut modules: Vec<String> = relative
        .parent()?
        .components()
        .filter_map(|component| match component {
            std::path::Component::Normal(part) => Some(part.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect();
    let file_stem = relative.file_stem()?.to_string_lossy();
    if file_stem != "mod" && file_stem != "lib" {
        modules.push(file_stem.into_owned());
    }
    Some(modules)
}

/// Names any generic head may resolve to without failing.
fn allowed_heads(c: &Corpus) -> BTreeSet<String> {
    let mut out: BTreeSet<String> = PRIMITIVES.iter().map(|s| s.to_string()).collect();
    out.extend(WRAPPER_HEADS.iter().map(|s| s.to_string()));
    out.extend(c.scan.keys().cloned());
    out.extend(c.aliases.keys().cloned());
    out.extend(c.snapshot.types.keys().cloned());
    out.extend(EXCLUDED_TYPE_NAMES.iter().map(|s| s.to_string()));
    out
}

pub(in super::super) fn validate_snapshot_path_pin(
    name: &str,
    snapshot_path: Option<&str>,
    definitions: Option<&[PathBuf]>,
) -> Result<(), String> {
    let Some(pinned) = snapshot_path else {
        return Err(format!(
            "wire type {name} has no snapshot path pin; update the snapshot path pin for {name}"
        ));
    };
    let Some(paths) = definitions else {
        return Err(format!("wire type {name} exact path pin `{pinned}` has no definition; update the snapshot path pin for {name}"));
    };
    if snapshot_pinned_path_from_value(pinned, paths) {
        return Ok(());
    }
    Err(format!("wire type {name} exact path pin `{pinned}` does not match definitions {paths:?}; update the snapshot path pin for {name}"))
}

/// Exact match, or a retired flat-file pin (`<module>.rs`) matching a file
/// under the folder module `<module>/` that replaced it.
fn pin_matches_definition(pin_norm: &str, def_norm: &str) -> bool {
    def_norm == pin_norm
        || (pin_norm.ends_with(".rs")
            && def_norm
                .strip_prefix(pin_norm.trim_end_matches(".rs"))
                .is_some_and(|rest| rest.starts_with('/') || rest.starts_with('\\')))
}

/// Normalized crate-relative form (`src/...` slash-separated) of a scanned
/// definition path, absolute or already relative.
fn definition_norm(def: &Path, crate_src: &Path) -> Option<String> {
    let relative = if def.is_absolute() {
        def.strip_prefix(crate_src).ok()?
    } else {
        def.strip_prefix("src").unwrap_or(def)
    };
    Some(
        Path::new("src")
            .join(relative)
            .to_string_lossy()
            .replace('\\', "/"),
    )
}

fn snapshot_pinned_path_from_value(snapshot_path: &str, paths: &[PathBuf]) -> bool {
    let normalized = snapshot_path.replace('\\', "/");
    let crate_src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let matches = paths
        .iter()
        .filter(|def| {
            definition_norm(def, &crate_src)
                .is_some_and(|def_norm| pin_matches_definition(&normalized, &def_norm))
        })
        .count();
    matches == 1
}

pub(in super::super) fn snapshot_pinned_path<'a>(
    t: &SnapshotType,
    paths: &'a [PathBuf],
) -> Option<&'a PathBuf> {
    let snapshot_path = t.path.as_deref()?.replace('\\', "/");
    let crate_src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut matching = paths.iter().filter(|definition| {
        definition_norm(definition, &crate_src)
            .is_some_and(|def_norm| pin_matches_definition(&snapshot_path, &def_norm))
    });
    let selected = matching.next()?;
    matching.next().is_none().then_some(selected)
}

pub(in crate::wire::tests::wire_dictionary) fn snapshot_pinned_path_result<'a>(
    name: &str,
    t: &SnapshotType,
    paths: &'a [PathBuf],
) -> Result<&'a PathBuf, String> {
    let pin = t.path.as_deref().ok_or_else(|| {
        format!("wire type {name} has no snapshot path pin; update the snapshot path pin")
    })?;
    validate_snapshot_path_pin(name, Some(pin), Some(paths))?;
    snapshot_pinned_path(t, paths).ok_or_else(|| {
        format!(
            "wire type {name} pin `{pin}` does not select one source definition; update the snapshot path pin"
        )
    })
}

pub(in crate::wire::tests::wire_dictionary) fn snapshot_path_for(
    name: &str,
    snapshot: &SnapshotType,
    paths: &[PathBuf],
) -> Result<PathBuf, String> {
    Ok(snapshot_pinned_path_result(name, snapshot, paths)?.to_path_buf())
}

/// corpus is intentionally keyed by name and retains only the first entry;
/// parsing this file locally selects the pinned definition instead.
pub(in super::super) fn scan_definition_at(
    path: &Path,
    name: &str,
) -> Result<(Option<ScanEntry>, Option<String>), String> {
    let text = fs::read_to_string(path)
        .map_err(|e| format!("cannot read pinned definition file {}: {e}", path.display()))?;
    let ast = syn::parse_file(&text).map_err(|e| {
        format!(
            "cannot parse pinned definition file {}: {e}",
            path.display()
        )
    })?;
    let mut scan = std::collections::BTreeMap::new();
    let mut aliases = std::collections::BTreeMap::new();
    let mut defining = std::collections::BTreeMap::new();
    let mut errs = Vec::new();
    collect_items(
        &ast.items,
        &mut scan,
        &mut aliases,
        &mut defining,
        path,
        &mut errs,
    );
    if !errs.is_empty() {
        return Err(format!(
            "pinned definition file {} has scan errors: {}",
            path.display(),
            errs.join("; ")
        ));
    }
    Ok((scan.remove(name), aliases.remove(name)))
}

/// Pure reachability closure over the corpus with the syn::Type walker.
/// Returns every name transitively reachable from `roots`, including the
/// roots, or an Err naming the type AND field of any unsupported/malformed
/// member type.
///
/// Termination: a `visited` set guards the worklist. `QueryValue` is a
/// TERMINAL node (hand-written self-describing impl — see its doc).
pub(in super::super) fn reachable_syn(
    c: &Corpus,
    roots: &[&str],
) -> Result<BTreeSet<String>, String> {
    let allowed = allowed_heads(c);
    let generic_aliases: BTreeSet<String> = c
        .aliases
        .iter()
        .filter(|(_, target)| target.starts_with("#generic-alias#:"))
        .map(|(k, _)| k.clone())
        .collect();
    let definitions: std::collections::BTreeMap<String, Vec<PathBuf>> = c.defining.clone();
    let mut out = BTreeSet::new();
    for (name, snapshot) in &c.snapshot.types {
        if snapshot.crate_name != "shamir-query-types" {
            continue;
        }
        let Some(paths) = c.defining.get(name) else {
            continue;
        };
        let selected = snapshot_pinned_path_result(name, snapshot, paths)?;
        out.insert((name.clone(), selected.clone()));
    }
    let pinned_paths = out
        .into_iter()
        .collect::<std::collections::BTreeMap<_, _>>();
    let mut visited: BTreeSet<String> = BTreeSet::new();
    let mut worklist: Vec<String> = roots.iter().map(|r| r.to_string()).collect();
    while let Some(name) = worklist.pop() {
        if !visited.insert(name.clone()) {
            continue;
        }
        // `requires` edges are validated and followed even for terminal QueryValue.
        if let Some(t) = c.snapshot.types.get(&name) {
            for r in &t.requires {
                if !c.snapshot.types.contains_key(r) {
                    return Err(format!(
                        "snapshot type {name} requires `{r}` but no snapshot entry of that name exists — the requires edge is dangling"
                    ));
                }
                if !visited.contains(r) {
                    worklist.push(r.clone());
                }
            }
        }
        if name == "QueryValue" {
            continue;
        }
        let mut selected_entry = None;
        let mut selected_alias = None;
        let mut pinned_definition = false;
        if let Some(paths) = c.defining.get(&name) {
            if paths.len() > 1 {
                let pinned_path = c
                    .snapshot
                    .types
                    .get(&name)
                    .map(|snapshot| snapshot_pinned_path_result(&name, snapshot, paths))
                    .transpose()?
                    .map(|path| path.as_path());
                let Some(pinned_path) = pinned_path else {
                    let listed: Vec<String> = paths
                        .iter()
                        .map(|path| path.display().to_string())
                        .collect();
                    return Err(format!(
                        "ambiguous type name `{name}` is defined by {} definitions {listed:?} — the snapshot entry must pin the qualifying `path`",
                        paths.len()
                    ));
                };
                pinned_definition = true;
                (selected_entry, selected_alias) = scan_definition_at(pinned_path, &name)?;
                if selected_entry.is_none() && selected_alias.is_none() {
                    return Err(format!(
                        "snapshot path pin for ambiguous type `{name}` selects {}, but no matching \
                         scan entry or alias was found there",
                        pinned_path.display()
                    ));
                }
            }
        }
        let (entry, alias) = if pinned_definition {
            (selected_entry.as_ref(), selected_alias.as_ref())
        } else {
            (c.scan.get(&name), c.aliases.get(&name))
        };
        let push_edges_ty = |label: &str, ty: &syn::Type| -> Result<Vec<String>, String> {
            syn_type_edges(ty, &allowed, &generic_aliases, &definitions, &pinned_paths)
                .map(|edges| {
                    edges
                        .into_iter()
                        .filter(|edge| !visited.contains(edge))
                        .collect()
                })
                .map_err(|e| format!("in {name} ({label}): {e}"))
        };
        let push_edges = |label: &str, ty_src: &str| -> Result<Vec<String>, String> {
            // Parse on demand into a LOCAL: the corpus (in a `static
            // OnceLock`) must stay Send+Sync, and syn types are not.
            let ty: syn::Type = syn::parse_str(ty_src)
                .map_err(|e| format!("in {name} ({label}): cannot parse `{ty_src}`: {e}"))?;
            push_edges_ty(label, &ty)
        };
        if let Some(entry) = entry {
            for f in &entry.fields {
                push_edges(&format!("field {}", f.name), &f.ty)
                    .map(|edges| worklist.extend(edges))?;
            }
            for v in &entry.variants {
                for f in &v.fields {
                    push_edges(&format!("variant {}::{}", v.name, f.name), &f.ty)
                        .map(|edges| worklist.extend(edges))?;
                }
            }
            // `#[serde(from = "T")]` / `try_from` / `into` conversion
            // targets are part of the wire surface: serde converts through
            // the named type, so it is pinned too (e.g. SchemaOp
            // deserializes FieldRuleWire). Same edge rule for all three:
            // follow the named target type.
            for (label, target) in [
                ("from target", &entry.container.from),
                ("try_from target", &entry.container.try_from),
                ("into target", &entry.container.into),
            ] {
                if let Some(target) = target {
                    let ty: syn::Type = syn::parse_str(target).map_err(|e| {
                        format!("in {name} ({label}): cannot parse `{target}`: {e}")
                    })?;
                    push_edges_ty(label, &ty).map(|edges| worklist.extend(edges))?;
                }
            }
        }
        // crate type aliases expand to their target's members
        if let Some(target) = alias {
            let target = target.strip_prefix("#generic-alias#:").unwrap_or(target);
            let ty: syn::Type = syn::parse_str(target).map_err(|e| {
                format!("in {name} (type alias target): cannot parse `{target}`: {e}")
            })?;
            push_edges_ty("type alias target", &ty).map(|edges| worklist.extend(edges))?;
        }
    }
    Ok(visited)
}

/// Names that can never carry wire keys, deliberately excluded from
/// CHECK 2. Each entry carries its justification.
pub(super) const EXCLUDED_TYPE_NAMES: &[&str] = &[
    // std::num::NonZeroU64 behind `with = "nonzero_u64_wire"`: a bare
    // self-describing integer on the wire, no keys.
    "NonZeroU64",
    // `pub type FieldPath = Vec<String>` (read/core/field_path.rs): a plain
    // array on the wire, no keys. (The closure expands the alias, but the
    // alias name itself is reached and stays excluded here.)
    "FieldPath",
    // shamir-types internals behind the hand-written QueryValue impl; both
    // travel as strings on the wire ("serialized as string" notes). Not
    // reached while the closure stops at QueryValue, kept excluded in case
    // a future wire DTO references them directly.
    "Decimal",
    "BigInt",
    // Where the client read an `IdPath`; the codec of the path leaves it out.
    "FieldIdDictionaryOrigin",
    // Generic parameter of `Value<Key>` inside the QueryValue snapshot
    // entry — a type parameter, not a wire type.
    "Key",
    // shamir-types `Value<K>` — the self-describing value cell behind the
    // `QueryValue` terminal (`pub type QueryValue = Value<String>`). The
    // subscription record rows (`SubscriptionRecord.key` / `.value`,
    // `SubscriptionKeyRecord.key`) carry it DIRECTLY as a literal
    // `QueryValue`-class member (report 451 §2: record data stays literal —
    // string keys, `$` names, bins or nil — no dictionary/operand walk), so
    // the closure reaches the head `Value` without passing through the
    // `QueryValue` terminal stop. Its hand-written serde impl is the same
    // self-describing form (raw scalars, sequences and maps — no per-field
    // keys), so the exclusion carries the identical justification.
    "Value",
];

/// Manual `syn::Type` formatter (syn types do not implement Display and
/// `quote` is not a dev-dependency). Paths are kept as written; only
/// insignificant whitespace is normalized. Unknown variants yield a marker
/// string — never a panic.
pub(super) fn ty_to_string(ty: &syn::Type) -> String {
    match ty {
        syn::Type::Array(a) => format!("[{}; {}]", ty_to_string(&a.elem), expr_to_string(&a.len)),
        syn::Type::Slice(s) => format!("[{}]", ty_to_string(&s.elem)),
        syn::Type::Reference(r) => {
            let lifetime = r
                .lifetime
                .as_ref()
                .map(|l| l.ident.to_string() + " ")
                .unwrap_or_default();
            let mutable = if r.mutability.is_some() { "mut " } else { "" };
            format!("&{lifetime}{mutable}{}", ty_to_string(&r.elem))
        }
        syn::Type::Ptr(p) => {
            let kind = if p.const_token.is_some() {
                "const "
            } else {
                "mut "
            };
            format!("*{kind}{}", ty_to_string(&p.elem))
        }
        syn::Type::Never(_) => "!".to_string(),
        syn::Type::Tuple(t) => {
            let elems: Vec<String> = t.elems.iter().map(ty_to_string).collect();
            if elems.len() == 1 {
                format!("({},)", elems[0])
            } else {
                format!("({})", elems.join(", "))
            }
        }
        syn::Type::Paren(p) => format!("({})", ty_to_string(&p.elem)),
        syn::Type::Group(g) => ty_to_string(&g.elem),
        syn::Type::Path(p) => path_to_string(&p.qself, &p.path),
        syn::Type::TraitObject(t) => {
            let bounds: Vec<String> = t.bounds.iter().map(bound_to_string).collect();
            bounds.join(" + ")
        }
        syn::Type::BareFn(_)
        | syn::Type::ImplTrait(_)
        | syn::Type::Macro(_)
        | syn::Type::Infer(_) => "#unsupported-type#".to_string(),
        _ => "#unsupported-type#".to_string(),
    }
}

pub(super) fn bound_to_string(b: &syn::TypeParamBound) -> String {
    match b {
        syn::TypeParamBound::Trait(t) => path_to_string(&None, &t.path),
        syn::TypeParamBound::Lifetime(l) => l.to_string(),
        _ => "#unsupported-bound#".to_string(),
    }
}

pub(super) fn path_to_string(qself: &Option<syn::QSelf>, path: &syn::Path) -> String {
    if qself.is_some() {
        return "#unsupported-qself#".to_string();
    }
    let mut out = if path.leading_colon.is_some() {
        "::".to_string()
    } else {
        String::new()
    };
    for (i, seg) in path.segments.iter().enumerate() {
        if i > 0 {
            out.push_str("::");
        }
        out.push_str(&seg.ident.to_string());
        match &seg.arguments {
            syn::PathArguments::None => {}
            syn::PathArguments::AngleBracketed(a) => {
                let args: Vec<String> = a
                    .args
                    .iter()
                    .map(|arg| match arg {
                        syn::GenericArgument::Type(t) => ty_to_string(t),
                        syn::GenericArgument::Lifetime(l) => l.to_string(),
                        syn::GenericArgument::Const(c) => expr_to_string(c),
                        _ => "#unsupported-generic-arg#".to_string(),
                    })
                    .collect();
                out.push_str(&format!("<{}>", args.join(", ")));
            }
            syn::PathArguments::Parenthesized(_) => {
                out.push_str("#unsupported-parenthesized-args#");
            }
        }
    }
    out
}

pub(super) fn expr_to_string(expr: &syn::Expr) -> String {
    match expr {
        syn::Expr::Lit(l) => match &l.lit {
            syn::Lit::Int(i) => i.to_string(),
            syn::Lit::Str(s) => s.value(),
            syn::Lit::Bool(b) => b.value.to_string(),
            _ => "#unsupported-lit#".to_string(),
        },
        syn::Expr::Path(p) => path_to_string(&p.qself, &p.path),
        _ => "#unsupported-expr#".to_string(),
    }
}
