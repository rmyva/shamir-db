//! Plain-unit-enum drift proofs (moved verbatim from the former
//! `core/named_only.rs`).

use syn::visit::Visit;

use crate::wire::tests::wire_dictionary::ledger::wire_dictionary_ledger::core::status::PLAIN_UNIT_ENUM_DRIFT_PROOFS;
use crate::wire::tests::wire_dictionary::scan::wire_dictionary_scan_tests::Corpus;
use crate::wire::tests::wire_dictionary::scan::wire_dictionary_scan_typegraph::{
    snapshot_path_for, source_impl_kind_at, SourceImplKind,
};

use super::attr_utils::{has_derive, is_cfg_test};
use super::codec_evidence::{repository_root, tracked_test_file, validate_codec_call_evidence};

const FORBIDDEN_ENUM_SERDE_CONTAINER_ATTRS: [&str; 7] = [
    "tag",
    "content",
    "untagged",
    "from",
    "into",
    "try_from",
    "transparent",
];

/// `try_from`/`from`/`into` change the serde representation shape, and
/// `tag`/`content`/`untagged`/`transparent` change the wire format outright.
/// `remote` is rejected directly below: it derives the impl against a
/// different type, incompatible with a plain-derived proof. `bound` only
/// constrains trait bounds and does not alter the encoded representation, so
/// it stays allowed, as does `rename_all`.
///
/// Container attributes only: a variant-level serde attribute is not a
/// container attribute and is not flagged here. Nested `cfg_attr` forms are
/// recursed through; a malformed serde form (a bare `#[serde]`, a name-value
/// form, or an unparseable list) fails closed.
fn check_enum_serde_container_attrs(attrs: &[syn::Attribute], name: &str) -> Result<(), String> {
    for attr in attrs {
        forbid_container_option(&attr.meta, name)?;
    }
    Ok(())
}

fn forbid_container_option(meta: &syn::Meta, name: &str) -> Result<(), String> {
    match meta {
        syn::Meta::List(list) if list.path.is_ident("serde") => {
            let options = list
                .parse_args_with(
                    syn::punctuated::Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated,
                )
                .map_err(|error| {
                    format!("cannot parse serde container attribute on {name}: {error}")
                })?;
            for option in &options {
                if let Some(segment) = option.path().segments.last() {
                    if segment.ident == "remote" {
                        return Err(format!(
                            "plain-unit-enum drift proof {name} must not carry the serde container attribute `remote`: it derives the impl against a different type, which is incompatible with a plain-derived proof"
                        ));
                    }
                    if FORBIDDEN_ENUM_SERDE_CONTAINER_ATTRS
                        .iter()
                        .any(|forbidden| segment.ident == *forbidden)
                    {
                        return Err(format!(
                            "plain-unit-enum drift proof {name} must not carry the serde container attribute `{}`",
                            segment.ident
                        ));
                    }
                }
            }
            Ok(())
        }
        syn::Meta::List(list) if list.path.is_ident("cfg_attr") => {
            let metas = list
                .parse_args_with(
                    syn::punctuated::Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated,
                )
                .map_err(|error| {
                    format!("cannot parse cfg_attr container attribute on {name}: {error}")
                })?;
            for nested in metas.iter().skip(1) {
                forbid_container_option(nested, name)?;
            }
            Ok(())
        }
        syn::Meta::Path(path) | syn::Meta::NameValue(syn::MetaNameValue { path, .. })
            if path.is_ident("serde") =>
        {
            Err(format!(
                "plain-unit-enum drift proof {name} carries a malformed serde container attribute (expected `#[serde(...)]`)"
            ))
        }
        _ => Ok(()),
    }
}

struct PlainEnumSourceChecks<'a> {
    name: &'a str,
    definitions: usize,
    derives_serialize: bool,
    derives_deserialize: bool,
    errors: Vec<String>,
}

impl PlainEnumSourceChecks<'_> {
    fn inspect_enum(&mut self, item: &syn::ItemEnum) {
        if item.attrs.iter().any(is_cfg_test) {
            return;
        }
        if item.ident != self.name {
            return;
        }
        self.definitions += 1;
        match has_derive(&item.attrs, "Serialize") {
            Ok(found) => self.derives_serialize |= found,
            Err(error) => self.errors.push(error.to_string()),
        }
        match has_derive(&item.attrs, "Deserialize") {
            Ok(found) => self.derives_deserialize |= found,
            Err(error) => self.errors.push(error.to_string()),
        }
        for variant in &item.variants {
            if !matches!(variant.fields, syn::Fields::Unit) {
                self.errors.push(format!(
                    "plain-unit-enum drift proof {}: variant {} carries a payload; every variant must be a unit variant",
                    self.name, variant.ident
                ));
            }
        }
        if let Err(error) = check_enum_serde_container_attrs(&item.attrs, self.name) {
            self.errors.push(error);
        }
    }
}

