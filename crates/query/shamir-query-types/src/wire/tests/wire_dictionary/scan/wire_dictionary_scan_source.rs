/// Source scanner for the wire dictionary.
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

pub(super) use super::wire_dictionary_scan_authorization::check_inline_qualified_type_references;
use super::wire_dictionary_scan_typegraph::ty_to_string;
use syn::ext::IdentExt;
use syn::Item;
// ---------------------------------------------------------------------------
// Normalized serde attribute model (no raw strings cross the comparisons)
// ---------------------------------------------------------------------------

/// Normalized serde attributes that change wire shape or index mapping.
/// Strings are kept wherever a path/value matters (`default = "f"`,
/// `skip_serializing_if = "Option::is_none"`, `with = "serde_bytes"`, ...).
/// Where a `#[serde(...)]` attribute sits. serde accepts different keys at
/// different positions, and the dictionary model additionally treats
/// variant-level `default` as MALFORMED: it is not a real serde attribute
/// (the Rust-native `#[default]` derive attr is a different thing entirely
/// and is never read by this scanner).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum SerdePos {
    /// struct/enum container
    Container,
    /// struct field, variant payload field, or unnamed field
    Field,
    /// enum variant
    Variant,
}

/// Serde keys that CANNOT affect the wire, deliberately consumed and
/// ignored (each with its one-line reason). ANY OTHER serde key that is
/// neither pinned by `SerdeFlags` nor listed here FAILS the scan.
const HARMLESS_SERDE_KEYS: &[&str] = &[
    // `bound = "..."` / `bounds(..)`: adds trait bounds on generated impls;
    // pure compile-time, no wire effect.
    "bound",
    // `crate = "..."`: the path serde_derive uses to refer to the serde
    // crate; codegen plumbing only.
    "crate",
    // `no_default`: deserializer fallback plumbing (use the visitor's
    // missing-field error instead of Field::default); no wire name/shape.
    "no_default",
];

/// Serde keys the scanner PINS (they change wire names or wire shape).
/// `remote` is deliberately ABSENT: it introduces a mirrored foreign type
/// into the wire surface, which the dictionary model cannot verify — any
/// use fails the scan (FAIL CLOSED).
const PINNED_SERDE_KEYS: &[&str] = &[
    "default",
    "flatten",
    "skip_serializing",
    "skip_deserializing",
    "deny_unknown_fields",
    "untagged",
    "transparent",
    "tag",
    "content",
    "rename_all",
    "rename_all_fields",
    "skip_serializing_if",
    "with",
    "serialize_with",
    "deserialize_with",
    "skip",
    "other",
    "rename",
    "alias",
    "from",
    "try_from",
    "into",
];

/// Shape-changing serde attributes the dictionary model cannot represent.
const SHAPE_CHANGING_KEYS: &[&str] = &["field_identifier", "variant_identifier"];

