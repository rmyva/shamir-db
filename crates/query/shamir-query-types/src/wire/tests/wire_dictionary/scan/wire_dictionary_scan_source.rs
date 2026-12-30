use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use super::parts::{
    check_rename_rule, field_wire, shape_of_fields, variant_wire, SerdeFlags, SerdePos,
};
use super::wire_dictionary_scan_typegraph::ty_to_string;
use syn::ext::IdentExt;
use syn::Item;

/// One field (or unnamed-field index).
#[derive(Debug, Clone)]
pub(in super::super) struct Member {
    /// Rust identifier as written (`r#where` normalizes to `where`),
    /// or the index for unnamed fields.
    pub(in super::super) name: String,
    /// EFFECTIVE WIRE NAME: `rename` if present, else the identifier under
    /// the container's `rename_all` rule.
    pub(in super::super) wire: String,
    /// Member type as written; STRING not syn::Type (corpus must stay Send+Sync).
    pub(in super::super) ty: String,
    pub(in super::super) flags: SerdeFlags,
}

/// One enum variant with its kind and payload fields.
#[derive(Debug, Clone)]
pub(in super::super) struct VariantRec {
    pub(in super::super) name: String,
    /// effective wire name (rename / container rename_all)
    pub(in super::super) wire: String,
    pub(in super::super) shape: &'static str, // "unit" | "newtype" | "tuple" | "struct"
    pub(in super::super) flags: SerdeFlags,
    /// Explicit wire id from `#[wire_codec(id = N)]`, or the discriminant of
    /// an enum that travels as an integer and does not count from 0.
    pub(in super::super) id: Option<u64>,
    pub(in super::super) fields: Vec<Member>,
}

/// A scanned struct or enum, keyed by its base type name.
#[derive(Debug, Clone)]
pub(in super::super) struct ScanEntry {
    pub(in super::super) kind: &'static str, // "struct" | "enum" | "newtype" | "tuple" | "unit"
    pub(in super::super) container: SerdeFlags,
    pub(in super::super) fields: Vec<Member>,
    pub(in super::super) variants: Vec<VariantRec>,
    /// Reserved ids from the container `#[wire_codec(reserved(N, ...))]`
    /// (empty for entries without such a list).
    pub(in super::super) reserved_ids: Vec<u64>,
}

fn fields_to_members(
    fields: &syn::Fields,
    rename_all: Option<&str>,
    errs: &mut Vec<String>,
    file: &Path,
    owner: &str,
    variant: Option<&str>,
    module_scope: &str,
) -> Vec<Member> {
    check_rename_rule(rename_all, errs);
    match fields {
        syn::Fields::Named(named) => named
            .named
            .iter()
            .map(|f| {
                // unraw: `r#where` / `r#type` travel as `where` / `type`
                let name = f.ident.as_ref().unwrap().unraw().to_string();
                let shape = match variant {
                    Some(variant) => format!("wire field {owner}::{variant}.{name}"),
                    None => format!("wire field {owner}.{name}"),
                };
                let flags = SerdeFlags::from_attrs(
                    &f.attrs,
                    SerdePos::Field,
                    errs,
                    file,
                    &shape,
                    module_scope,
                );
                let wire = field_wire(&name, flags.rename(), rename_all);
                Member {
                    name,
                    wire,
                    ty: ty_to_string(&f.ty),
                    flags,
                }
            })
            .collect(),
        syn::Fields::Unnamed(unnamed) => unnamed
            .unnamed
            .iter()
            .enumerate()
            .map(|(i, f)| {
                let shape = match variant {
                    Some(variant) => format!("wire field {owner}::{variant}.#{i}"),
                    None => format!("wire field {owner}.#{i}"),
                };
                let flags = SerdeFlags::from_attrs(
                    &f.attrs,
                    SerdePos::Field,
                    errs,
                    file,
                    &shape,
                    module_scope,
                );
                Member {
                    name: i.to_string(),
                    wire: i.to_string(),
                    ty: ty_to_string(&f.ty),
                    flags,
                }
            })
            .collect(),
        syn::Fields::Unit => Vec::new(),
    }
}

