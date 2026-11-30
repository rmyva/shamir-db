use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use syn::parse::{Parse, ParseStream};
use syn::visit::Visit;

use crate::wire::tests::wire_dictionary::scan::wire_dictionary_scan_source::collect_rs_files;
use crate::wire::tests::wire_dictionary::scan::wire_dictionary_scan_tests::Corpus;
use crate::wire::tests::wire_dictionary::scan::wire_dictionary_scan_typegraph::{
    snapshot_path_for, validate_snapshot_path_pin,
};

#[derive(Default)]
struct Detector {
    converted: bool,
    type_name: String,
    allow_derive: bool,
    allow_proofs: bool,
    manual_serialize: bool,
    manual_deserialize: bool,
    errors: Vec<String>,
}

impl<'ast> Visit<'ast> for Detector {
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

    fn visit_item_const(&mut self, item: &'ast syn::ItemConst) {
        if item.attrs.iter().any(is_cfg_test) {
            return;
        }
        syn::visit::visit_item_const(self, item);
    }

    fn visit_item_macro(&mut self, item: &'ast syn::ItemMacro) {
        if item.attrs.iter().any(is_cfg_test) {
            return;
        }
        syn::visit::visit_item_macro(self, item);
    }

    fn visit_item_struct(&mut self, item: &'ast syn::ItemStruct) {
        self.check_derive(&item.ident, &item.attrs);
        syn::visit::visit_item_struct(self, item);
    }

    fn visit_item_enum(&mut self, item: &'ast syn::ItemEnum) {
        self.check_derive(&item.ident, &item.attrs);
        syn::visit::visit_item_enum(self, item);
    }

    fn visit_item_union(&mut self, item: &'ast syn::ItemUnion) {
        self.check_derive(&item.ident, &item.attrs);
        syn::visit::visit_item_union(self, item);
    }

    fn visit_derive_input(&mut self, input: &'ast syn::DeriveInput) {
        self.check_derive(&input.ident, &input.attrs);
        syn::visit::visit_derive_input(self, input);
    }

    fn visit_item_impl(&mut self, item: &'ast syn::ItemImpl) {
        if !self.allow_proofs || item.attrs.iter().any(is_cfg_test) {
            return;
        }
        if let Some((_, trait_path, _)) = &item.trait_ {
            let trait_name = trait_path
                .segments
                .last()
                .map(|segment| segment.ident.to_string());
            let self_type = match item.self_ty.as_ref() {
                syn::Type::Path(path) => path
                    .path
                    .segments
                    .last()
                    .map(|segment| segment.ident.to_string()),
                _ => None,
            };
            if matches!(trait_name.as_deref(), Some("Serialize" | "Deserialize"))
                && self_type.as_deref() == Some(self.type_name.as_str())
            {
                let mut calls = WireModeCall(false);
                calls.visit_item_impl(item);
                if calls.0 {
                    match trait_name.as_deref() {
                        Some("Serialize") => self.manual_serialize = true,
                        Some("Deserialize") => self.manual_deserialize = true,
                        _ => unreachable!(),
                    }
                }
            }
        }
        syn::visit::visit_item_impl(self, item);
    }

    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        if self.allow_proofs
            && mac
                .path
                .segments
                .last()
                .is_some_and(|segment| segment.ident == REGISTERED_CONVERSION_MACRO)
        {
            match syn::parse2::<ConversionMacroInput>(mac.tokens.clone()) {
                Ok(input) if input.source == self.type_name => self.converted = true,
                Ok(_) => {}
                Err(error) => self.errors.push(error.to_string()),
            }
        }
        syn::visit::visit_macro(self, mac);
    }
}

