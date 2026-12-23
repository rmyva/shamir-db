use std::collections::BTreeSet;
use std::path::Path;

use super::super::wire_dictionary_scan_authorization::registered_helper_target;

/// Normalized serde attributes that change wire shape or index mapping.
/// Strings are kept wherever a path/value matters (`default = "f"`,
/// `skip_serializing_if = "Option::is_none"`, `with = "serde_bytes"`, ...).
/// Where a `#[serde(...)]` attribute sits. serde accepts different keys at
/// different positions, and the dictionary model additionally treats
/// variant-level `default` as MALFORMED: it is not a real serde attribute
/// (the Rust-native `#[default]` derive attr is a different thing entirely
/// and is never read by this scanner).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(in super::super::super) enum SerdePos {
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
/// `remote` is recorded as a source-owned hook and is not silently ignored.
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
pub(in super::super::super) struct SerdeFlags {
    /// `#[serde(default)]` = Some(""), `#[serde(default = "path")]` = Some(path)
    pub(in super::super::super) default: Option<String>,
    pub(in super::super::super) flatten: bool,
    pub(in super::super::super) skip_serializing: bool,
    pub(in super::super::super) skip_deserializing: bool,
    pub(in super::super::super) deny_unknown_fields: bool,
    pub(in super::super::super) untagged: bool,
    pub(in super::super::super) transparent: bool,
    /// container `tag = "..."`
    pub(in super::super::super) tag: Option<String>,
    /// container `content = "..."`
    pub(in super::super::super) content: Option<String>,
    /// container/variant `rename_all = "..."`
    pub(in super::super::super) rename_all: Option<String>,
    /// `skip_serializing_if = "..."`
    pub(in super::super::super) skip_serializing_if: Option<String>,
    /// `with = "..."`
    pub(in super::super::super) with: Option<String>,
    /// `serialize_with = "..."`
    pub(in super::super::super) serialize_with: Option<String>,
    /// `deserialize_with = "..."`
    pub(in super::super::super) deserialize_with: Option<String>,
    /// every `rename = "..."` value
    pub(in super::super::super) renames: Vec<String>,
    /// every `alias = "..."` value
    pub(in super::super::super) aliases: Vec<String>,
    /// `from = "T"` conversion target (serde deserializes T, converts)
    pub(in super::super::super) from: Option<String>,
    pub(in super::super::super) try_from: Option<String>,
    pub(in super::super::super) into: Option<String>,
    pub(in super::super::super) remote: Option<String>,
    pub(in super::super::super) derive_wire_codec: bool,
    /// container `rename_all_fields = "..."` (enum variant FIELD names)
    pub(in super::super::super) rename_all_fields: Option<String>,
    /// `#[serde(skip)]` = skip_serializing + skip_deserializing; recorded as
    /// the `skip` attribute string itself so the JSON can pin it exactly.
    pub(in super::super::super) skip: bool,
    /// variant-level `#[serde(other)]`
    pub(in super::super::super) other: bool,
    /// `rename(serialize = "a")` values
    pub(in super::super::super) renames_serialize: Vec<String>,
    /// `rename(deserialize = "b")` values — the DESERIALIZE value is the
    /// identifier serde's field/variant visitor matches on, so it is the
    /// effective wire name when no plain `rename` is present.
    pub(in super::super::super) renames_deserialize: Vec<String>,
    /// directional `rename_all(serialize = "...")` (container/variant level)
    pub(in super::super::super) rename_all_serialize: Option<String>,
    /// directional `rename_all(deserialize = "...")` — the effective rule
    /// for wire names when no plain `rename_all` is present.
    pub(in super::super::super) rename_all_deserialize: Option<String>,
    /// directional `rename_all_fields(serialize = "...")` (container level)
    pub(in super::super::super) rename_all_fields_serialize: Option<String>,
    /// directional `rename_all_fields(deserialize = "...")`
    pub(in super::super::super) rename_all_fields_deserialize: Option<String>,
}
impl SerdeFlags {
    /// The rule governing DESERIALIZE wire names: the directional
    /// deserialize value wins, else the plain rule.
    pub(in super::super::super) fn rule_deserialize(&self) -> Option<&str> {
        self.rename_all_deserialize
            .as_deref()
            .or(self.rename_all.as_deref())
    }

    pub(in super::super::super) fn has_rename(&self, name: &str) -> bool {
        self.renames.iter().any(|r| r == name) || self.aliases.iter().any(|a| a == name)
    }

    /// The effective DESERIALIZE wire name: plain/directional rename,
    /// preferring the deserialize value of a directional rename.
    pub(in super::super::super) fn rename(&self) -> Option<&str> {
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
    pub(in super::super::super) fn canonical(&self) -> BTreeSet<(String, Option<String>)> {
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
            (&self.remote, "remote"),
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
    pub(in super::super::super) fn from_attrs(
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
            if attr.path().is_ident("derive") {
                if let Err(error) = attr.parse_nested_meta(|meta| {
                    if meta
                        .path
                        .segments
                        .last()
                        .is_some_and(|segment| segment.ident == "WireCodec")
                    {
                        flags.derive_wire_codec = true;
                    }
                    Ok(())
                }) {
                    errs.push(format!(
                        "{}: {shape}: cannot parse derive attribute: {error}",
                        file.display()
                    ));
                }
            } else if attr.path().is_ident("cfg_attr") {
                if let Err(error) = attr.parse_nested_meta(|meta| {
                    if meta.path.is_ident("derive") {
                        meta.parse_nested_meta(|derive| {
                            if derive
                                .path
                                .segments
                                .last()
                                .is_some_and(|segment| segment.ident == "WireCodec")
                            {
                                flags.derive_wire_codec = true;
                            }
                            Ok(())
                        })?;
                    }
                    Ok(())
                }) {
                    errs.push(format!(
                        "{}: {shape}: cannot parse cfg_attr derive: {error}",
                        file.display()
                    ));
                }
            }
        }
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
                        if pos == SerdePos::Container {
                            return Err(meta.error("`flatten` is supported only on a field"));
                        }
                        flags.flatten = true;
                        Ok(())
                    }
                    "skip_serializing" | "skip_deserializing"
                        if !matches!(pos, SerdePos::Field | SerdePos::Variant) =>
                    {
                        Err(meta.error(format!("`{name}` is supported only on a field or variant")))
                    }
                    "skip_serializing" => {
                        flags.skip_serializing = true;
                        Ok(())
                    }
                    "skip_deserializing" => {
                        flags.skip_deserializing = true;
                        Ok(())
                    }
                    "deny_unknown_fields" | "untagged" | "transparent" | "tag" | "content"
                        if pos != SerdePos::Container =>
                    {
                        Err(meta.error(format!("`{name}` is supported only on a container")))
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
                        if !matches!(pos, SerdePos::Field | SerdePos::Variant) {
                            return Err(
                                meta.error("`skip` is supported only on a field or variant")
                            );
                        }
                        flags.skip = true;
                        Ok(())
                    }
                    "other" => {
                        if pos != SerdePos::Variant {
                            return Err(meta.error("`other` is supported only on an enum variant"));
                        }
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
                    "remote" => {
                        let value = value_lit()?;
                        if value != "Self" {
                            return Err(meta.error("only remote = Self is supported"));
                        }
                        flags.remote = Some(value);
                        Ok(())
                    }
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
            match registered_helper_target(file, module_scope, &v) {
                Ok(true) => {}
                Ok(false) => errs.push(format!("unregistered serde helper target `{v}` — not on the classified helper table; wire shape unverifiable")),
                Err(error) => errs.push(error),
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