/// Parse container `#[wire_codec(...)]` `reserved(N, ...)` integer lists.
/// Other `wire_codec` metas (`crate`, `named_with`, `explicit_ids`) are
/// deliberately ignored here: they carry no numeric slot information.
fn parse_wire_codec_reserved(
    attrs: &[syn::Attribute],
    owner: &str,
    file: &Path,
    errs: &mut Vec<String>,
) -> Vec<u64> {
    let mut ids = Vec::new();
    for attr in attrs.iter().filter(|a| a.path().is_ident("wire_codec")) {
        let metas = match attr.parse_args_with(
            syn::punctuated::Punctuated::<syn::Meta, syn::token::Comma>::parse_terminated,
        ) {
            Ok(metas) => metas,
            Err(error) => {
                errs.push(format!(
                    "{}: wire type {owner}: cannot parse wire_codec attribute: {error}",
                    file.display()
                ));
                continue;
            }
        };
        for meta in metas {
            let syn::Meta::List(list) = meta else {
                continue;
            };
            if !list.path.is_ident("reserved") {
                continue;
            }
            let parsed = list.parse_args_with(
                syn::punctuated::Punctuated::<syn::LitInt, syn::token::Comma>::parse_terminated,
            );
            match parsed {
                Ok(lits) => {
                    for lit in lits {
                        match lit.base10_parse::<u64>() {
                            Ok(id) => {
                                if ids.contains(&id) {
                                    errs.push(format!(
                                        "{}: wire type {owner}: duplicate reserved id {id}",
                                        file.display()
                                    ));
                                } else {
                                    ids.push(id);
                                }
                            }
                            Err(error) => errs.push(format!(
                                "{}: wire type {owner}: reserved id `{lit}` is malformed: {error}",
                                file.display()
                            )),
                        }
                    }
                }
                Err(error) => errs.push(format!(
                    "{}: wire type {owner}: malformed reserved(...) list — expected \"reserved(N, ...)\" integer literals: {error}",
                    file.display()
                )),
            }
        }
    }
    ids
}

/// Parse one variant `#[wire_codec(id = N)]` integer literal. Other
/// `wire_codec` metas are ignored; a missing, malformed or DUPLICATE id
/// is a clear error (explicit_ids enums need exactly one id per variant).
fn parse_wire_codec_variant_id(
    attrs: &[syn::Attribute],
    shape: &str,
    file: &Path,
    errs: &mut Vec<String>,
) -> Option<u64> {
    let mut found: Option<u64> = None;
    for attr in attrs.iter().filter(|a| a.path().is_ident("wire_codec")) {
        let metas = match attr.parse_args_with(
            syn::punctuated::Punctuated::<syn::Meta, syn::token::Comma>::parse_terminated,
        ) {
            Ok(metas) => metas,
            Err(error) => {
                errs.push(format!(
                    "{}: {shape}: cannot parse wire_codec attribute: {error}",
                    file.display()
                ));
                continue;
            }
        };
        for meta in metas {
            let syn::Meta::NameValue(name_value) = meta else {
                continue;
            };
            if !name_value.path.is_ident("id") {
                continue;
            }
            let parsed = match &name_value.value {
                syn::Expr::Lit(syn::ExprLit {
                    lit: syn::Lit::Int(lit),
                    ..
                }) => lit.base10_parse::<u64>().ok(),
                _ => None,
            };
            match parsed {
                Some(id) if found.is_none() => found = Some(id),
                Some(id) => errs.push(format!(
                    "{}: {shape}: duplicate wire_codec id {id}",
                    file.display()
                )),
                None => errs.push(format!(
                    "{}: {shape}: malformed wire_codec id — expected \"id = N\" integer literal",
                    file.display()
                )),
            }
        }
    }
    found
}

/// The discriminants of an enum with an integer `into`, which are its
/// numbers on the wire; `None` where they are the positions of the variants.
fn integer_codes(item: &syn::ItemEnum, into: Option<&str>) -> Option<Vec<u64>> {
    if !matches!(into?, "u8" | "u16" | "u32" | "u64") {
        return None;
    }
    let mut next = 0;
    let codes = item.variants.iter().map(|variant| {
        if let Some((_, value)) = &variant.discriminant {
            let syn::Expr::Lit(syn::ExprLit {
                lit: syn::Lit::Int(value),
                ..
            }) = value
            else {
                return None;
            };
            next = value.base10_parse().ok()?;
        }
        next += 1;
        Some(next - 1)
    });
    let codes: Vec<u64> = codes.collect::<Option<_>>()?;
    let counts_from_zero = (0..).zip(&codes).all(|(position, code)| position == *code);
    (!counts_from_zero).then_some(codes)
}

/// Structural kind, shared by structs and enum variants: named fields →
/// "struct", exactly one unnamed field → "newtype", several unnamed →
/// "tuple", unit → "unit".
pub(super) fn collect_items(
    items: &[Item],
    out: &mut BTreeMap<String, ScanEntry>,
    aliases: &mut BTreeMap<String, String>,
    defining: &mut BTreeMap<String, Vec<PathBuf>>,
    file: &Path,
    errs: &mut Vec<String>,
) {
    let mut module_path = super::wire_dictionary_scan_authorization::file_module_path(file);
    let file_module_depth = module_path.len();
    let mut context = ScanContext {
        out,
        aliases,
        defining,
        file,
        errs,
        module_path: &mut module_path,
        file_module_depth,
    };
    collect_items_scoped(items, &mut context);
    super::wire_dictionary_scan_authorization::record_qualified_type_references(
        items, file, defining,
    );
}

