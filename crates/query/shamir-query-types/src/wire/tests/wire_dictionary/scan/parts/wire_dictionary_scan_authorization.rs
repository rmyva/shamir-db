use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use syn::ext::IdentExt;
use syn::visit::Visit;
use syn::Item;

/// (module scope, helper target, pinned snapshot owner).
const REGISTERED_HELPER_TARGETS: &[(&str, &str, &str)] = &[
    ("wire::replicated::repl", "serde_bytes", "ReplRequest"),
    (
        "wire::replicated::event",
        "optional_bin",
        "ReplicatedRecordChange",
    ),
    (
        "wire::replicated::event",
        "serde_bytes",
        "ReplicatedRecordChange",
    ),
    (
        "wire::replicated::event",
        "actor_numeric",
        "ReplicatedEvent",
    ),
    (
        "wire::scalars::change_password_secrets",
        "serde_bytes",
        "ChangePasswordSecrets",
    ),
    (
        "ops::batch::ops::query_entry",
        "deserialize_strict_after",
        "QueryEntry",
    ),
    ("wire::db_message", "serde_bytes", "DbRequest"),
    (
        "security::auth::auth_key::view",
        "serde_bytes",
        "AuthKeyView",
    ),
    (
        "admin::types::repl::observe::audit",
        "serde_bytes",
        "AuditRecord",
    ),
    ("wire::db_message", "record_id_wire", "DbRequest"),
    ("wire::db_message", "deserialize_tx_isolation", "DbRequest"),
    ("wire::db_message", "scope_table_wire", "DbRequest"),
    ("read::clause::limit", "opt_record_id_base58", "Pagination"),
    (
        "read::clause::limit",
        "opt_record_id_base58",
        "PaginationInfo",
    ),
    ("read::clause::limit", "pagination_key", "Pagination"),
    (
        "read::clause::ddl",
        "crate::wire::record_id_string",
        "DdlOpStatus",
    ),
    (
        "read::clause::ddl",
        "crate::wire::record_id_string",
        "DdlOpKind",
    ),
    (
        "read::clause::ddl",
        "crate::wire::record_id_string",
        "DdlOpState",
    ),
    (
        "read::core::results::query_result",
        "id_as_base58_string",
        "QueryResult",
    ),
    (
        "read::core::results::query_result",
        "id_as_base58_string",
        "CorruptRecordRef",
    ),
    (
        "read::core::results::query_result",
        "crate::wire::record_id_string::option",
        "QueryResult",
    ),
    (
        "read::core::select",
        "deserialize_aggregate_input",
        "Select",
    ),
    (
        "read::core::select",
        "deserialize_aggregate_input",
        "SelectItem",
    ),
    (
        "read::filter::filter_value",
        "serde_bytes::serialize",
        "FilterValue",
    ),
    (
        "durability::durability_override",
        "nonzero_u64_wire",
        "DurabilityOverride",
    ),
    (
        "admin::types::changes_since_response::response",
        "super::u64_wire::deserialize",
        "ChangesSinceResponse",
    ),
    (
        "admin::types::changes_since_response::response",
        "super::u64_wire::deserialize_option",
        "ChangesSinceResponse",
    ),
    (
        "admin::types::changes_since_response::event",
        "super::u64_wire::deserialize",
        "ChangesSinceEvent",
    ),
    (
        "admin::types::changes_since_response::record_change",
        "bytes_as_bin",
        "ChangesSinceRecordChange",
    ),
    (
        "admin::types::changes_since_response::record_change",
        "bytes_as_bin",
        "ChangeOpKind",
    ),
    (
        "admin::types::changes_since_response::record_change",
        "opt_bytes_as_bin",
        "ChangesSinceRecordChange",
    ),
    (
        "admin::types::schema_migration::protocol::request",
        "crate::wire::record_id_string",
        "SchemaMigrationSubmission",
    ),
    (
        "admin::types::schema_migration::protocol::request",
        "crate::wire::record_id_string",
        "SchemaMigrationTarget",
    ),
    (
        "admin::types::schema_migration::protocol::request",
        "crate::wire::record_id_string",
        "SchemaMigrationPredecessor",
    ),
    (
        "admin::types::db::buffer_config",
        "deserialize_double_option",
        "BufferConfigDto",
    ),
    (
        "admin::types::db::buffer_config",
        "deserialize_double_option",
        "BufferConfigPatch",
    ),
    (
        "admin::types::db::buffer_config",
        "deserialize_double_option",
        "SetBufferConfigOp",
    ),
    (
        "admin::types::db::buffer_config",
        "deserialize_double_option",
        "GetBufferConfigOp",
    ),
    (
        "admin::types::db::buffer_config",
        "deserialize_double_option",
        "AlterBufferConfigOp",
    ),
    (
        "admin::types::ddl::index_ops",
        "deserialize_fts_tokenizer",
        "CreateIndexOp",
    ),
    (
        "admin::types::ddl::index_ops",
        "deserialize_vector_metric",
        "CreateIndexOp",
    ),
    (
        "admin::types::ddl::index_ops",
        "deserialize_vector_quantization",
        "CreateIndexOp",
    ),
    (
        "admin::types::ddl::index_ops",
        "crate::wire::record_id_string::option",
        "CreateIndexOp",
    ),
    (
        "admin::types::ddl::index_ops",
        "deserialize_fts_tokenizer",
        "DropIndexOp",
    ),
    (
        "admin::types::ddl::index_ops",
        "deserialize_vector_metric",
        "DropIndexOp",
    ),
    (
        "admin::types::ddl::index_ops",
        "deserialize_vector_quantization",
        "DropIndexOp",
    ),
    (
        "admin::types::ddl::index_ops",
        "crate::wire::record_id_string::option",
        "DropIndexOp",
    ),
    (
        "admin::types::ddl::index_ops",
        "deserialize_fts_tokenizer",
        "RenameIndexOp",
    ),
    (
        "admin::types::ddl::index_ops",
        "deserialize_vector_metric",
        "RenameIndexOp",
    ),
    (
        "admin::types::ddl::index_ops",
        "deserialize_vector_quantization",
        "RenameIndexOp",
    ),
    (
        "admin::types::ddl::index_ops",
        "crate::wire::record_id_string::option",
        "RenameIndexOp",
    ),
    (
        "ops::batch::req::batch_request",
        "deserialize_isolation",
        "BatchRequest",
    ),
    (
        "ops::batch::req::batch_request",
        "deserialize_durability",
        "BatchRequest",
    ),
    (
        "ops::batch::req::batch_request",
        "deserialize_index_visibility",
        "BatchRequest",
    ),
    (
        "ops::batch::req::batch_request",
        "reject_wire_name",
        "BatchRequest",
    ),
    (
        "ops::batch::req::batch_request",
        "deserialize_wire_id",
        "BatchRequest",
    ),
    (
        "ops::batch::req::batch_request",
        "deserialize_query_slots",
        "BatchRequest",
    ),
    (
        "ops::batch::req::batch_request",
        "deserialize_strict_return_only",
        "BatchRequest",
    ),
    (
        "ops::batch::req::batch_request",
        "reject_retired_wire_member",
        "BatchRequest",
    ),
    (
        "ops::batch::req::batch_request",
        "deserialize_scopes",
        "BatchRequest",
    ),
    ("ops::write::types", "serialize_write_dval", "UpdateOp"),
    ("ops::write::types", "deserialize_write_dval", "UpdateOp"),
    ("ops::write::types", "serialize_write_dval", "SetOp"),
    ("ops::write::types", "deserialize_write_dval", "SetOp"),
    (
        "ops::write::insert_conflict",
        "serialize_targets",
        "InsertConflict",
    ),
    (
        "ops::write::insert_conflict",
        "deserialize_targets",
        "InsertConflict",
    ),
    (
        "ops::write::types",
        "deserialize_returning_fields",
        "UpdateSelect",
    ),
    (
        "admin::types::db::schema_ops",
        "crate::ops::write::operand::serialize_literal_dvals",
        "FieldRuleWire",
    ),
    (
        "admin::types::db::schema_ops",
        "crate::ops::write::operand::deserialize_literal_dvals",
        "FieldRuleWire",
    ),
    (
        "admin::types::db::schema_ops",
        "crate::ops::write::operand::serialize_literal_dvals",
        "ConstraintsDto",
    ),
    (
        "admin::types::db::schema_ops",
        "crate::ops::write::operand::deserialize_literal_dvals",
        "ConstraintsDto",
    ),
    (
        "admin::types::schema_migration::protocol::apply",
        "crate::wire::scalars::checksum32",
        "SchemaMigrationApplyResult",
    ),
    (
        "admin::types::schema_migration::protocol::plan",
        "crate::wire::scalars::checksum32",
        "SchemaMigrationPlanResult",
    ),
    (
        "admin::types::schema_migration::protocol::plan",
        "reply_predecessor",
        "SchemaMigrationPlanResult",
    ),
    (
        "admin::types::schema_migration::protocol::status",
        "crate::wire::scalars::checksum32::option",
        "SchemaMigrationStatusResult",
    ),
    (
        "admin::types::schema_migration::protocol::status",
        "crate::wire::scalars::checksum32",
        "SchemaMigrationAppliedEntry",
    ),
    (
        "ops::batch::ops::for_each_op",
        "reject_nested_scopes_de",
        "ForEachOp",
    ),
    (
        "ops::batch::ops::for_each_op",
        "reject_nested_scopes_ser",
        "ForEachOp",
    ),
    // QueryResult.value: decode distinguishes absent from present nil.
    (
        "read::core::results::query_result",
        "nil_preserving_query_result_value",
        "QueryResult",
    ),
    // Private numeric mirrors: omitted versus explicit nil double options.
    (
        "read::receipts::base::schema_receipt",
        "deserialize_double_option",
        "SchemaMutationReceipt",
    ),
    (
        "read::receipts::base::schema_receipt",
        "deserialize_double_option",
        "DescribeTableReceipt",
    ),
    // LIST INDEXES target pinned to 3 on both directions.
    (
        "read::receipts::base::schema_receipt",
        "serialize_list_indexes_target",
        "ListIndexesReceipt",
    ),
    (
        "read::receipts::base::schema_receipt",
        "deserialize_list_indexes_target",
        "ListIndexesReceipt",
    ),
    // FK1 map-results freeze: numeric service-receipt DTOs use the shared
    // double-option deserializer over their private numeric mirrors.
    (
        "read::receipts::service::replication_catalogue",
        "crate::read::receipts::base::numeric_wire::deserialize_double_option",
        "SubscriptionCatalogueRow",
    ),
    (
        "read::receipts::service::replication_catalogue",
        "crate::read::receipts::base::numeric_wire::deserialize_double_option",
        "PublicationScope",
    ),
    (
        "read::receipts::service::list_directory",
        "crate::read::receipts::base::numeric_wire::deserialize_double_option",
        "UserDirectoryEntry",
    ),
    (
        "read::receipts::service::describe_function",
        "crate::read::receipts::base::numeric_wire::deserialize_double_option",
        "DescribeFunctionReceipt",
    ),
    (
        "read::receipts::service::buffer_config",
        "crate::read::receipts::base::numeric_wire::deserialize_double_option",
        "BufferConfigReceipt",
    ),
    (
        "read::receipts::service::access_tree",
        "crate::read::receipts::base::numeric_wire::deserialize_double_option",
        "AccessTreeNode",
    ),
    (
        "read::receipts::service::repo_receipt",
        "crate::read::receipts::base::numeric_wire::deserialize_double_option",
        "DescribeRepoReceipt",
    ),
    (
        "read::receipts::base::backup_receipt",
        "crate::read::receipts::base::numeric_wire::deserialize_double_option",
        "StatusBackupReceipt",
    ),
];

