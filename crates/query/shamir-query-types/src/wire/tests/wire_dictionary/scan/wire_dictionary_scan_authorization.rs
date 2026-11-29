use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use syn::ext::IdentExt;
use syn::visit::Visit;
use syn::Item;

/// Exact registrations use source file, module scope, and target spelling.
#[rustfmt::skip]
const REGISTERED_HELPER_TARGETS: &[(&str, &str, &str)] = &[
    ("wire/repl.rs", "wire::repl", "serde_bytes"),
    ("wire/change_password_secrets.rs", "wire::change_password_secrets", "serde_bytes"),
    ("wire/db_message.rs", "wire::db_message", "serde_bytes"),
    ("wire/db_message.rs", "wire::db_message", "record_id_wire"),
    ("wire/db_message.rs", "wire::db_message", "deserialize_tx_isolation"),
    ("read/clause/limit.rs", "read::clause::limit", "opt_record_id_base58"),
    ("read/clause/ddl.rs", "read::clause::ddl", "crate::wire::record_id_string"),
    ("read/core/query_result.rs", "read::core::query_result", "id_as_base58_string"),
    ("read/core/query_result.rs", "read::core::query_result", "crate::wire::record_id_string::option"),
    ("read/core/select.rs", "read::core::select", "deserialize_aggregate_input"),
    ("read/filter/filter_enum.rs", "read::filter::filter_enum", "de_field_path"),
    ("read/filter/filter_value.rs", "read::filter::filter_value", "serde_bytes::serialize"),
    ("durability/durability_override.rs", "durability::durability_override", "nonzero_u64_wire"),
    ("admin/types/changes_since_response/response.rs", "admin::types::changes_since_response::response", "super::u64_wire::deserialize"),
    ("admin/types/changes_since_response/response.rs", "admin::types::changes_since_response::response", "super::u64_wire::deserialize_option"),
    ("admin/types/changes_since_response/event.rs", "admin::types::changes_since_response::event", "super::u64_wire::deserialize"),
    ("admin/types/changes_since_response/record_change.rs", "admin::types::changes_since_response::record_change", "bytes_as_bin"),
    ("admin/types/changes_since_response/record_change.rs", "admin::types::changes_since_response::record_change", "opt_bytes_as_bin"),
    ("admin/types/schema_migration/protocol/request.rs", "admin::types::schema_migration::protocol::request", "crate::wire::record_id_string"),
    ("admin/types/db/buffer_config.rs", "admin::types::db::buffer_config", "deserialize_double_option"),
    ("admin/types/ddl/index_ops.rs", "admin::types::ddl::index_ops", "deserialize_fts_tokenizer"),
    ("admin/types/ddl/index_ops.rs", "admin::types::ddl::index_ops", "deserialize_vector_metric"),
    ("admin/types/ddl/index_ops.rs", "admin::types::ddl::index_ops", "deserialize_vector_quantization"),
    ("admin/types/ddl/index_ops.rs", "admin::types::ddl::index_ops", "crate::wire::record_id_string::option"),
    ("ops/batch/req/batch_request.rs", "ops::batch::req::batch_request", "deserialize_isolation"),
    ("ops/batch/req/batch_request.rs", "ops::batch::req::batch_request", "deserialize_durability"),
    ("ops/batch/req/batch_request.rs", "ops::batch::req::batch_request", "deserialize_index_visibility"),
    ("ops/batch/req/batch_request.rs", "ops::batch::req::batch_request", "capped_string_map"),
    ("ops/batch/req/batch_request.rs", "ops::batch::req::batch_request", "capped_string_vec_opt"),
];

fn registration_file(file: &Path) -> String {
    let src_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let relative = file
        .strip_prefix(&src_root)
        .ok()
        .map(Path::to_path_buf)
        .or_else(|| file.strip_prefix("src").ok().map(Path::to_path_buf));
    relative
        .unwrap_or_else(|| file.to_path_buf())
        .to_string_lossy()
        .replace('\\', "/")
}

pub(super) fn registered_helper_target(file: &Path, module_scope: &str, target: &str) -> bool {
    let file = registration_file(file);
    REGISTERED_HELPER_TARGETS.iter().any(
        |(registered_file, registered_scope, registered_target)| {
            *registered_file == file
                && *registered_scope == module_scope
                && *registered_target == target
        },
    )
}