fn contextualize(errs: &mut Vec<String>, base: usize, file: &Path, item: &str) {
    let raw: Vec<String> = errs.drain(base..).collect();
    for error in raw {
        errs.push(format!("{}: {item}: {error}", file.display()));
    }
}

fn cfg_scan_check(attrs: &[syn::Attribute], shape: &str, file: &Path, errs: &mut Vec<String>) {
    for attr in attrs {
        let path = attr.path();
        if path.is_ident("cfg") || path.is_ident("cfg_attr") {
            errs.push(format!(
                "{}: cfg/cfg_attr attribute on {shape} — a source shape whose presence depends \
                 on build config cannot be pinned by the dictionary",
                file.display()
            ));
        }
    }
}

struct ScanContext<'a> {
    out: &'a mut BTreeMap<String, ScanEntry>,
    aliases: &'a mut BTreeMap<String, String>,
    defining: &'a mut BTreeMap<String, Vec<PathBuf>>,
    file: &'a Path,
    errs: &'a mut Vec<String>,
    module_path: &'a mut Vec<String>,
    file_module_depth: usize,
}

fn collect_items_scoped(items: &[Item], context: &mut ScanContext<'_>) {
    for item in items {
        let module_scope = context.module_path.join("::");
        let in_inline_module = context.module_path.len() > context.file_module_depth;
        match item {
            Item::Struct(s) => {
                let name = s.ident.unraw().to_string();
                cfg_scan_check(
                    &s.attrs,
                    &format!("wire struct {name}"),
                    context.file,
                    context.errs,
                );
                super::wire_dictionary_scan_authorization::record_inline_type(
                    &name,
                    &module_scope,
                    in_inline_module,
                    context.file,
                    context.defining,
                );
                let base = context.errs.len();
                let container = SerdeFlags::from_attrs(
                    &s.attrs,
                    SerdePos::Container,
                    context.errs,
                    context.file,
                    &format!("wire type {name}"),
                    &module_scope,
                );
                if context.errs.len() > base {
                    let raw: Vec<String> = context.errs.drain(base..).collect();
                    for e in raw {
                        context
                            .errs
                            .push(format!("{}: wire type {name}: {e}", context.file.display()));
                    }
                }
                // serde_derive ast.rs:96-99 — struct fields take the
                // container's rename_all rule (deserialize direction wins);
                // rename_all_fields is enum-only in serde (REJECTED on
                // structs).
                check_rename_rule(container.rule_deserialize(), context.errs);
                let members = fields_to_members(
                    &s.fields,
                    container.rule_deserialize(),
                    context.errs,
                    context.file,
                    &name,
                    None,
                    &module_scope,
                );
                contextualize(context.errs, base, context.file, &format!("struct {name}"));
                let kind = shape_of_fields(&s.fields);
                context
                    .defining
                    .entry(name.clone())
                    .or_default()
                    .push(context.file.to_path_buf());
                context.out.entry(name).or_insert(ScanEntry {
                    kind,
                    container,
                    fields: members,
                    variants: Vec::new(),
                    // Structs carry no reserved list (explicit ids are an
                    // enum-level scheme).
                    reserved_ids: Vec::new(),
                });
            }
            Item::Enum(e) => {
                let name = e.ident.unraw().to_string();
                cfg_scan_check(
                    &e.attrs,
                    &format!("wire enum {name}"),
                    context.file,
                    context.errs,
                );
                super::wire_dictionary_scan_authorization::record_inline_type(
                    &name,
                    &module_scope,
                    in_inline_module,
                    context.file,
                    context.defining,
                );
                let base = context.errs.len();
                let container = SerdeFlags::from_attrs(
                    &e.attrs,
                    SerdePos::Container,
                    context.errs,
                    context.file,
                    &format!("wire type {name}"),
                    &module_scope,
                );
                check_rename_rule(container.rule_deserialize(), context.errs);
                // VARIANT names use the container rename_all (deserialize
                // direction wins)
                let reserved_ids =
                    parse_wire_codec_reserved(&e.attrs, &name, context.file, context.errs);
                let rule = container.rule_deserialize();
                let codes = integer_codes(e, container.into.as_deref());
                let variants = e
                    .variants
                    .iter()
                    .enumerate()
                    .map(|(position, v)| {
                        let vname = v.ident.unraw().to_string();
                        let flags = SerdeFlags::from_attrs(
                            &v.attrs,
                            SerdePos::Variant,
                            context.errs,
                            context.file,
                            &format!("wire variant {name}::{vname}"),
                            &module_scope,
                        );
                        check_rename_rule(flags.rule_deserialize(), context.errs);
                        // serde_derive ast.rs:92-96 — a variant's FIELD
                        // names use the VARIANT-level rename_all (deserialize
                        // direction wins) if present, else the container's
                        // rename_all_fields (deserialize direction wins; NOT
                        // the container rename_all, which governs VARIANT
                        // NAMES only).
                        let field_rule = flags
                            .rule_deserialize()
                            .or(container.rename_all_fields_deserialize.as_deref())
                            .or(container.rename_all_fields.as_deref());
                        let vname = v.ident.unraw().to_string();
                        let shape = format!("wire variant {name}::{vname}");
                        let id = parse_wire_codec_variant_id(
                            &v.attrs,
                            &shape,
                            context.file,
                            context.errs,
                        );
                        if let Some(id) = id {
                            if reserved_ids.contains(&id) {
                                context.errs.push(format!(
                                    "{}: {shape}: wire_codec id {id} collides with a reserved id",
                                    context.file.display()
                                ));
                            }
                        }
                        VariantRec {
                            name: vname.clone(),
                            wire: variant_wire(&vname, flags.rename(), rule),
                            shape: shape_of_fields(&v.fields),
                            id: id.or_else(|| codes.as_ref().map(|codes| codes[position])),
                            fields: fields_to_members(
                                &v.fields,
                                field_rule,
                                context.errs,
                                context.file,
                                &name,
                                Some(&vname),
                                &module_scope,
                            ),
                            flags,
                        }
                    })
                    .collect();
                contextualize(context.errs, base, context.file, &format!("enum {name}"));
                context
                    .defining
                    .entry(name.clone())
                    .or_default()
                    .push(context.file.to_path_buf());
                context.out.entry(name).or_insert(ScanEntry {
                    kind: "enum",
                    container,
                    fields: Vec::new(),
                    variants,
                    reserved_ids,
                });
            }
            // Crate aliases expand in the completeness closure.
            Item::Type(t) => {
                let name = t.ident.unraw().to_string();
                cfg_scan_check(
                    &t.attrs,
                    &format!("type alias {name}"),
                    context.file,
                    context.errs,
                );
                super::wire_dictionary_scan_authorization::record_inline_type(
                    &name,
                    &module_scope,
                    in_inline_module,
                    context.file,
                    context.defining,
                );
                let target = ty_to_string(&t.ty);
                let target = if t.generics.params.is_empty() {
                    target
                } else {
                    format!("#generic-alias#:{target}")
                };
                context.aliases.entry(name.clone()).or_insert(target);
                context
                    .defining
                    .entry(name)
                    .or_default()
                    .push(context.file.to_path_buf());
            }
            // Inline modules: recurse so no type definition is missed.
            Item::Mod(m) => {
                if let Some((_, inner)) = &m.content {
                    let name = m.ident.unraw().to_string();
                    cfg_scan_check(
                        &m.attrs,
                        &format!("inline module {name}"),
                        context.file,
                        context.errs,
                    );
                    context.module_path.push(name);
                    collect_items_scoped(inner, context);
                    context.module_path.pop();
                }
            }
            _ => {}
        }
    }
}

