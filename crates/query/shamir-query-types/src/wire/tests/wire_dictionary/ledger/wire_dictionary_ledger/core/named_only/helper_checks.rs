//! Named-only helper and owner source checks (moved verbatim from the
//! former `core/named_only.rs`).

use std::collections::BTreeSet;

use syn::visit::Visit;

use crate::wire::tests::wire_dictionary::ledger::wire_dictionary_ledger::core::status::{
    Status, NAMED_ONLY_HELPERS,
};
use crate::wire::tests::wire_dictionary::scan::wire_dictionary_scan_tests::Corpus;
use crate::wire::tests::wire_dictionary::scan::wire_dictionary_scan_typegraph::snapshot_path_for;

use super::attr_utils::{expr_attrs, has_derive, impl_item_attrs, is_cfg_test, item_attrs};

struct HelperSourceChecks<'a> {
    helper: &'a str,
    owner: &'a str,
    definitions: usize,
    derives_deserialize: bool,
    derives_serialize: bool,
    manual_serialize: bool,
    owner_mentions_helper: bool,
    owner_attr_mentions_helper: bool,
    errors: Vec<String>,
}

/// An owner may reference its decode helper through a serde container
/// attribute instead of an impl body: `#[serde(from = "Helper")]` names the
/// helper as the deserialization source. This stays decode-only: `into` and
/// serialization-side mentions are not accepted here.
fn owner_attr_mentions_helper(attrs: &[syn::Attribute], helper: &str) -> bool {
    attrs.iter().any(|attr| {
        attr.path().is_ident("serde")
            && attr
                .parse_args_with(
                    syn::punctuated::Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated,
                )
                .is_ok_and(|metas| {
                    metas.iter().any(|meta| {
                        matches!(meta, syn::Meta::NameValue(value)
                            if value.path.segments.last().is_some_and(|segment| {
                                segment.ident == "from"
                            })
                            && matches!(&value.value, syn::Expr::Lit(syn::ExprLit {
                                lit: syn::Lit::Str(lit), ..
                            }) if lit.value() == helper))
                    })
                })
    })
}

impl HelperSourceChecks<'_> {
    fn inspect_definition(&mut self, ident: &syn::Ident, attrs: &[syn::Attribute]) {
        if attrs.iter().any(is_cfg_test) {
            return;
        }
        if ident != self.helper {
            return;
        }
        self.definitions += 1;
        match has_derive(attrs, "Deserialize") {
            Ok(found) => self.derives_deserialize |= found,
            Err(error) => self.errors.push(error.to_string()),
        }
        match has_derive(attrs, "Serialize") {
            Ok(found) => self.derives_serialize |= found,
            Err(error) => self.errors.push(error.to_string()),
        }
    }

    fn inspect_owner(&mut self, ident: &syn::Ident, attrs: &[syn::Attribute]) {
        if attrs.iter().any(is_cfg_test) {
            return;
        }
        if ident == self.owner && owner_attr_mentions_helper(attrs, self.helper) {
            self.owner_attr_mentions_helper = true;
        }
    }
}