#[derive(Default, Debug, Clone)]
pub(super) struct SerdeFlags {
    /// `#[serde(default)]` = Some(""), `#[serde(default = "path")]` = Some(path)
    pub(super) default: Option<String>,
    pub(super) flatten: bool,
    pub(super) skip_serializing: bool,
    pub(super) skip_deserializing: bool,
    pub(super) deny_unknown_fields: bool,
    pub(super) untagged: bool,
    pub(super) transparent: bool,
    /// container `tag = "..."`
    pub(super) tag: Option<String>,
    /// container `content = "..."`
    pub(super) content: Option<String>,
    /// container/variant `rename_all = "..."`
    pub(super) rename_all: Option<String>,
    /// `skip_serializing_if = "..."`
    pub(super) skip_serializing_if: Option<String>,
    /// `with = "..."`
    pub(super) with: Option<String>,
    /// `serialize_with = "..."`
    pub(super) serialize_with: Option<String>,
    /// `deserialize_with = "..."`
    pub(super) deserialize_with: Option<String>,
    /// every `rename = "..."` value
    pub(super) renames: Vec<String>,
    /// every `alias = "..."` value
    pub(super) aliases: Vec<String>,
    /// `from = "T"` conversion target (serde deserializes T, converts)
    pub(super) from: Option<String>,
    pub(super) try_from: Option<String>,
    pub(super) into: Option<String>,
    /// container `rename_all_fields = "..."` (enum variant FIELD names)
    pub(super) rename_all_fields: Option<String>,
    /// `#[serde(skip)]` = skip_serializing + skip_deserializing; recorded as
    /// the `skip` attribute string itself so the JSON can pin it exactly.
    pub(super) skip: bool,
    /// variant-level `#[serde(other)]`
    pub(super) other: bool,
    /// `rename(serialize = "a")` values
    pub(super) renames_serialize: Vec<String>,
    /// `rename(deserialize = "b")` values — the DESERIALIZE value is the
    /// identifier serde's field/variant visitor matches on, so it is the
    /// effective wire name when no plain `rename` is present.
    pub(super) renames_deserialize: Vec<String>,
    /// directional `rename_all(serialize = "...")` (container/variant level)
    pub(super) rename_all_serialize: Option<String>,
    /// directional `rename_all(deserialize = "...")` — the effective rule
    /// for wire names when no plain `rename_all` is present.
    pub(super) rename_all_deserialize: Option<String>,
    /// directional `rename_all_fields(serialize = "...")` (container level)
    pub(super) rename_all_fields_serialize: Option<String>,
    /// directional `rename_all_fields(deserialize = "...")`
    pub(super) rename_all_fields_deserialize: Option<String>,
}
impl SerdeFlags {
    /// The rule governing DESERIALIZE wire names: the directional
    /// deserialize value wins, else the plain rule.
    fn rule_deserialize(&self) -> Option<&str> {
        self.rename_all_deserialize
            .as_deref()
            .or(self.rename_all.as_deref())
    }

    pub(super) fn has_rename(&self, name: &str) -> bool {
        self.renames.iter().any(|r| r == name) || self.aliases.iter().any(|a| a == name)
    }

    /// The effective DESERIALIZE wire name: plain/directional rename,
    /// preferring the deserialize value of a directional rename.
    fn rename(&self) -> Option<&str> {
        self.renames
            .first()
            .or_else(|| self.renames_deserialize.first())
            .map(|s| s.as_str())
    }

    /// The canonical attribute PAIRS this scanner pins, as a set of
    /// `(name, value)` pairs — EXACTLY the shape of the snapshot JSON's
    /// structured `serde` objects (`{"name","value"}`; flag attrs carry no
    /// value), so CHECK 1 compares the two sets directly with no string
    /// re-parsing on either side. This is the single source of truth for
    /// what CHECK 1 compares.
    pub(super) fn canonical(&self) -> BTreeSet<(String, Option<String>)> {
        let mut set: BTreeSet<(String, Option<String>)> = BTreeSet::new();
        if let Some(d) = &self.default {
            if d.is_empty() {
                set.insert(("default".to_string(), None));
            } else {
                set.insert(("default".to_string(), Some(d.clone())));
            }
        }
        for (present, name) in [
            (self.flatten, "flatten"),
            (self.skip_serializing, "skip_serializing"),
            (self.skip_deserializing, "skip_deserializing"),
            (self.deny_unknown_fields, "deny_unknown_fields"),
            (self.untagged, "untagged"),
            (self.transparent, "transparent"),
        ] {
            if present {
                set.insert((name.to_string(), None));
            }
        }
        for (value, key) in [
            (&self.tag, "tag"),
            (&self.content, "content"),
            (&self.rename_all, "rename_all"),
            (&self.rename_all_serialize, "rename_all_serialize"),
            (&self.rename_all_deserialize, "rename_all_deserialize"),
            (&self.rename_all_fields, "rename_all_fields"),
            (
                &self.rename_all_fields_serialize,
                "rename_all_fields_serialize",
            ),
            (
                &self.rename_all_fields_deserialize,
                "rename_all_fields_deserialize",
            ),
            (&self.from, "from"),
            (&self.try_from, "try_from"),
            (&self.into, "into"),
            (&self.skip_serializing_if, "skip_serializing_if"),
            (&self.with, "with"),
            (&self.serialize_with, "serialize_with"),
            (&self.deserialize_with, "deserialize_with"),
        ] {
            if let Some(v) = value {
                set.insert((key.to_string(), Some(v.clone())));
            }
        }
        for r in &self.renames {
            set.insert(("rename".to_string(), Some(r.clone())));
        }
        for a in &self.aliases {
            set.insert(("alias".to_string(), Some(a.clone())));
        }
        for (present, name) in [(self.skip, "skip"), (self.other, "other")] {
            if present {
                set.insert((name.to_string(), None));
            }
        }
        for r in &self.renames_serialize {
            set.insert(("rename_serialize".to_string(), Some(r.clone())));
        }
        for r in &self.renames_deserialize {
            set.insert(("rename_deserialize".to_string(), Some(r.clone())));
        }
        set
    }