/// Fixture entry point for verifying fail-closed source-attribute handling.
pub(in crate::wire::tests::wire_dictionary) fn validate_source_fixture(
    source: &str,
) -> Result<(), String> {
    let file = Path::new("<wire-dictionary-fixture.rs>");
    let parsed = syn::parse_file(source)
        .map_err(|error| format!("cannot parse {}: {error}", file.display()))?;
    let mut scan = BTreeMap::new();
    let mut aliases = BTreeMap::new();
    let mut defining = BTreeMap::new();
    let mut errors = Vec::new();
    collect_items(
        &parsed.items,
        &mut scan,
        &mut aliases,
        &mut defining,
        file,
        &mut errors,
    );
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("\n"))
    }
}

/// Collect Rust source files.
pub(in super::super) fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    let entries =
        fs::read_dir(dir).map_err(|e| format!("cannot read directory {}: {e}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("cannot read entry in {}: {e}", dir.display()))?;
        let path = entry.path();
        let is_dir = entry
            .file_type()
            .map_err(|e| format!("cannot stat {}: {e}", path.display()))?
            .is_dir();
        if is_dir {
            if path.file_name().and_then(|n| n.to_str()) == Some("tests") {
                continue;
            }
            collect_rs_files(&path, out)?;
        } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
            out.push(path);
        }
    }
    Ok(())
}
