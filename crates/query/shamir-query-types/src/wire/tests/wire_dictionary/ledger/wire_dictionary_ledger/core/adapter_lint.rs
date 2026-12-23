use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use syn::visit::Visit;

struct AdapterUse<'a> {
    aliases: BTreeSet<String>,
    error: Option<String>,
    path: &'a str,
}

impl<'ast> Visit<'ast> for AdapterUse<'_> {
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

    fn visit_item_use(&mut self, item: &'ast syn::ItemUse) {
        let mut found = Vec::new();
        collect_use_aliases(&item.tree, &mut Vec::new(), &mut found);
        for (segments, alias) in found {
            if segments
                .last()
                .is_some_and(|segment| segment == "IndexedKeys" || segment == "StrictIds")
            {
                self.aliases.insert(alias);
            }
        }
        syn::visit::visit_item_use(self, item);
    }

    fn visit_expr_call(&mut self, node: &'ast syn::ExprCall) {
        if forbidden(&node.func, &self.aliases) {
            self.fail("wire adapter constructor");
        }
        syn::visit::visit_expr_call(self, node);
    }

    fn visit_expr_struct(&mut self, node: &'ast syn::ExprStruct) {
        if path_is_indexed_keys(&node.path) {
            self.fail("IndexedKeys struct literal");
        }
        syn::visit::visit_expr_struct(self, node);
    }

    fn visit_expr_tuple(&mut self, node: &'ast syn::ExprTuple) {
        if node.elems.len() == 1 {
            if let Some(syn::Expr::Path(path)) = node.elems.first() {
                if path_is_indexed_keys(&path.path) {
                    self.fail("IndexedKeys tuple-struct constructor");
                }
            }
        }
        syn::visit::visit_expr_tuple(self, node);
    }
}

impl AdapterUse<'_> {
    fn fail(&mut self, kind: &str) {
        if self.error.is_none() {
            self.error = Some(format!("{kind} outside wire/codec/ in {}", self.path));
        }
    }
}

fn is_cfg_test(attr: &syn::Attribute) -> bool {
    attr.path().is_ident("cfg")
        && attr
            .parse_args::<syn::Ident>()
            .is_ok_and(|ident| ident == "test")
}

fn is_test_path(path: &str) -> bool {
    let normalized = path.replace('\\', "/");
    normalized.split('/').any(|part| part == "tests")
        || Path::new(&normalized)
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.ends_with("_tests.rs"))
}

fn path_is_indexed_keys(path: &syn::Path) -> bool {
    path.segments
        .last()
        .is_some_and(|segment| segment.ident == "IndexedKeys")
}

fn collect_use_aliases(
    tree: &syn::UseTree,
    prefix: &mut Vec<String>,
    out: &mut Vec<(Vec<String>, String)>,
) {
    match tree {
        syn::UseTree::Path(path) => {
            prefix.push(path.ident.to_string());
            collect_use_aliases(&path.tree, prefix, out);
            prefix.pop();
        }
        syn::UseTree::Name(name) => {
            let mut path = prefix.clone();
            path.push(name.ident.to_string());
            out.push((path, name.ident.to_string()));
        }
        syn::UseTree::Rename(rename) => {
            let mut path = prefix.clone();
            path.push(rename.ident.to_string());
            out.push((path, rename.rename.to_string()));
        }
        syn::UseTree::Group(group) => {
            for item in &group.items {
                collect_use_aliases(item, prefix, out);
            }
        }
        syn::UseTree::Glob(_) => {}
    }
}

fn forbidden(expr: &syn::Expr, aliases: &BTreeSet<String>) -> bool {
    match expr {
        syn::Expr::Path(path) => {
            let names = path
                .path
                .segments
                .iter()
                .map(|segment| segment.ident.to_string())
                .collect::<Vec<_>>();
            let terminal = names.last().map(String::as_str).unwrap_or("");
            let constructor = if terminal == "new" && names.len() > 1 {
                names[names.len() - 2].as_str()
            } else {
                terminal
            };
            constructor == "StrictIds"
                || constructor == "IndexedKeys"
                || aliases.contains(constructor)
                || names
                    .windows(2)
                    .any(|pair| pair == ["StrictIds", "new"] || pair == ["IndexedKeys", "new"])
                || path.qself.as_ref().is_some_and(|qself| {
                    matches!(qself.ty.as_ref(), syn::Type::Path(ty) if ty.path.segments.iter().any(|segment| segment.ident == "StrictIds" || segment.ident == "IndexedKeys"))
                })
        }
        _ => false,
    }
}

fn is_codec_path(path: &str) -> bool {
    let normalized = path.replace('\\', "/");
    let normalized = normalized.trim_start_matches("./");
    normalized.starts_with("query/shamir-query-types/src/wire/codec/")
        || normalized.starts_with("shamir-query-types/src/wire/codec/")
        || normalized.starts_with("src/wire/codec/")
        || normalized.starts_with("wire/codec/")
}

pub(in crate::wire::tests::wire_dictionary) fn adapter_lint_records(
    records: &[(&str, &str)],
) -> Result<(), String> {
    for (path, source) in records {
        if is_codec_path(path) || is_test_path(path) {
            continue;
        }
        let ast = syn::parse_file(source)
            .map_err(|error| format!("cannot parse adapter lint source {path}: {error}"))?;
        let mut visitor = AdapterUse {
            aliases: BTreeSet::new(),
            error: None,
            path,
        };
        visitor.visit_file(&ast);
        if let Some(error) = visitor.error {
            return Err(error);
        }
    }
    Ok(())
}

pub(in crate::wire::tests::wire_dictionary) fn adapter_lint_test_records(
    records: &[(&str, &str)],
) -> Result<(), String> {
    adapter_lint_records(records)
}

pub(in crate::wire::tests::wire_dictionary) fn adapter_lint_workspace() -> Result<(), String> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(3)
        .ok_or_else(|| "workspace root unavailable for adapter lint".to_string())?;
    let crates = root.join("crates");
    let mut files = Vec::new();
    collect_all_rs(&crates, &mut files)?;
    let mut records = Vec::new();
    for file in files {
        let relative = file
            .strip_prefix(&crates)
            .map_err(|error| format!("cannot relativize {}: {error}", file.display()))?
            .to_string_lossy()
            .replace('\\', "/");
        if is_test_path(&relative) {
            continue;
        }
        let source = std::fs::read_to_string(&file)
            .map_err(|error| format!("cannot read {}: {error}", file.display()))?;
        records.push((relative, source));
    }
    let refs = records
        .iter()
        .map(|(path, source)| (path.as_str(), source.as_str()))
        .collect::<Vec<_>>();
    adapter_lint_records(&refs)
}

fn collect_all_rs(directory: &Path, files: &mut Vec<PathBuf>) -> Result<(), String> {
    for entry in std::fs::read_dir(directory)
        .map_err(|error| format!("cannot read directory {}: {error}", directory.display()))?
    {
        let entry = entry.map_err(|error| error.to_string())?;
        let path = entry.path();
        if entry
            .file_type()
            .map_err(|error| format!("cannot stat {}: {error}", path.display()))?
            .is_dir()
        {
            collect_all_rs(&path, files)?;
        } else if path.extension().and_then(|extension| extension.to_str()) == Some("rs") {
            files.push(path);
        }
    }
    Ok(())
}