    /// Attribute parser for the serde keys that influence wire shape.
    fn from_attrs(
        attrs: &[syn::Attribute],
        pos: SerdePos,
        errs: &mut Vec<String>,
        file: &Path,
        shape: &str,
        module_scope: &str,
    ) -> SerdeFlags {
        // FAIL CLOSED on build-config-dependent members and items.
        if matches!(pos, SerdePos::Field | SerdePos::Variant) {
            for attr in attrs {
                let p = attr.path();
                if p.is_ident("cfg") || p.is_ident("cfg_attr") {
                    errs.push(format!(
                        "{}: cfg/cfg_attr attribute on {shape} — a member whose presence depends on \
                         build config cannot be pinned by the dictionary",
                        file.display()
                    ));
                }
            }
        }
        let mut flags = SerdeFlags::default();
        let mut helper_targets = Vec::new();
        for attr in attrs {
            if !attr.path().is_ident("serde") {
                continue;
            }
            if let Err(e) = attr.parse_nested_meta(|meta| {
                let name = meta
                    .path
                    .get_ident()
                    .map(|i| i.to_string())
                    .unwrap_or_default();
                // serde attribute values are string literals (`default = "f"`)
                let value_lit = || -> syn::Result<String> {
                    let lit: syn::LitStr = meta.value()?.parse()?;
                    Ok(lit.value())
                };
                // Directional nested form: `key(serialize = "a",
                // deserialize = "b")`. syn's parse_nested_meta handles the
                // quoting; no string splitting of names ever happens.
                let nested_directional = |flags: &mut SerdeFlags,
                                          sink_ser: &mut dyn FnMut(&mut SerdeFlags, String),
                                          sink_de: &mut dyn FnMut(&mut SerdeFlags, String)|
                 -> syn::Result<()> {
                    meta.parse_nested_meta(|m| {
                        let key = m
                            .path
                            .get_ident()
                            .map(|i| i.to_string())
                            .unwrap_or_default();
                        let v: syn::LitStr = m.value()?.parse()?;
                        match key.as_str() {
                            "serialize" => {
                                sink_ser(flags, v.value());
                                Ok(())
                            }
                            "deserialize" => {
                                sink_de(flags, v.value());
                                Ok(())
                            }
                            _ => Err(
                                m.error(format!("unsupported nested key `{key}` in `{name}(...)`"))
                            ),
                        }
                    })
                };
                let result = match name.as_str() {
                    "default" => {
                        if pos == SerdePos::Variant {
                            // NOT a real serde attribute: serde_derive never
                            // accepts `default` on a variant (the Rust-native
                            // `#[default]` derive attr is a different thing).
                            Err(meta.error(
                                "variant-level serde `default` is not a serde attribute — \
                                 remove it from the source or the snapshot",
                            ))
                        } else if meta.input.peek(syn::Token![=]) {
                            flags.default = Some(value_lit()?);
                            Ok(())
                        } else {
                            flags.default = Some(String::new());
                            Ok(())
                        }
                    }
                    "flatten" => {
                        flags.flatten = true;
                        Ok(())
                    }
                    "skip_serializing" => {
                        flags.skip_serializing = true;
                        Ok(())
                    }
                    "skip_deserializing" => {
                        flags.skip_deserializing = true;
                        Ok(())
                    }
                    "deny_unknown_fields" => {
                        flags.deny_unknown_fields = true;
                        Ok(())
                    }
                    "untagged" => {
                        flags.untagged = true;
                        Ok(())
                    }
                    "transparent" => {
                        flags.transparent = true;
                        Ok(())
                    }
                    "tag" => {
                        flags.tag = Some(value_lit()?);
                        Ok(())
                    }
                    "content" => {
                        flags.content = Some(value_lit()?);
                        Ok(())
                    }
                    "rename_all" => {
                        if meta.input.peek(syn::token::Paren) {
                            nested_directional(
                                &mut flags,
                                &mut |f, v| f.rename_all_serialize = Some(v),
                                &mut |f, v| f.rename_all_deserialize = Some(v),
                            )
                        } else {
                            flags.rename_all = Some(value_lit()?);
                            Ok(())
                        }
                    }
                    "skip_serializing_if" => {
                        flags.skip_serializing_if = Some(value_lit()?);
                        Ok(())
                    }
                    "with" => {
                        let value = value_lit()?;
                        helper_targets.push(value.clone());
                        flags.with = Some(value);
                        Ok(())
                    }
                    "serialize_with" => {
                        let value = value_lit()?;
                        helper_targets.push(value.clone());
                        flags.serialize_with = Some(value);
                        Ok(())
                    }
                    "deserialize_with" => {
                        let value = value_lit()?;
                        helper_targets.push(value.clone());
                        flags.deserialize_with = Some(value);
                        Ok(())
                    }
                    "skip" => {
                        flags.skip = true;
                        Ok(())
                    }
                    "other" => {
                        flags.other = true;
                        Ok(())
                    }
                    "rename_all_fields" => {
                        if meta.input.peek(syn::token::Paren) {
                            nested_directional(
                                &mut flags,
                                &mut |f, v| f.rename_all_fields_serialize = Some(v),
                                &mut |f, v| f.rename_all_fields_deserialize = Some(v),
                            )
                        } else {
                            flags.rename_all_fields = Some(value_lit()?);
                            Ok(())
                        }
                    }
                    "rename" => {
                        // directional form: rename(serialize = "a", deserialize = "b")
                        if meta.input.peek(syn::token::Paren) {
                            nested_directional(
                                &mut flags,
                                &mut |f, v| f.renames_serialize.push(v),
                                &mut |f, v| f.renames_deserialize.push(v),
                            )
                        } else {
                            flags.renames.push(value_lit()?);
                            Ok(())
                        }
                    }
                    "alias" => {
                        flags.aliases.push(value_lit()?);
                        Ok(())
                    }
                    // shape-changing identifier attributes: they rewrite the
                    // DESERIALIZE shape itself (field/variant identifiers are
                    // matched by index), which the dictionary model cannot
                    // represent — fail explicitly, never silently ignore.
                    k if SHAPE_CHANGING_KEYS.contains(&k) => Err(meta.error(format!(
                        "`{k}` is a shape-changing serde attribute not supported by the \
                         dictionary model"
                    ))),
                    // pinned, recorded (conversion targets)
                    "from" | "try_from" | "into" => {
                        let v = value_lit()?;
                        match name.as_str() {
                            "from" => flags.from = Some(v),
                            "try_from" => flags.try_from = Some(v),
                            _ => flags.into = Some(v),
                        }
                        Ok(())
                    }
                    // FAIL CLOSED: `remote` mirrors a FOREIGN type into this
                    // crate's wire surface; the scanner cannot see the other
                    // crate's source, so the shape is unverifiable. Zero uses
                    // today — any appearance fails the scan.
                    "remote" => Err(meta.error(
                        "serde `remote` is not modelable by the wire dictionary — the mirrored \
                         type lives in another crate and cannot be scanned",
                    )),
                    k if HARMLESS_SERDE_KEYS.contains(&k) => {
                        // pinned-irrelevant: consume an attached value, if any
                        if meta.input.peek(syn::Token![=]) {
                            let _: syn::Lit = meta.value()?.parse()?;
                        }
                        Ok(())
                    }
                    // UNCLASSIFIED serde key: fail the scan naming the key so
                    // a serde version upgrade cannot change the wire silently.
                    k => Err(meta.error(format!(
                        "unclassified serde attribute `{k}` — not pinned (pinned set: \
                         {PINNED_SERDE_KEYS:?}) and not on the harmless allowlist \
                         {HARMLESS_SERDE_KEYS:?}"
                    ))),
                };
                result
            }) {
                errs.push(e.to_string());
            }
        }
        let helper_targets_base = errs.len();
        // Validate all helper occurrences; a repeated key cannot hide one.
        for v in helper_targets {
            if !super::wire_dictionary_scan_authorization::registered_helper_target(
                file,
                module_scope,
                &v,
            ) {
                errs.push(format!(
                    "unregistered serde helper target `{v}` — not on the classified helper \
                     table; wire shape unverifiable"
                ));
            }
        }
        if errs.len() > helper_targets_base {
            let added = errs.split_off(helper_targets_base);
            for error in added {
                errs.push(format!("{}: {shape}: {error}", file.display()));
            }
        }
        flags
    }
}

