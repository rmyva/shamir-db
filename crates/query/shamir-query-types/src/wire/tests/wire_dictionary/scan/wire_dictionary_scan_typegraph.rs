//! syn::Type-based completeness walk for the wire-dictionary pinning test
//! (WIRE-DICT-1, CHECK 2). Split out of `wire_dictionary_scan_tests.rs`
//! (file size cap): the transparent-wrapper allowlist, the per-head edge
//! rules, ambiguous-name disambiguation and the `reachable_syn` closure.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use syn::ext::IdentExt;

use super::wire_dictionary_scan_source::{collect_items, ScanEntry};
use super::wire_dictionary_scan_tests::{Corpus, SnapshotType, PRIMITIVES};

/// Transparent-wrapper / container heads the completeness walk DOES NOT
/// treat as wire names: it recurses into ALL their type arguments instead.
/// (`&T`, slices `[T]`, arrays `[T; N]` and tuples `(A, B, ...)` are handled
/// structurally by the syn walker; `()` contributes nothing and must NOT
/// fail.)
const WRAPPER_HEADS: &[&str] = &["Box", "Arc", "Rc", "Option", "Vec", "VecDeque"];

/// Map/set heads: the head name IS an edge (the container has its own
/// snapshot entry, e.g. TMap/TSet) AND all type arguments are followed.
const MAPSET_HEADS: &[&str] = &[
    "TMap", "TSet", "HashMap", "BTreeMap", "HashSet", "BTreeSet", "IndexMap", "IndexSet",
];

/// syn::Type-based completeness walk; paths resolve by their final segment.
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
        // `crate::auth::token_admin::X` name a module that is not the defining file's own path).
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

/// Does the snapshot entry for `name` pin exactly one of `paths`? (ambiguous-name
/// disambiguation: the snapshot `path` is repo-relative, e.g.
/// `src/ops/...`, the scanner's defining paths are absolute.)
pub(super) fn snapshot_pinned_path<'a>(
    t: &SnapshotType,
    paths: &'a [PathBuf],
) -> Option<&'a PathBuf> {
    let snapshot_path = t.path.as_deref()?.replace('\\', "/");
    let crate_src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut matching = paths.iter().filter(|def| {
        let relative = if def.is_absolute() {
            let Ok(relative) = def.strip_prefix(&crate_src) else {
                return false;
            };
            relative
        } else {
            def.strip_prefix("src").unwrap_or(def.as_path())
        };
        let comparable = Path::new("src").join(relative);
        comparable.to_string_lossy().replace('\\', "/") == snapshot_path
    });
    let selected = matching.next()?;
    matching.next().is_none().then_some(selected)
}

/// Rescan just the file selected by an exact snapshot path pin. The main
/// corpus is intentionally keyed by name and retains only the first entry;
/// parsing this file locally selects the pinned definition instead.
pub(super) fn scan_definition_at(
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
pub(super) fn reachable_syn(c: &Corpus, roots: &[&str]) -> Result<BTreeSet<String>, String> {
    let allowed = allowed_heads(c);
    let generic_aliases: BTreeSet<String> = c
        .aliases
        .iter()
        .filter(|(_, target)| target.starts_with("#generic-alias#:"))
        .map(|(k, _)| k.clone())
        .collect();
    let definitions: std::collections::BTreeMap<String, Vec<PathBuf>> = c.defining.clone();
    let pinned_paths: std::collections::BTreeMap<String, PathBuf> = c
        .defining
        .iter()
        .filter_map(|(name, paths)| {
            c.snapshot
                .types
                .get(name)
                .and_then(|t| snapshot_pinned_path(t, paths))
                .map(|path| (name.clone(), path.clone()))
        })
        .collect();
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
                    .and_then(|t| snapshot_pinned_path(t, paths));
                let Some(pinned_path) = pinned_path else {
                    let listed: Vec<String> =
                        paths.iter().map(|p| p.display().to_string()).collect();
                    return Err(format!(
                        "ambiguous type name `{name}` is defined by {} definitions \
                         {listed:?} — the snapshot entry must pin the qualifying `path`",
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
    // Generic parameter of `Value<Key>` inside the QueryValue snapshot
    // entry — a type parameter, not a wire type.
    "Key",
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