pub(super) fn file_module_path(file: &Path) -> Vec<String> {
    let normalized = registration_file(file);
    let mut modules: Vec<String> = normalized
        .split('/')
        .filter(|part| *part != "src")
        .map(str::to_owned)
        .collect();
    if let Some(file_name) = modules.pop() {
        let stem = Path::new(&file_name)
            .file_stem()
            .and_then(|name| name.to_str())
            .unwrap_or("");
        if stem != "mod" && stem != "lib" && stem != "main" {
            modules.push(stem.to_string());
        }
    }
    modules
}
pub(super) fn record_inline_type(
    name: &str,
    module_scope: &str,
    in_inline_module: bool,
    file: &Path,
    defining: &mut BTreeMap<String, Vec<PathBuf>>,
) {
    if !in_inline_module {
        return;
    }
    let key = format!("\0wire-dict-inline-type:{name}");
    let location = PathBuf::from(format!("{}\n{module_scope}", file.display()));
    let locations = defining.entry(key).or_default();
    if !locations.contains(&location) {
        locations.push(location);
    }
}

#[derive(Default)]
struct QualifiedTypePathCollector {
    references: Vec<(String, String)>,
}

impl<'ast> Visit<'ast> for QualifiedTypePathCollector {
    fn visit_type_path(&mut self, ty: &'ast syn::TypePath) {
        if ty.qself.is_none() && ty.path.segments.len() > 1 {
            if let Some(last) = ty.path.segments.last() {
                let name = last.ident.unraw().to_string();
                let mut path = if ty.path.leading_colon.is_some() {
                    "::".to_string()
                } else {
                    String::new()
                };
                path.push_str(
                    &ty.path
                        .segments
                        .iter()
                        .map(|segment| segment.ident.unraw().to_string())
                        .collect::<Vec<_>>()
                        .join("::"),
                );
                self.references.push((name, path));
            }
        }
        syn::visit::visit_type_path(self, ty);
    }
}

fn collect_qualified_type_paths(items: &[Item], out: &mut QualifiedTypePathCollector) {
    for item in items {
        match item {
            Item::Struct(item) => {
                for field in &item.fields {
                    out.visit_type(&field.ty);
                }
            }
            Item::Enum(item) => {
                for variant in &item.variants {
                    for field in &variant.fields {
                        out.visit_type(&field.ty);
                    }
                }
            }
            Item::Type(item) => out.visit_type(&item.ty),
            Item::Mod(item) => {
                if let Some((_, inner)) = &item.content {
                    collect_qualified_type_paths(inner, out);
                }
            }
            _ => {}
        }
    }
}

pub(super) fn record_qualified_type_references(
    items: &[Item],
    file: &Path,
    defining: &mut BTreeMap<String, Vec<PathBuf>>,
) {
    let mut collector = QualifiedTypePathCollector::default();
    collect_qualified_type_paths(items, &mut collector);
    for (name, qualified_path) in collector.references {
        let key = format!("\0wire-dict-qualified-type-reference:{name}");
        let reference = PathBuf::from(format!("{}\n{qualified_path}", file.display()));
        let references = defining.entry(key).or_default();
        if !references.contains(&reference) {
            references.push(reference);
        }
    }
}

/// Compare recorded qualified references and inline definitions after a full
/// source walk, conservatively refusing every same-name match.
pub(super) fn check_inline_qualified_type_references(
    defining: &BTreeMap<String, Vec<PathBuf>>,
    errs: &mut Vec<String>,
) {
    for (key, references) in defining {
        let Some(name) = key.strip_prefix("\0wire-dict-qualified-type-reference:") else {
            continue;
        };
        let Some(locations) = defining.get(&format!("\0wire-dict-inline-type:{name}")) else {
            continue;
        };
        for reference in references {
            let reference_text = reference.to_string_lossy();
            let Some((reference_file, qualified_path)) = reference_text.split_once('\n') else {
                continue;
            };
            for location in locations {
                let location_text = location.to_string_lossy();
                let Some((definition_file, module_scope)) = location_text.split_once('\n') else {
                    continue;
                };
                let error = format!(
                    "{reference_file}: qualified type path `{qualified_path}` resolves by base name `{name}` to an inline type defined in {definition_file}, inline module {module_scope}; its source identity is not modeled"
                );
                if !errs.contains(&error) {
                    errs.push(error);
                }
            }
        }
    }
}