impl<'ast> Visit<'ast> for PlainEnumSourceChecks<'_> {
    /// Narrow module-level traversal matching the scanner's definition scope:
    /// only enum and module items are descended into, so an enum nested inside
    /// a `#[cfg(test)]` function, const, or impl method body is never reached
    /// and cannot satisfy a proof.
    fn visit_item(&mut self, item: &'ast syn::Item) {
        match item {
            syn::Item::Enum(enum_item) => self.inspect_enum(enum_item),
            syn::Item::Mod(module_item) if !module_item.attrs.iter().any(is_cfg_test) => {
                syn::visit::visit_item_mod(self, module_item);
            }
            _ => {}
        }
    }
}

/// Parse the pinned source and require exactly one enum definition of the
/// pinned name that plainly derives both Serialize and Deserialize, has unit
/// variants only, and carries no forbidden serde container attribute.
pub(in crate::wire::tests::wire_dictionary) fn validate_plain_unit_enum_drift_proof_source(
    source: &str,
    name: &str,
) -> Result<(), String> {
    let ast = syn::parse_file(source)
        .map_err(|error| format!("cannot parse pinned source of {name}: {error}"))?;
    let mut checks = PlainEnumSourceChecks {
        name,
        definitions: 0,
        derives_serialize: false,
        derives_deserialize: false,
        errors: Vec::new(),
    };
    checks.visit_file(&ast);
    if let Some(error) = checks.errors.first() {
        return Err(format!("plain-unit-enum drift proof {name}: {error}"));
    }
    if checks.definitions != 1 {
        return Err(format!(
            "plain-unit-enum drift proof {name} must have exactly one enum definition in its pinned source"
        ));
    }
    if !checks.derives_serialize {
        return Err(format!(
            "plain-unit-enum drift proof {name} must plainly derive Serialize"
        ));
    }
    if !checks.derives_deserialize {
        return Err(format!(
            "plain-unit-enum drift proof {name} must plainly derive Deserialize"
        ));
    }
    Ok(())
}

/// Check calls as AST evidence only; this is not a semantic test proof.
pub(in crate::wire::tests::wire_dictionary) fn validate_plain_unit_enum_drift_proof_evidence(
    name: &str,
    test_path: &str,
    snapshot_kind: &str,
    source_kind: SourceImplKind,
    tracked: bool,
    test_text: Option<&str>,
) -> Result<(), String> {
    if snapshot_kind != "enum" {
        return Err(format!(
            "plain-unit-enum drift proof {name} requires snapshot kind enum"
        ));
    }
    if source_kind != SourceImplKind::PlainDerived {
        return Err(format!(
            "plain-unit-enum drift proof {name} requires plain-derived source"
        ));
    }
    if !tracked {
        return Err(format!(
            "plain-unit-enum drift proof {name} test path {test_path} is not tracked"
        ));
    }
    let text = test_text.ok_or_else(|| {
        format!("plain-unit-enum drift proof {name} test path {test_path} is missing")
    })?;
    validate_codec_call_evidence("plain-unit-enum", name, test_path, text)
}

pub(in crate::wire::tests::wire_dictionary) fn validate_plain_unit_enum_drift_proofs_for(
    corpus: &Corpus,
    proofs: &[(&str, &str)],
) -> Result<(), String> {
    let root = repository_root()?;
    for (name, test_path) in proofs {
        let snapshot =
            corpus.snapshot.types.get(*name).ok_or_else(|| {
                format!("plain-unit-enum drift proof {name} is not a snapshot type")
            })?;
        let definitions = corpus.defining.get(*name).ok_or_else(|| {
            format!("plain-unit-enum drift proof {name} has no source definition")
        })?;
        let source_path = snapshot_path_for(name, snapshot, definitions)?;
        let source_kind = source_impl_kind_at(&source_path, name)?;
        let source = std::fs::read_to_string(&source_path).map_err(|error| {
            format!(
                "cannot read pinned source {}: {error}",
                source_path.display()
            )
        })?;
        validate_plain_unit_enum_drift_proof_source(&source, name)?;
        let text = tracked_test_file(&root, test_path)?;
        validate_plain_unit_enum_drift_proof_evidence(
            name,
            test_path,
            &snapshot.kind,
            source_kind,
            text.is_some(),
            text.as_deref(),
        )?;
    }
    Ok(())
}

pub(in crate::wire::tests::wire_dictionary) fn validate_plain_unit_enum_drift_proofs(
    corpus: &Corpus,
) -> Result<(), String> {
    validate_plain_unit_enum_drift_proofs_for(corpus, PLAIN_UNIT_ENUM_DRIFT_PROOFS)
}