impl<'ast> Visit<'ast> for HelperSourceChecks<'_> {
    fn visit_item_mod(&mut self, item: &'ast syn::ItemMod) {
        if item.attrs.iter().any(is_cfg_test) {
            return;
        }
        syn::visit::visit_item_mod(self, item);
    }

    fn visit_item_fn(&mut self, item: &'ast syn::ItemFn) {
        if item.attrs.iter().any(is_cfg_test) {
            return;
        }
        syn::visit::visit_item_fn(self, item);
    }

    fn visit_impl_item_fn(&mut self, item: &'ast syn::ImplItemFn) {
        if item.attrs.iter().any(is_cfg_test) {
            return;
        }
        syn::visit::visit_impl_item_fn(self, item);
    }

    fn visit_local(&mut self, item: &'ast syn::Local) {
        if item.attrs.iter().any(is_cfg_test) {
            return;
        }
        syn::visit::visit_local(self, item);
    }

    fn visit_expr(&mut self, item: &'ast syn::Expr) {
        if !expr_attrs(item).iter().any(is_cfg_test) {
            syn::visit::visit_expr(self, item);
        }
    }

    fn visit_item_struct(&mut self, item: &'ast syn::ItemStruct) {
        self.inspect_definition(&item.ident, &item.attrs);
        self.inspect_owner(&item.ident, &item.attrs);
        syn::visit::visit_item_struct(self, item);
    }

    fn visit_item_enum(&mut self, item: &'ast syn::ItemEnum) {
        self.inspect_definition(&item.ident, &item.attrs);
        self.inspect_owner(&item.ident, &item.attrs);
        syn::visit::visit_item_enum(self, item);
    }

    fn visit_item_impl(&mut self, item: &'ast syn::ItemImpl) {
        if item.attrs.iter().any(is_cfg_test) {
            return;
        }
        let self_type = match item.self_ty.as_ref() {
            syn::Type::Path(path) => path
                .path
                .segments
                .last()
                .map(|segment| segment.ident.to_string()),
            _ => None,
        };
        if self_type.as_deref() == Some(self.helper)
            && item.trait_.as_ref().is_some_and(|(_, path, _)| {
                path.segments
                    .last()
                    .is_some_and(|segment| segment.ident == "Serialize")
            })
        {
            self.manual_serialize = true;
        }
        if self_type.as_deref() == Some(self.owner) {
            let mut refs = HelperReference(self.helper, false);
            refs.visit_item_impl(item);
            self.owner_mentions_helper |= refs.1;
        }
        syn::visit::visit_item_impl(self, item);
    }
}

struct HelperReference<'a>(&'a str, bool);

impl<'ast> Visit<'ast> for HelperReference<'_> {
    fn visit_item_mod(&mut self, item: &'ast syn::ItemMod) {
        if item.attrs.iter().any(is_cfg_test) {
            return;
        }
        syn::visit::visit_item_mod(self, item);
    }

    fn visit_expr(&mut self, node: &'ast syn::Expr) {
        if !expr_attrs(node).iter().any(is_cfg_test) {
            syn::visit::visit_expr(self, node);
        }
    }

    fn visit_stmt(&mut self, node: &'ast syn::Stmt) {
        let attrs = match node {
            syn::Stmt::Local(local) => Some(local.attrs.as_slice()),
            syn::Stmt::Item(item) => Some(item_attrs(item)),
            syn::Stmt::Expr(expr, _) => Some(expr_attrs(expr)),
            syn::Stmt::Macro(mac) => Some(mac.attrs.as_slice()),
        };
        if !attrs.is_some_and(|attrs| attrs.iter().any(is_cfg_test)) {
            syn::visit::visit_stmt(self, node);
        }
    }

    fn visit_item(&mut self, node: &'ast syn::Item) {
        if !item_attrs(node).iter().any(is_cfg_test) {
            syn::visit::visit_item(self, node);
        }
    }

    fn visit_impl_item(&mut self, node: &'ast syn::ImplItem) {
        if !impl_item_attrs(node).iter().any(is_cfg_test) {
            syn::visit::visit_impl_item(self, node);
        }
    }

    fn visit_local(&mut self, node: &'ast syn::Local) {
        if !node.attrs.iter().any(is_cfg_test) {
            syn::visit::visit_local(self, node);
        }
    }

    fn visit_arm(&mut self, node: &'ast syn::Arm) {
        if !node.attrs.iter().any(is_cfg_test) {
            syn::visit::visit_arm(self, node);
        }
    }

    fn visit_path(&mut self, path: &'ast syn::Path) {
        if path.segments.iter().any(|segment| segment.ident == self.0) {
            self.1 = true;
        }
        syn::visit::visit_path(self, path);
    }
}