impl Detector {
    fn check_derive(&mut self, ident: &syn::Ident, attrs: &[syn::Attribute]) {
        if !self.allow_derive || ident != self.type_name.as_str() || attrs.iter().any(is_cfg_test) {
            return;
        }
        let wire_codec = match has_derive(attrs, "WireCodec") {
            Ok(found) => found,
            Err(error) => {
                self.errors.push(error.to_string());
                return;
            }
        };
        let remote_self = match has_serde_remote_self(attrs) {
            Ok(found) => found,
            Err(error) => {
                self.errors.push(error.to_string());
                return;
            }
        };
        let named_with = match has_wire_codec_named_with(attrs) {
            Ok(found) => found,
            Err(error) => {
                self.errors.push(error.to_string());
                return;
            }
        };
        if named_with && remote_self {
            self.errors.push(format!(
                "conversion source for {} has incompatible WireCodec derive options: wire_codec(named_with) and serde remote Self",
                self.type_name
            ));
        } else if wire_codec && (remote_self || named_with) {
            self.converted = true;
        } else if wire_codec {
            self.errors.push(format!(
                "conversion source for {} is missing serde remote Self or wire_codec(named_with) half required by WireCodec",
                self.type_name
            ));
        } else if named_with {
            self.errors.push(format!(
                "conversion source for {} is missing WireCodec derive half required by wire_codec(named_with)",
                self.type_name
            ));
        } else if remote_self {
            self.errors.push(format!(
                "conversion source for {} is missing WireCodec derive half required by serde remote Self",
                self.type_name
            ));
        }
    }

    fn finish(&mut self) {
        let complete_manual_pair = self.manual_serialize && self.manual_deserialize;
        self.converted |= complete_manual_pair;
        if self.converted {
            return;
        }
        if self.manual_serialize && !self.manual_deserialize {
            self.errors.push(format!(
                "conversion source for {} is missing manual Deserialize half",
                self.type_name
            ));
        } else if self.manual_deserialize && !self.manual_serialize {
            self.errors.push(format!(
                "conversion source for {} is missing manual Serialize half",
                self.type_name
            ));
        }
    }
}

const REGISTERED_CONVERSION_MACRO: &str = "external_enum";

struct ConversionMacroInput {
    source: syn::Ident,
}

impl Parse for ConversionMacroInput {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        let source = input.parse()?;
        input.parse::<syn::Token![=>]>()?;
        let _: syn::Ident = input.parse()?;
        let content;
        syn::braced!(content in input);
        // The variant list is not inspected; a nested stream must be drained.
        content.step(|cursor| {
            let mut rest = *cursor;
            while let Some((_, next)) = rest.token_tree() {
                rest = next;
            }
            Ok(((), rest))
        })?;
        Ok(Self { source })
    }
}

fn is_cfg_test(attr: &syn::Attribute) -> bool {
    if attr.path().is_ident("cfg") {
        return attr
            .parse_args::<syn::Meta>()
            .is_ok_and(|meta| meta_mentions_test(&meta));
    }
    if attr.path().is_ident("cfg_attr") {
        return attr
            .parse_args_with(
                syn::punctuated::Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated,
            )
            .is_ok_and(|metas| metas.first().is_some_and(meta_mentions_test));
    }
    false
}

fn meta_mentions_test(meta: &syn::Meta) -> bool {
    match meta {
        syn::Meta::Path(path) => path.is_ident("test"),
        syn::Meta::List(list) => list
            .parse_args_with(
                syn::punctuated::Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated,
            )
            .is_ok_and(|nested| nested.iter().any(meta_mentions_test)),
        syn::Meta::NameValue(_) => false,
    }
}

