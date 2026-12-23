use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use syn::parse::{Parse, ParseStream};
use syn::visit::Visit;

use super::named_only::{expr_attrs, has_derive, impl_item_attrs, is_cfg_test, item_attrs};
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
        if item.attrs.iter().any(is_cfg_test) {
            return;
        }
        if !self.allow_proofs {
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
        if self.allow_proofs && mac.path.is_ident("macro_rules") {
            let (ser, de) = macro_numeric_pair(mac, &self.type_name);
            self.manual_serialize |= ser;
            self.manual_deserialize |= de;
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
        let retired = match retired_named_attribute(attrs) {
            Ok(found) => found,
            Err(error) => {
                self.errors.push(error.to_string());
                return;
            }
        };
        match (wire_codec, retired.as_deref()) {
            (true, None) => self.converted = true,
            (true, Some(key)) => self.errors.push(format!(
                "conversion source for {} carries retired {key}: WireCodec is numeric only",
                self.type_name
            )),
            (false, Some(key @ (NAMED_WITH | REMOTE_SELF))) => self.errors.push(format!(
                "conversion source for {} is missing WireCodec derive half required by {key}",
                self.type_name
            )),
            (false, _) => {}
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

const NAMED_WITH: &str = "wire_codec(named_with)";
const REMOTE_SELF: &str = "serde remote Self";

/// The first attribute of the removed named form on the item, `cfg_attr` included.
fn retired_named_attribute(attrs: &[syn::Attribute]) -> syn::Result<Option<String>> {
    fn in_meta(meta: &syn::Meta) -> syn::Result<Option<String>> {
        let syn::Meta::List(list) = meta else {
            return Ok(None);
        };
        if !["serde", "wire_codec", "cfg_attr"]
            .iter()
            .any(|name| list.path.is_ident(name))
        {
            return Ok(None);
        }
        let metas = list.parse_args_with(
            syn::punctuated::Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated,
        )?;
        if list.path.is_ident("cfg_attr") {
            for nested in metas.iter().skip(1) {
                if let found @ Some(_) = in_meta(nested)? {
                    return Ok(found);
                }
            }
            return Ok(None);
        }
        if list.path.is_ident("wire_codec") {
            return Ok(metas
                .iter()
                .any(|nested| nested.path().is_ident("named_with"))
                .then(|| NAMED_WITH.to_string()));
        }
        Ok(metas.iter().find_map(|nested| {
            let key = nested.path().get_ident()?.to_string();
            match key.as_str() {
                "remote" => Some(match nested {
                    syn::Meta::NameValue(value)
                        if matches!(&value.value, syn::Expr::Lit(expr)
                            if matches!(&expr.lit, syn::Lit::Str(lit) if lit.value() == "Self")) =>
                    {
                        REMOTE_SELF.to_string()
                    }
                    _ => "serde remote".to_string(),
                }),
                "tag" | "content" | "untagged" | "rename_all" => Some(format!("serde {key}")),
                _ => None,
            }
        }))
    }

    // A conversion-relevant attribute wins over a plain container attribute.
    let mut first = None;
    for attr in attrs {
        match in_meta(&attr.meta)? {
            Some(key) if key == NAMED_WITH || key == REMOTE_SELF => return Ok(Some(key)),
            found => first = first.or(found),
        }
    }
    Ok(first)
}

struct WireModeCall(bool);

impl<'ast> Visit<'ast> for WireModeCall {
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

    fn visit_expr_call(&mut self, node: &'ast syn::ExprCall) {
        let wire_mode = match node.func.as_ref() {
            syn::Expr::Path(path) => path.path.segments.iter().any(|segment| {
                let ident = segment.ident.to_string();
                ident == "is_wire_mode"
                    || matches!(
                        ident.as_str(),
                        "serialize_indexed"
                            | "deserialize_any"
                            | "deserialize_wire"
                            | "NumericKeys"
                            | "NumericValue"
                            | "next_numeric_value"
                    )
                    || ident.starts_with("serialize_numeric")
            }),
            _ => false,
        };
        if wire_mode {
            self.0 = true;
        }
        syn::visit::visit_expr_call(self, node);
    }

    fn visit_expr_method_call(&mut self, node: &'ast syn::ExprMethodCall) {
        // A manual Deserialize half that dispatches through `deserialize_any`
        // is a numeric visitor decoder even when it has no wire-mode guard.
        let method = node.method.to_string();
        let serializer_arg = matches!(node.args.iter().next(),
            Some(syn::Expr::Path(arg)) if arg.path.is_ident("serializer"));
        if method == "deserialize_any"
            || matches!(
                method.as_str(),
                "serialize_u8" | "serialize_u16" | "serialize_u32" | "serialize_u64"
            )
            || (method == "serialize" && node.args.len() == 1 && serializer_arg)
        {
            self.0 = true;
        }
        syn::visit::visit_expr_method_call(self, node);
    }

    fn visit_path(&mut self, node: &'ast syn::Path) {
        if node
            .segments
            .iter()
            .any(|segment| segment.ident.to_string().starts_with("__WireCodec"))
        {
            self.0 = true;
        }
        syn::visit::visit_path(self, node);
    }

    fn visit_lit_str(&mut self, node: &'ast syn::LitStr) {
        if node.value().contains("requires numeric wire") {
            self.0 = true;
        }
        syn::visit::visit_lit_str(self, node);
    }
}

/// Numeric evidence collected from one macro-generated `impl` body.
#[derive(Default)]
struct MacroEvidence {
    numeric_keys: bool,
    numeric_value: bool,
    serialize_indexed: bool,
    serialize_u64: bool,
    serialize_numeric: bool,
    wire_codec_mirror: bool,
    deserialize_any: bool,
    deserialize_wire: bool,
    numeric_refusal: bool,
}

impl MacroEvidence {
    fn serialize_side(&self) -> bool {
        self.numeric_value
            || self.numeric_keys
            || self.serialize_indexed
            || self.serialize_u64
            || self.serialize_numeric
            || self.wire_codec_mirror
            || self.numeric_refusal
    }

    fn deserialize_side(&self) -> bool {
        self.numeric_keys
            || self.deserialize_any
            || self.deserialize_wire
            || self.wire_codec_mirror
            || self.numeric_refusal
    }
}

/// Token-level scan of a `macro_rules!` body for `impl ... for <type_name>`
/// headers with numeric-only manual serde evidence on each half.
fn macro_numeric_pair(mac: &syn::Macro, type_name: &str) -> (bool, bool) {
    let mut ser = false;
    let mut de = false;
    scan_macro_tokens(
        syn::buffer::TokenBuffer::new2(mac.tokens.clone()).begin(),
        type_name,
        &mut ser,
        &mut de,
    );
    (ser, de)
}

fn scan_macro_tokens(
    cursor: syn::buffer::Cursor<'_>,
    type_name: &str,
    ser: &mut bool,
    de: &mut bool,
) {
    let mut cursor = cursor;
    while !cursor.eof() {
        if let Some((ident, rest)) = cursor.ident() {
            cursor = if ident == "impl" {
                match impl_header(rest, type_name) {
                    Some((trait_ser, trait_de, evidence, after)) => {
                        *ser |= trait_ser && evidence.serialize_side();
                        *de |= trait_de && evidence.deserialize_side();
                        after
                    }
                    None => rest,
                }
            } else {
                rest
            };
        } else if let Some((inside, _, _, rest)) = cursor.any_group() {
            scan_macro_tokens(inside, type_name, ser, de);
            cursor = rest;
        } else if let Some((_, rest)) = cursor.punct() {
            cursor = rest;
        } else if let Some((_, rest)) = cursor.literal() {
            cursor = rest;
        } else if let Some((_, rest)) = cursor.lifetime() {
            cursor = rest;
        } else if let Some((_tree, rest)) = cursor.token_tree() {
            cursor = rest;
        } else {
            break;
        }
    }
}

/// Parse `impl <...> Trait<...> for Type { body }` after the `impl` token:
/// returns evidence from the brace body and the cursor past it, or `None`
/// when the shape does not match (invalid impls are simply aborted).
fn impl_header<'a>(
    mut cursor: syn::buffer::Cursor<'a>,
    type_name: &str,
) -> Option<(bool, bool, MacroEvidence, syn::buffer::Cursor<'a>)> {
    let mut serialize = false;
    let mut deserialize = false;
    loop {
        if let Some((ident, rest)) = cursor.ident() {
            match ident.to_string().as_str() {
                "for" => {
                    cursor = rest;
                    break;
                }
                "Serialize" => serialize = true,
                "Deserialize" => deserialize = true,
                _ => {}
            }
            cursor = rest;
        } else if let Some((_, _, _, rest)) = cursor.any_group() {
            cursor = rest;
        } else if let Some((_, rest)) = cursor.punct() {
            cursor = rest;
        } else if let Some((_, rest)) = cursor.literal() {
            cursor = rest;
        } else if let Some((_, rest)) = cursor.lifetime() {
            cursor = rest;
        } else if let Some((_tree, rest)) = cursor.token_tree() {
            cursor = rest;
        } else {
            return None;
        }
    }
    let (ident, rest) = cursor.ident()?;
    if ident != type_name {
        return None;
    }
    let (inside, delimiter, _span, after) = rest.any_group()?;
    if format!("{delimiter:?}") != "Brace" {
        return None;
    }
    let mut evidence = MacroEvidence::default();
    scan_evidence(inside, &mut evidence);
    Some((serialize, deserialize, evidence, after))
}

fn scan_evidence(mut cursor: syn::buffer::Cursor<'_>, evidence: &mut MacroEvidence) {
    while !cursor.eof() {
        if let Some((ident, rest)) = cursor.ident() {
            let ident = ident.to_string();
            match ident.as_str() {
                "NumericKeys" => evidence.numeric_keys = true,
                "NumericValue" => evidence.numeric_value = true,
                "serialize_indexed" => evidence.serialize_indexed = true,
                "serialize_u64" => evidence.serialize_u64 = true,
                "deserialize_any" => evidence.deserialize_any = true,
                "deserialize_wire" => evidence.deserialize_wire = true,
                _ => {}
            }
            if ident.starts_with("serialize_numeric") {
                evidence.serialize_numeric = true;
            }
            if ident.starts_with("__WireCodec") {
                evidence.wire_codec_mirror = true;
            }
            cursor = rest;
        } else if let Some((inside, _, _, rest)) = cursor.any_group() {
            scan_evidence(inside, evidence);
            cursor = rest;
        } else if let Some((literal, rest)) = cursor.literal() {
            if literal.to_string().contains("requires numeric wire") {
                evidence.numeric_refusal = true;
            }
            cursor = rest;
        } else if let Some((_, rest)) = cursor.punct() {
            cursor = rest;
        } else if let Some((_, rest)) = cursor.lifetime() {
            cursor = rest;
        } else if let Some((_tree, rest)) = cursor.token_tree() {
            cursor = rest;
        } else {
            break;
        }
    }
}

/// ASTs of `#[path = "..."] mod name;` files referenced by the selected source:
/// impls kept in a path module (e.g. `DbResponse`'s codec) still classify the type.
fn path_module_asts<'a>(
    parsed: &'a [(PathBuf, syn::File)],
    ast: &syn::File,
    selected: &Path,
) -> Vec<&'a syn::File> {
    let mut out = Vec::new();
    let mut seen: BTreeSet<PathBuf> = BTreeSet::new();
    let mut queue: Vec<(&syn::File, PathBuf)> = vec![(ast, selected.to_path_buf())];
    while let Some((file_ast, file_path)) = queue.pop() {
        let parent = file_path.parent().unwrap_or(Path::new("")).to_path_buf();
        for item in &file_ast.items {
            let syn::Item::Mod(module) = item else {
                continue;
            };
            if module.content.is_some() {
                continue;
            }
            for attr in &module.attrs {
                if !attr.path().is_ident("path") {
                    continue;
                }
                let syn::Meta::NameValue(value) = &attr.meta else {
                    continue;
                };
                let syn::Expr::Lit(expr) = &value.value else {
                    continue;
                };
                let syn::Lit::Str(lit) = &expr.lit else {
                    continue;
                };
                let target = parent.join(lit.value());
                if !seen.insert(target.clone()) {
                    continue;
                }
                if let Some((_, module_file)) = parsed
                    .iter()
                    .find(|(path, _)| path.components().eq(target.components()))
                {
                    out.push(module_file);
                    queue.push((module_file, target));
                }
            }
        }
    }
    out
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
    for module_ast in path_module_asts(parsed, ast, selected) {
        detector.visit_file(module_ast);
    }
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