/// One field (or unnamed-field index).
#[derive(Debug, Clone)]
pub(super) struct Member {
    /// Rust identifier as written (`r#where` normalizes to `where`),
    /// or the index for unnamed fields.
    pub(super) name: String,
    /// EFFECTIVE WIRE NAME: `rename` if present, else the identifier under
    /// the container's `rename_all` rule.
    pub(super) wire: String,
    /// Member type as written; STRING not syn::Type (corpus must stay Send+Sync).
    pub(super) ty: String,
    pub(super) flags: SerdeFlags,
}

/// One enum variant with its kind and payload fields.
#[derive(Debug, Clone)]
pub(super) struct VariantRec {
    pub(super) name: String,
    /// effective wire name (rename / container rename_all)
    pub(super) wire: String,
    pub(super) shape: &'static str, // "unit" | "newtype" | "tuple" | "struct"
    pub(super) flags: SerdeFlags,
    pub(super) fields: Vec<Member>,
}

/// A scanned struct or enum, keyed by its base type name.
#[derive(Debug, Clone)]
pub(super) struct ScanEntry {
    pub(super) kind: &'static str, // "struct" | "enum" | "newtype" | "tuple" | "unit"
    pub(super) container: SerdeFlags,
    pub(super) fields: Vec<Member>,
    pub(super) variants: Vec<VariantRec>,
}