pub(in crate::wire::tests::wire_dictionary) fn validate_named_only_helper_source(
    helper: &str,
    owner: &str,
    helper_source: &str,
    owner_source: &str,
) -> Result<(), String> {
    let helper_ast = syn::parse_file(helper_source)
        .map_err(|error| format!("cannot parse named-only helper source for {helper}: {error}"))?;
    let owner_ast = syn::parse_file(owner_source)
        .map_err(|error| format!("cannot parse named-only owner source for {owner}: {error}"))?;
    let mut checks = HelperSourceChecks {
        helper,
        owner,
        definitions: 0,
        derives_deserialize: false,
        derives_serialize: false,
        manual_serialize: false,
        owner_mentions_helper: false,
        owner_attr_mentions_helper: false,
        errors: Vec::new(),
    };
    checks.visit_file(&helper_ast);
    let mut owner_checks = HelperSourceChecks {
        helper,
        owner,
        definitions: 0,
        derives_deserialize: false,
        derives_serialize: false,
        manual_serialize: false,
        owner_mentions_helper: false,
        owner_attr_mentions_helper: false,
        errors: Vec::new(),
    };
    owner_checks.visit_file(&owner_ast);
    checks.owner_mentions_helper |= owner_checks.owner_mentions_helper;
    checks.owner_attr_mentions_helper |= owner_checks.owner_attr_mentions_helper;
    checks.manual_serialize |= owner_checks.manual_serialize;
    checks.errors.extend(owner_checks.errors);
    if let Some(error) = checks.errors.first() {
        return Err(format!("named-only helper {helper}: {error}"));
    }
    if checks.definitions != 1 {
        return Err(format!(
            "named-only helper {helper} must have exactly one definition in its pinned source"
        ));
    }
    if !checks.derives_deserialize {
        return Err(format!(
            "named-only helper {helper} must derive Deserialize"
        ));
    }
    if checks.derives_serialize {
        return Err(format!(
            "named-only helper {helper} must not derive Serialize"
        ));
    }
    if checks.manual_serialize {
        return Err(format!(
            "named-only helper {helper} must not have a manual Serialize impl"
        ));
    }
    if !(checks.owner_mentions_helper || checks.owner_attr_mentions_helper) {
        return Err(format!(
            "named-only owner {owner} does not reference helper {helper}"
        ));
    }
    Ok(())
}

pub(in crate::wire::tests::wire_dictionary) fn validate_named_only_helper_state(
    helper: &str,
    states: &std::collections::BTreeMap<String, Status>,
    converted: &BTreeSet<String>,
) -> Result<(), String> {
    if converted.contains(helper) {
        return Err(format!(
            "named-only helper {helper} is also detected as converted"
        ));
    }
    if !matches!(states.get(helper), Some(Status::Classified)) {
        return Err(format!("named-only helper {helper} is not classified"));
    }
    Ok(())
}

pub(in crate::wire::tests::wire_dictionary) fn validate_named_only_helpers(
    corpus: &Corpus,
    states: &std::collections::BTreeMap<String, Status>,
    converted: &BTreeSet<String>,
) -> Result<(), String> {
    for (helper, owner) in NAMED_ONLY_HELPERS {
        validate_named_only_helper_state(helper, states, converted)?;
        let helper_snapshot = corpus
            .snapshot
            .types
            .get(*helper)
            .ok_or_else(|| format!("named-only helper {helper} is not a snapshot type"))?;
        let helper_defs = corpus
            .defining
            .get(*helper)
            .ok_or_else(|| format!("named-only helper {helper} has no defining source"))?;
        let helper_path = snapshot_path_for(helper, helper_snapshot, helper_defs)?;
        let owner_snapshot = corpus
            .snapshot
            .types
            .get(*owner)
            .ok_or_else(|| format!("named-only owner {owner} is not a snapshot type"))?;
        let owner_defs = corpus
            .defining
            .get(*owner)
            .ok_or_else(|| format!("named-only owner {owner} has no defining source"))?;
        let owner_path = snapshot_path_for(owner, owner_snapshot, owner_defs)?;
        let helper_source = std::fs::read_to_string(&helper_path).map_err(|error| {
            format!(
                "cannot read named-only helper source {}: {error}",
                helper_path.display()
            )
        })?;
        let owner_source = std::fs::read_to_string(&owner_path).map_err(|error| {
            format!(
                "cannot read named-only owner source {}: {error}",
                owner_path.display()
            )
        })?;
        validate_named_only_helper_source(helper, owner, &helper_source, &owner_source)?;
    }
    Ok(())
}