pub(in crate::wire::tests::wire_dictionary) fn snapshot_file() -> Result<PathBuf, String> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(3)
        .ok_or_else(|| "repository root unavailable".to_string())?;
    Ok(root.join("docs/guide-docs/client-server-protocol-spec/wire-dictionary.json"))
}

pub(in crate::wire::tests::wire_dictionary) fn snapshot_json(
) -> Result<&'static serde_json::Value, String> {
    static SNAPSHOT: OnceLock<Result<serde_json::Value, String>> = OnceLock::new();
    match SNAPSHOT.get_or_init(|| {
        let path = snapshot_file()?;
        let text = std::fs::read_to_string(&path)
            .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
        serde_json::from_str(&text)
            .map_err(|error| format!("cannot parse {}: {error}", path.display()))
    }) {
        Ok(value) => Ok(value),
        Err(error) => Err(error.clone()),
    }
}

fn registration_file(file: &Path) -> String {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    file.strip_prefix(&src)
        .or_else(|_| file.strip_prefix("src"))
        .unwrap_or(file)
        .to_string_lossy()
        .replace('\\', "/")
}
pub(in crate::wire::tests::wire_dictionary) fn registered_helper_target(
    file: &Path,
    module_scope: &str,
    target: &str,
) -> Result<bool, String> {
    let actual = registration_file(file);
    let json = snapshot_json()?;
    for (scope, helper, owner) in REGISTERED_HELPER_TARGETS {
        if *helper != target {
            continue;
        }
        let pin = json
            .get("types")
            .and_then(|types| types.get(owner))
            .and_then(|ty| ty.get("path"))
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| {
                format!(
                    "helper owner {owner} has no snapshot path pin; update the snapshot path pin"
                )
            })?;
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("src")
            .join(pin.strip_prefix("src/").unwrap_or(pin));
        let relative = path.strip_prefix(Path::new(env!("CARGO_MANIFEST_DIR")).join("src"))
            .map_err(|error| format!("helper owner {owner} pin {} is outside source root: {error}; update the snapshot path pin", path.display()))?;
        // The helper occurrence may sit inside a private inline module
        // of the same pinned file (e.g. `mod numeric` in
        // schema_receipt.rs); the owner is still the file-pinned type,
        // so a nested module scope under the pinned file's own module
        // path matches the same row.
        let pin_scope = file_module_path(&path).join("::");
        let inline_nested = module_scope
            .strip_prefix(*scope)
            .and_then(|rest| rest.strip_prefix("::"))
            .is_some();
        if pin_scope != *scope || (*scope != module_scope && !inline_nested) {
            continue;
        }
        if actual == relative.to_string_lossy().replace('\\', "/") {
            return Ok(true);
        }
    }
    Ok(false)
}
pub(in crate::wire::tests::wire_dictionary) fn file_module_path(file: &Path) -> Vec<String> {
    let n = registration_file(file);
    let mut m: Vec<String> = n
        .split('/')
        .filter(|p| *p != "src")
        .map(str::to_owned)
        .collect();
    if let Some(f) = m.pop() {
        let s = Path::new(&f)
            .file_stem()
            .and_then(|n| n.to_str())
            .unwrap_or("");
        if s != "mod" && s != "lib" && s != "main" {
            m.push(s.to_string());
        }
    }
    m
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
    let k = format!("\0wire-dict-inline-type:{name}");
    let l = PathBuf::from(format!("{}\n{module_scope}", file.display()));
    let v = defining.entry(k).or_default();
    if !v.contains(&l) {
        v.push(l);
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
                        .map(|s| s.ident.unraw().to_string())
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
            Item::Struct(i) => {
                for f in &i.fields {
                    out.visit_type(&f.ty)
                }
            }
            Item::Enum(i) => {
                for v in &i.variants {
                    for f in &v.fields {
                        out.visit_type(&f.ty)
                    }
                }
            }
            Item::Type(i) => out.visit_type(&i.ty),
            Item::Mod(i) => {
                if let Some((_, inner)) = &i.content {
                    collect_qualified_type_paths(inner, out)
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
    let mut c = QualifiedTypePathCollector::default();
    collect_qualified_type_paths(items, &mut c);
    for (n, p) in c.references {
        let k = format!("\0wire-dict-qualified-type-reference:{n}");
        let r = PathBuf::from(format!("{}\n{p}", file.display()));
        let v = defining.entry(k).or_default();
        if !v.contains(&r) {
            v.push(r);
        }
    }
}
pub(in crate::wire::tests::wire_dictionary::scan) fn check_inline_qualified_type_references(
    defining: &BTreeMap<String, Vec<PathBuf>>,
    errs: &mut Vec<String>,
) {
    for (k, refs) in defining {
        let Some(n) = k.strip_prefix("\0wire-dict-qualified-type-reference:") else {
            continue;
        };
        let Some(locs) = defining.get(&format!("\0wire-dict-inline-type:{n}")) else {
            continue;
        };
        for r in refs {
            let rt = r.to_string_lossy();
            let Some((rf, qp)) = rt.split_once('\n') else {
                continue;
            };
            for l in locs {
                let lt = l.to_string_lossy();
                let Some((df, ms)) = lt.split_once('\n') else {
                    continue;
                };
                let e=format!("{rf}: qualified type path `{qp}` resolves by base name `{n}` to an inline type defined in {df}, inline module {ms}; its source identity is not modeled");
                if !errs.contains(&e) {
                    errs.push(e);
                }
            }
        }
    }
}