/// serde RenameRule behavior, matching serde_derive-1.0.229.
const RENAME_RULES: &[&str] = &[
    "lowercase",
    "UPPERCASE",
    "PascalCase",
    "camelCase",
    "snake_case",
    "SCREAMING_SNAKE_CASE",
    "kebab-case",
    "SCREAMING-KEBAB-CASE",
];

/// Validate a `rename_all` value against serde's exact rule table; an
/// unknown value is a scan ERROR (serde_derive rejects it at compile time,
/// so it can never legitimately reach the wire).
fn check_rename_rule(rule: Option<&str>, errs: &mut Vec<String>) {
    if let Some(r) = rule {
        if !RENAME_RULES.contains(&r) {
            errs.push(format!(
                "unknown rename_all rule `{r}` — serde supports {RENAME_RULES:?}"
            ));
        }
    }
}

/// case.rs `RenameRule::apply_to_field`.
fn apply_to_field(field: &str, rule: &str) -> String {
    match rule {
        // None | LowerCase | SnakeCase → unchanged
        "lowercase" | "snake_case" => field.to_string(),
        "UPPERCASE" => field.to_ascii_uppercase(),
        "SCREAMING_SNAKE_CASE" => field.to_ascii_uppercase(),
        "PascalCase" => {
            let mut pascal = String::new();
            let mut capitalize = true;
            for ch in field.chars() {
                if ch == '_' {
                    capitalize = true;
                } else if capitalize {
                    pascal.push(ch.to_ascii_uppercase());
                    capitalize = false;
                } else {
                    pascal.push(ch);
                }
            }
            pascal
        }
        "camelCase" => {
            let pascal = apply_to_field(field, "PascalCase");
            let mut c = pascal.chars();
            match c.next() {
                Some(f) => f.to_lowercase().collect::<String>() + c.as_str(),
                None => String::new(),
            }
        }
        "kebab-case" => field.replace('_', "-"),
        // ScreamingSnakeCase.apply_to_field(f).replace('_', "-")
        "SCREAMING-KEBAB-CASE" => field.to_ascii_uppercase().replace('_', "-"),
        _ => field.to_string(), // unknown: check_rename_rule already errors
    }
}