fn has_derive(attrs: &[syn::Attribute], wanted: &str) -> syn::Result<bool> {
    fn in_meta(meta: &syn::Meta, wanted: &str) -> syn::Result<bool> {
        match meta {
            syn::Meta::List(list) if list.path.is_ident("derive") => {
                let paths = list.parse_args_with(
                    syn::punctuated::Punctuated::<syn::Path, syn::Token![,]>::parse_terminated,
                )?;
                Ok(paths.iter().any(|path| {
                    path.segments
                        .last()
                        .is_some_and(|segment| segment.ident == wanted)
                }))
            }
            syn::Meta::List(list) if list.path.is_ident("cfg_attr") => {
                let metas = list.parse_args_with(
                    syn::punctuated::Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated,
                )?;
                for nested in metas.iter().skip(1) {
                    if in_meta(nested, wanted)? {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
            _ => Ok(false),
        }
    }

    for attr in attrs {
        if attr.path().is_ident("derive") {
            let paths = attr.parse_args_with(
                syn::punctuated::Punctuated::<syn::Path, syn::Token![,]>::parse_terminated,
            )?;
            if paths.iter().any(|path| {
                path.segments
                    .last()
                    .is_some_and(|segment| segment.ident == wanted)
            }) {
                return Ok(true);
            }
        } else if attr.path().is_ident("cfg_attr") {
            let metas = attr.parse_args_with(
                syn::punctuated::Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated,
            )?;
            for nested in metas.iter().skip(1) {
                if in_meta(nested, wanted)? {
                    return Ok(true);
                }
            }
        }
    }
    Ok(false)
}

fn has_wire_codec_named_with(attrs: &[syn::Attribute]) -> syn::Result<bool> {
    fn in_meta(meta: &syn::Meta) -> syn::Result<bool> {
        match meta {
            syn::Meta::List(list) if list.path.is_ident("wire_codec") => {
                let metas = list.parse_args_with(
                    syn::punctuated::Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated,
                )?;
                let mut found = false;
                for nested in &metas {
                    if nested.path().is_ident("named_with") {
                        match nested {
                            syn::Meta::NameValue(value) => match &value.value {
                                syn::Expr::Lit(expr) if matches!(&expr.lit, syn::Lit::Str(_)) => {
                                    found = true;
                                }
                                _ => {
                                    return Err(syn::Error::new_spanned(
                                        nested,
                                        "wire_codec named_with value must be a string",
                                    ));
                                }
                            },
                            _ => {
                                return Err(syn::Error::new_spanned(
                                    nested,
                                    "wire_codec named_with value must be a string",
                                ));
                            }
                        }
                    }
                }
                Ok(found)
            }
            syn::Meta::List(list) if list.path.is_ident("cfg_attr") => {
                let metas = list.parse_args_with(
                    syn::punctuated::Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated,
                )?;
                for nested in metas.iter().skip(1) {
                    if in_meta(nested)? {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
            _ => Ok(false),
        }
    }

    for attr in attrs {
        if (attr.path().is_ident("wire_codec") || attr.path().is_ident("cfg_attr"))
            && in_meta(&attr.meta)?
        {
            return Ok(true);
        }
    }
    Ok(false)
}

fn has_serde_remote_self(attrs: &[syn::Attribute]) -> syn::Result<bool> {
    fn in_meta(meta: &syn::Meta) -> syn::Result<bool> {
        match meta {
            syn::Meta::List(list) if list.path.is_ident("serde") => {
                let metas = list.parse_args_with(
                    syn::punctuated::Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated,
                )?;
                Ok(metas.iter().any(|nested| {
                    matches!(nested, syn::Meta::NameValue(value)
                        if value.path.is_ident("remote")
                            && matches!(&value.value, syn::Expr::Lit(expr)
                                if matches!(&expr.lit, syn::Lit::Str(lit) if lit.value() == "Self")))
                }))
            }
            syn::Meta::List(list) if list.path.is_ident("cfg_attr") => {
                let metas = list.parse_args_with(
                    syn::punctuated::Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated,
                )?;
                for nested in metas.iter().skip(1) {
                    if in_meta(nested)? {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
            _ => Ok(false),
        }
    }

    for attr in attrs {
        if (attr.path().is_ident("serde") || attr.path().is_ident("cfg_attr"))
            && in_meta(&attr.meta)?
        {
            return Ok(true);
        }
    }
    Ok(false)
}

struct WireModeCall(bool);

impl<'ast> Visit<'ast> for WireModeCall {
    fn visit_expr_call(&mut self, node: &'ast syn::ExprCall) {
        if let syn::Expr::Path(path) = node.func.as_ref() {
            if path
                .path
                .segments
                .last()
                .is_some_and(|segment| segment.ident == "is_wire_mode")
            {
                self.0 = true;
            }
        }
        syn::visit::visit_expr_call(self, node);
    }
}

fn detect_converted_from_parsed(
    parsed: &[(PathBuf, syn::File)],
    selected: &Path,
    type_name: &str,
    allow_proofs: bool,
) -> Result<bool, String> {
    let mut detector = Detector {
        type_name: type_name.to_owned(),
        allow_derive: true,
        allow_proofs,
        ..Detector::default()
    };
    let ast = parsed
        .iter()
        .find(|(file, _)| file == selected)
        .map(|(_, ast)| ast)
        .ok_or_else(|| {
            format!(
                "selected conversion source {} was not parsed",
                selected.display()
            )
        })?;
    detector.visit_file(ast);
    detector.finish();
    if let Some(error) = detector.errors.first() {
        return Err(format!("conversion source error for {type_name}: {error}"));
    }
    Ok(detector.converted)
}

pub(in crate::wire::tests::wire_dictionary) fn converted_types_from_sources(
    sources: &[(&str, &str)],
    selected_path: &str,
    type_name: &str,
) -> Result<bool, String> {
    let mut parsed = Vec::new();
    for (path, source) in sources {
        let ast = syn::parse_file(source)
            .map_err(|error| format!("cannot parse conversion source {path}: {error}"))?;
        parsed.push((PathBuf::from(path), ast));
    }
    let selected = Path::new(selected_path);
    let allow_proofs = !selected.starts_with(Path::new("src/wire/tests"));
    detect_converted_from_parsed(&parsed, selected, type_name, allow_proofs)
}

pub(in crate::wire::tests::wire_dictionary) fn converted_types_from_source(
    source: &str,
    type_name: &str,
) -> Result<bool, String> {
    converted_types_from_sources(&[("fixture.rs", source)], "fixture.rs", type_name)
}

pub(in crate::wire::tests::wire_dictionary) fn converted_types(
    corpus: &Corpus,
) -> Result<BTreeSet<String>, String> {
    let mut converted = BTreeSet::new();
    let source_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    collect_rs_files(&source_root, &mut files)?;
    let mut parsed = Vec::new();
    for file in files {
        if file.starts_with(source_root.join("wire/tests")) {
            continue;
        }
        let source = std::fs::read_to_string(&file)
            .map_err(|error| format!("cannot read {}: {error}", file.display()))?;
        let ast = syn::parse_file(&source)
            .map_err(|error| format!("cannot parse {}: {error}", file.display()))?;
        parsed.push((file, ast));
    }

    for (name, snapshot) in &corpus.snapshot.types {
        if snapshot.crate_name != "shamir-query-types" || snapshot.verdict != "named" {
            continue;
        }
        let definitions = corpus.defining.get(name).ok_or_else(|| {
            format!("converted-proof owner {name} has no definition; update the snapshot path pin")
        })?;
        let pin = snapshot.path.as_deref().ok_or_else(|| {
            format!("converted-proof owner {name} has no snapshot path pin; update the snapshot path pin")
        })?;
        validate_snapshot_path_pin(name, Some(pin), Some(definitions))
            .map_err(|error| format!("{error}; update the snapshot path pin"))?;
        let selected = snapshot_path_for(name, snapshot, definitions).map_err(|error| {
            format!("converted-proof {name}: {error}; update the snapshot path pin")
        })?;
        if !selected.starts_with(&source_root) {
            return Err(format!(
                "converted-proof {name} pin `{}` is outside crate source; update the snapshot path pin",
                selected.display()
            ));
        }
        let allow_proofs = !selected.starts_with(source_root.join("wire/tests"));
        let detected = detect_converted_from_parsed(&parsed, &selected, name, allow_proofs)
            .map_err(|error| format!("cannot inspect conversion source for {name}: {error}"))?;
        if detected {
            converted.insert(name.clone());
        }
    }
    Ok(converted)
}