/// case.rs `RenameRule::apply_to_variant`.
fn apply_to_variant(variant: &str, rule: &str) -> String {
    match rule {
        // None | PascalCase → unchanged
        "PascalCase" => variant.to_string(),
        "lowercase" => variant.to_ascii_lowercase(),
        "UPPERCASE" => variant.to_ascii_uppercase(),
        "camelCase" => {
            let mut c = variant.chars();
            match c.next() {
                Some(f) => f.to_lowercase().collect::<String>() + c.as_str(),
                None => String::new(),
            }
        }
        "snake_case" => {
            let mut snake = String::new();
            for (i, ch) in variant.char_indices() {
                if i > 0 && ch.is_uppercase() {
                    snake.push('_');
                }
                snake.push(ch.to_ascii_lowercase());
            }
            snake
        }
        "SCREAMING_SNAKE_CASE" => apply_to_variant(variant, "snake_case").to_ascii_uppercase(),
        "kebab-case" => apply_to_variant(variant, "snake_case").replace('_', "-"),
        "SCREAMING-KEBAB-CASE" => {
            apply_to_variant(variant, "SCREAMING_SNAKE_CASE").replace('_', "-")
        }
        _ => variant.to_string(), // unknown: check_rename_rule already errors
    }
}

/// Wire name for a FIELD: `rename` (or the deserialize value of a
/// directional rename) wins, else the FIELD rename rule.
fn field_wire(name: &str, rename: Option<&str>, rule: Option<&str>) -> String {
    match rename {
        Some(r) => r.to_string(),
        None => match rule {
            Some(r) => apply_to_field(name, r),
            None => name.to_string(),
        },
    }
}

/// Wire name for a VARIANT: same precedence, VARIANT rename rule.
fn variant_wire(name: &str, rename: Option<&str>, rule: Option<&str>) -> String {
    match rename {
        Some(r) => r.to_string(),
        None => match rule {
            Some(r) => apply_to_variant(name, r),
            None => name.to_string(),
        },
    }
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

/// Structural kind, shared by structs and enum variants: named fields →
/// "struct", exactly one unnamed field → "newtype", several unnamed →
/// "tuple", unit → "unit".
fn shape_of_fields(fields: &syn::Fields) -> &'static str {
    match fields {
        syn::Fields::Unit => "unit",
        syn::Fields::Unnamed(u) if u.unnamed.len() == 1 => "newtype",
        syn::Fields::Unnamed(_) => "tuple",
        syn::Fields::Named(_) => "struct",
    }
}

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
                let rule = container.rule_deserialize();
                let variants = e
                    .variants
                    .iter()
                    .map(|v| {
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
                        VariantRec {
                            name: vname.clone(),
                            wire: variant_wire(&vname, flags.rename(), rule),
                            shape: shape_of_fields(&v.fields),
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

/// Collect Rust source files.
pub(super) fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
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
