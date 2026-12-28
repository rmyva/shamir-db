//! Pins schema-migration canonical bytes and checksums to the shared
//! cross-client vector file; every case is rebuilt from the typed DDL
//! builders only. Drift is rejected three ways: the operation variant
//! sequence, every structured language-neutral arg (exact DTO field values,
//! including exact source bytes), and the pinned bytes plus checksum.

use crate::ddl;
use crate::wire::schema_migration::{SchemaMigration, SchemaMigrationSet};
use shamir_query_types::admin::types::schema_migration::{
    canonical_body_checksum_with, MigrationDictionaries, PinnedFieldDictionary,
    SchemaMigrationBody, SchemaMigrationFunctionDependencies, SchemaMigrationOp,
};
use shamir_query_types::admin::types::{FieldRuleDto, NumDto};
use shamir_query_types::admin::Retention;
use shamir_query_types::batch::BatchOp;
use shamir_query_types::read::{FieldId, IdPath};
use shamir_query_types::WriteOp;

const FIXTURE: &str =
    include_str!("../../../../tests/fixtures/schema_migration_canonical_vectors.json");

fn fixture_cases() -> Vec<serde_json::Value> {
    let value: serde_json::Value = serde_json::from_str(FIXTURE).unwrap();
    value["cases"].as_array().unwrap().clone()
}

/// The vector file names no language: its pinned bytes are those of an
/// operation without `lang`, which the builders no longer produce.
fn without_lang(mut operation: BatchOp) -> BatchOp {
    match &mut operation {
        BatchOp::CreateFunction(op) => op.lang = None,
        BatchOp::CheckFunction(op) => op.check_function.lang = None,
        BatchOp::CreateValidator(op) => op.lang = None,
        other => panic!("no source language in {other:?}"),
    }
    operation
}

fn string_field(case: &serde_json::Value, key: &str) -> String {
    case[key].as_str().unwrap().to_owned()
}

/// Hash-based deterministic field dictionary for schema-rule lowering.
fn ddl_fid(name: &str) -> shamir_query_types::read::FieldId {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in name.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    shamir_query_types::read::FieldId::new(hash).expect("FNV-1a hash must be nonzero")
}

struct DdlDict;

impl crate::dict::FieldResolver for DdlDict {
    fn field(
        &self,
        name: &str,
    ) -> Result<shamir_query_types::read::FieldId, crate::dict::DictError> {
        Ok(ddl_fid(name))
    }
}

fn scope() -> std::rc::Rc<dyn crate::dict::FieldResolver> {
    std::rc::Rc::new(DdlDict)
}

/// Pinned per-repo reverse dictionary: the FNV ids the builders lowered
/// resolve back to their semantic spellings, so the checksums computed over
/// the numeric DTOs equal the pinned named-path fixtures (FK1 §11).
fn pinned_dictionaries() -> MigrationDictionaries {
    let mut dictionaries = MigrationDictionaries::new();
    dictionaries.pin(
        "main",
        PinnedFieldDictionary::from_pairs([(ddl_fid("a"), "a")]).unwrap(),
    );
    dictionaries
}

/// Rebuild the typed bodies of one fixture case from the DDL builders.
fn bodies_for_case(case: &serde_json::Value) -> Vec<SchemaMigrationBody> {
    match string_field(case, "name").as_str() {
        "all-nineteen-operation-kinds" => vec![all_nineteen_kinds(case)],
        "function-dependency-ordering-is-canonical" => vec![dependency_ordering(case)],
        "optional-fields-change-canonical-bytes" => vec![optional_fields(case)],
        "operation-order-and-ordinal-pin-set" => operation_order_set(),
        other => panic!("fixture case has no typed reconstruction: {other}"),
    }
}

fn metadata_matches(body: &SchemaMigrationBody, migration: &serde_json::Value) {
    assert_eq!(body.metadata.id, migration["id"].as_str().unwrap());
    assert_eq!(
        body.metadata.ordinal,
        migration["ordinal"].as_u64().unwrap()
    );
    assert_eq!(
        body.metadata.display_name,
        migration["display_name"].as_str().unwrap()
    );
    let described: Vec<&str> = migration["operations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|op| op["variant"].as_str().unwrap())
        .collect();
    let built: Vec<&str> = body.operations.iter().map(variant_name).collect();
    assert_eq!(
        built, described,
        "fixture operation descriptions drifted from the typed reconstruction"
    );
}

fn variant_name(operation: &SchemaMigrationOp) -> &'static str {
    match operation {
        SchemaMigrationOp::CreateTable(_) => "create_table",
        SchemaMigrationOp::DropTable(_) => "drop_table",
        SchemaMigrationOp::RenameTable(_) => "rename_table",
        SchemaMigrationOp::CreateIndex(_) => "create_index",
        SchemaMigrationOp::DropIndex(_) => "drop_index",
        SchemaMigrationOp::RenameIndex(_) => "rename_index",
        SchemaMigrationOp::SetTableSchema(_) => "set_table_schema",
        SchemaMigrationOp::AddSchemaRule(_) => "add_schema_rule",
        SchemaMigrationOp::RemoveSchemaRule(_) => "remove_schema_rule",
        SchemaMigrationOp::CreateFunction(_) => "create_function",
        SchemaMigrationOp::DropFunction(_) => "drop_function",
        SchemaMigrationOp::RenameFunction(_) => "rename_function",
        SchemaMigrationOp::CheckFunction(_) => "check_function",
        SchemaMigrationOp::AlterFunction(_) => "alter_function",
        SchemaMigrationOp::CreateValidator(_) => "create_validator",
        SchemaMigrationOp::DropValidator(_) => "drop_validator",
        SchemaMigrationOp::RenameValidator(_) => "rename_validator",
        SchemaMigrationOp::BindValidator(_) => "bind_validator",
        SchemaMigrationOp::UnbindValidator(_) => "unbind_validator",
    }
}

fn fixture_str<'a>(expected: &'a serde_json::Value, key: &str) -> &'a str {
    expected
        .as_str()
        .unwrap_or_else(|| panic!("fixture arg {key} must be a string"))
}

fn assert_str(actual: &str, expected: &serde_json::Value, key: &str) {
    assert_eq!(
        actual,
        fixture_str(expected, key),
        "fixture arg {key} drifted from the built operation"
    );
}

fn assert_option_str(actual: Option<&str>, expected: &serde_json::Value, key: &str) {
    let expected = if expected.is_null() {
        None
    } else {
        Some(fixture_str(expected, key))
    };
    assert_eq!(
        actual, expected,
        "fixture arg {key} drifted from the built operation"
    );
}

fn assert_bool(actual: bool, expected: &serde_json::Value, key: &str) {
    let expected = expected
        .as_bool()
        .unwrap_or_else(|| panic!("fixture arg {key} must be a bool"));
    assert_eq!(
        actual, expected,
        "fixture arg {key} drifted from the built operation"
    );
}

fn assert_option_u64(actual: Option<u64>, expected: &serde_json::Value, key: &str) {
    let expected = if expected.is_null() {
        None
    } else {
        Some(
            expected
                .as_u64()
                .unwrap_or_else(|| panic!("fixture arg {key} must be a u64")),
        )
    };
    assert_eq!(
        actual, expected,
        "fixture arg {key} drifted from the built operation"
    );
}

fn fixture_path(expected: &serde_json::Value, key: &str) -> Vec<FieldId> {
    expected
        .as_array()
        .unwrap_or_else(|| panic!("fixture arg {key} must be an array of field names"))
        .iter()
        .map(|segment| ddl_fid(fixture_str(segment, key)))
        .collect()
}

fn assert_path(actual: &IdPath, expected: &serde_json::Value, key: &str) {
    assert_eq!(
        actual.segments(),
        fixture_path(expected, key).as_slice(),
        "fixture arg {key} drifted from the built operation"
    );
}

fn assert_paths(actual: &[IdPath], expected: &serde_json::Value, key: &str) {
    let expected: Vec<Vec<FieldId>> = expected
        .as_array()
        .unwrap_or_else(|| panic!("fixture arg {key} must be an array of paths"))
        .iter()
        .map(|path| fixture_path(path, key))
        .collect();
    let actual: Vec<Vec<FieldId>> = actual.iter().map(|path| path.segments().to_vec()).collect();
    assert_eq!(
        actual, expected,
        "fixture arg {key} drifted from the built operation"
    );
}

fn assert_retention_field(actual: Option<u64>, expected: Option<&serde_json::Value>, label: &str) {
    let expected = match expected {
        None => None,
        Some(value) if value.is_null() => None,
        Some(value) => Some(
            value
                .as_u64()
                .unwrap_or_else(|| panic!("fixture arg {label} must be a u64")),
        ),
    };
    assert_eq!(
        actual, expected,
        "fixture arg {label} drifted from the built operation"
    );
}

fn assert_retention(actual: Option<&Retention>, expected: &serde_json::Value, key: &str) {
    let actual = actual
        .unwrap_or_else(|| panic!("fixture arg {key} is present but the built operation has none"));
    let expected = expected
        .as_object()
        .unwrap_or_else(|| panic!("fixture arg {key} must be an object"));
    for field in expected.keys() {
        assert!(
            matches!(field.as_str(), "max_age_secs" | "max_count" | "min_count"),
            "fixture arg {key} has unknown retention field {field}"
        );
    }
    assert_retention_field(
        actual.max_age_secs,
        expected.get("max_age_secs"),
        &format!("{key}.max_age_secs"),
    );
    assert_retention_field(
        actual.max_count,
        expected.get("max_count"),
        &format!("{key}.max_count"),
    );
    assert_retention_field(
        actual.min_count,
        expected.get("min_count"),
        &format!("{key}.min_count"),
    );
}

/// Rule bounds compare by IEEE bits so negative zero stays distinct.
fn assert_rule_bound(rule: &FieldRuleDto, bound: &str, expected: &serde_json::Value, key: &str) {
    let actual = match bound {
        "min" => rule.constraints.min.as_ref(),
        "max" => rule.constraints.max.as_ref(),
        _ => unreachable!("rule bound must be min or max"),
    }
    .unwrap_or_else(|| panic!("rule constraint {bound} is missing from the built operation"));
    let actual = match actual {
        NumDto::F64(value) => value.to_bits(),
        NumDto::Int(value) => (*value as f64).to_bits(),
    };
    let expected = expected
        .as_f64()
        .unwrap_or_else(|| panic!("fixture rule constraint {bound} must be an f64"));
    assert_eq!(
        actual,
        expected.to_bits(),
        "fixture arg {key}: rule constraint {bound} drifted (bit-exact comparison, including negative zero)"
    );
}

fn fixture_write_ops(expected: &serde_json::Value, key: &str) -> Vec<WriteOp> {
    expected
        .as_array()
        .unwrap_or_else(|| panic!("fixture arg {key} must be an array of write operations"))
        .iter()
        .map(|value| match fixture_str(value, key) {
            "insert" => WriteOp::Insert,
            "update" => WriteOp::Update,
            "upsert" => WriteOp::Upsert,
            "delete" => WriteOp::Delete,
            other => panic!("fixture arg {key} has unknown write operation {other}"),
        })
        .collect()
}

/// Every structured arg must equal the built DTO field. Numeric DTOs refuse
/// named serde outside the numeric wire codec, so fixture args compare against
/// typed model fields directly rather than a named serde payload.
fn assert_args_match(operation: &SchemaMigrationOp, args: &serde_json::Value) {
    let Some(args) = args.as_object() else {
        panic!("operation args must be a JSON object");
    };
    for (key, expected) in args {
        match operation {
            SchemaMigrationOp::CreateTable(op) => match key.as_str() {
                "create_table" => assert_str(&op.create_table, expected, key),
                "repo" => assert_str(&op.repo, expected, key),
                "if_not_exists" => assert_bool(op.if_not_exists, expected, key),
                "retention" => assert_retention(op.retention.as_ref(), expected, key),
                _ => panic!("fixture arg {key} is not mapped for create_table"),
            },
            SchemaMigrationOp::DropTable(op) => match key.as_str() {
                "drop_table" => assert_str(&op.drop_table, expected, key),
                "repo" => assert_str(&op.repo, expected, key),
                "if_exists" => assert_bool(op.if_exists, expected, key),
                "cascade" => assert_bool(op.cascade, expected, key),
                _ => panic!("fixture arg {key} is not mapped for drop_table"),
            },
            SchemaMigrationOp::RenameTable(op) => match key.as_str() {
                "rename_table" => assert_str(&op.rename_table, expected, key),
                "to" => assert_str(&op.to, expected, key),
                "repo" => assert_str(&op.repo, expected, key),
                _ => panic!("fixture arg {key} is not mapped for rename_table"),
            },
            SchemaMigrationOp::CreateIndex(op) => match key.as_str() {
                "create_index" => assert_str(&op.create_index, expected, key),
                "table" => assert_str(&op.table, expected, key),
                "fields" => assert_paths(&op.fields, expected, key),
                "unique" => assert_bool(op.unique, expected, key),
                "sorted" => assert_bool(op.sorted, expected, key),
                "repo" => assert_str(&op.repo, expected, key),
                "index_type" => assert_option_str(op.index_type.as_deref(), expected, key),
                "fts_tokenizer" => assert_option_str(op.fts_tokenizer.as_deref(), expected, key),
                "fts_language" => assert_option_str(op.fts_language.as_deref(), expected, key),
                "functional_op" => assert_option_str(op.functional_op.as_deref(), expected, key),
                "vector_dim" => assert_option_u64(op.vector_dim.map(u64::from), expected, key),
                "vector_metric" => assert_option_str(op.vector_metric.as_deref(), expected, key),
                "vector_quantization" => {
                    assert_option_str(op.vector_quantization.as_deref(), expected, key)
                }
                "include" => assert_paths(&op.include, expected, key),
                "if_not_exists" => assert_bool(op.if_not_exists, expected, key),
                _ => panic!("fixture arg {key} is not mapped for create_index"),
            },
            SchemaMigrationOp::DropIndex(op) => match key.as_str() {
                "drop_index" => assert_str(&op.drop_index, expected, key),
                "table" => assert_str(&op.table, expected, key),
                "repo" => assert_str(&op.repo, expected, key),
                "if_exists" => assert_bool(op.if_exists, expected, key),
                _ => panic!("fixture arg {key} is not mapped for drop_index"),
            },
            SchemaMigrationOp::RenameIndex(op) => match key.as_str() {
                "rename_index" => assert_str(&op.rename_index, expected, key),
                "to" => assert_str(&op.to, expected, key),
                "table" => assert_str(&op.table, expected, key),
                "repo" => assert_str(&op.repo, expected, key),
                "if_exists" => assert_bool(op.if_exists, expected, key),
                _ => panic!("fixture arg {key} is not mapped for rename_index"),
            },
            SchemaMigrationOp::SetTableSchema(op) => match key.as_str() {
                "set_table_schema" => assert_str(&op.set_table_schema, expected, key),
                "repo" => assert_str(&op.repo, expected, key),
                "expected_version" => assert_option_u64(op.expected_version, expected, key),
                _ => panic!("fixture arg {key} is not mapped for set_table_schema"),
            },
            SchemaMigrationOp::AddSchemaRule(op) => match key.as_str() {
                "add_schema_rule" => assert_str(&op.add_schema_rule, expected, key),
                "repo" => assert_str(&op.repo, expected, key),
                "rule_path" => assert_path(&op.rule.path, expected, key),
                "rule_type" => assert_str(&op.rule.r#type, expected, key),
                "rule_min" => assert_rule_bound(&op.rule, "min", expected, key),
                "rule_max" => assert_rule_bound(&op.rule, "max", expected, key),
                _ => panic!("fixture arg {key} is not mapped for add_schema_rule"),
            },
            SchemaMigrationOp::RemoveSchemaRule(op) => match key.as_str() {
                "remove_schema_rule" => assert_str(&op.remove_schema_rule, expected, key),
                "repo" => assert_str(&op.repo, expected, key),
                "path" => assert_path(&op.path, expected, key),
                _ => panic!("fixture arg {key} is not mapped for remove_schema_rule"),
            },
            SchemaMigrationOp::CreateFunction(op) => match key.as_str() {
                "create_function" => assert_str(&op.create_function, expected, key),
                "source" => assert_option_str(op.source.as_deref(), expected, key),
                "wasm" => assert_option_str(op.wasm.as_deref(), expected, key),
                "replace" => assert_bool(op.replace, expected, key),
                "visibility" => assert_option_str(op.visibility.as_deref(), expected, key),
                "security" => assert_option_str(op.security.as_deref(), expected, key),
                "lang" => assert_option_str(op.lang.as_deref(), expected, key),
                "optimize" => assert_option_str(op.optimize.as_deref(), expected, key),
                _ => panic!("fixture arg {key} is not mapped for create_function"),
            },
            SchemaMigrationOp::DropFunction(op) => match key.as_str() {
                "drop_function" => assert_str(&op.drop_function, expected, key),
                "if_exists" => assert_bool(op.if_exists, expected, key),
                _ => panic!("fixture arg {key} is not mapped for drop_function"),
            },
            SchemaMigrationOp::RenameFunction(op) => match key.as_str() {
                "rename_function" => assert_str(&op.rename_function, expected, key),
                "to" => assert_str(&op.to, expected, key),
                _ => panic!("fixture arg {key} is not mapped for rename_function"),
            },
            SchemaMigrationOp::CheckFunction(op) => match key.as_str() {
                "check_source" => {
                    assert_option_str(op.check_function.source.as_deref(), expected, key)
                }
                _ => panic!("fixture arg {key} is not mapped for check_function"),
            },
            SchemaMigrationOp::AlterFunction(op) => match key.as_str() {
                "alter_function" => assert_str(&op.alter_function, expected, key),
                "optimize" => assert_str(&op.optimize, expected, key),
                _ => panic!("fixture arg {key} is not mapped for alter_function"),
            },
            SchemaMigrationOp::CreateValidator(op) => match key.as_str() {
                "create_validator" => assert_str(&op.create_validator, expected, key),
                "source" => assert_option_str(op.source.as_deref(), expected, key),
                "wasm" => assert_option_str(op.wasm.as_deref(), expected, key),
                "replace" => assert_bool(op.replace, expected, key),
                _ => panic!("fixture arg {key} is not mapped for create_validator"),
            },
            SchemaMigrationOp::DropValidator(op) => match key.as_str() {
                "drop_validator" => assert_str(&op.drop_validator, expected, key),
                "if_exists" => assert_bool(op.if_exists, expected, key),
                _ => panic!("fixture arg {key} is not mapped for drop_validator"),
            },
            SchemaMigrationOp::RenameValidator(op) => match key.as_str() {
                "rename_validator" => assert_str(&op.rename_validator, expected, key),
                "to" => assert_str(&op.to, expected, key),
                _ => panic!("fixture arg {key} is not mapped for rename_validator"),
            },
            SchemaMigrationOp::BindValidator(op) => match key.as_str() {
                "bind_validator" => assert_str(&op.bind_validator, expected, key),
                "db" => assert_str(&op.db, expected, key),
                "repo" => assert_str(&op.repo, expected, key),
                "table" => assert_str(&op.table, expected, key),
                "ops" => assert_eq!(
                    op.ops,
                    fixture_write_ops(expected, key),
                    "fixture arg {key} drifted from the built operation"
                ),
                "priority" => {
                    let expected = expected
                        .as_u64()
                        .and_then(|value| u16::try_from(value).ok())
                        .unwrap_or_else(|| panic!("fixture arg {key} must be a u16"));
                    assert_eq!(
                        op.priority, expected,
                        "fixture arg {key} drifted from the built operation"
                    );
                }
                _ => panic!("fixture arg {key} is not mapped for bind_validator"),
            },
            SchemaMigrationOp::UnbindValidator(op) => match key.as_str() {
                "unbind_validator" => assert_str(&op.unbind_validator, expected, key),
                "db" => assert_str(&op.db, expected, key),
                "repo" => assert_str(&op.repo, expected, key),
                "table" => assert_str(&op.table, expected, key),
                _ => panic!("fixture arg {key} is not mapped for unbind_validator"),
            },
        }
    }
}

/// Function dependency rows and their name lists are pinned too; the
/// canonical encoding sorts them, so comparison is order-insensitive.
fn dependencies_match(body: &SchemaMigrationBody, migration: &serde_json::Value) {
    let described = migration["function_dependencies"]
        .as_array()
        .expect("fixture migration must describe its function dependencies");
    assert_eq!(
        body.function_dependencies.len(),
        described.len(),
        "fixture function dependency rows drifted from the typed reconstruction"
    );
    for (dependency, expected) in body.function_dependencies.iter().zip(described) {
        assert_eq!(
            dependency.function,
            expected["function"].as_str().unwrap(),
            "fixture dependency function name drifted"
        );
        assert!(
            expected
                .get("description")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|text| !text.is_empty()),
            "fixture dependency row for {} must describe its planning role",
            dependency.function
        );
        let mut built = dependency.depends_on.clone();
        built.sort();
        let mut expected_names: Vec<String> = expected["depends_on"]
            .as_array()
            .unwrap()
            .iter()
            .map(|name| name.as_str().unwrap().to_owned())
            .collect();
        expected_names.sort();
        assert_eq!(
            built, expected_names,
            "fixture dependency names drifted for {}",
            dependency.function
        );
    }
}

fn assert_migration_matches(case: &serde_json::Value, set: &SchemaMigrationSet) {
    let migrations = case["migrations"].as_array().unwrap();
    assert_eq!(
        set.bodies().len(),
        migrations.len(),
        "case {} did not pin every migration it describes",
        string_field(case, "name")
    );
    let dictionaries = pinned_dictionaries();
    let bytes = set.canonical_bytes(&dictionaries);
    let checksums = set.checksums(&dictionaries);
    for (index, migration) in migrations.iter().enumerate() {
        let body = &set.bodies()[index];
        metadata_matches(body, migration);
        dependencies_match(body, migration);
        let described_ops = migration["operations"].as_array().unwrap();
        for (operation, described) in body.operations.iter().zip(described_ops) {
            let args = described.get("args").unwrap_or_else(|| {
                panic!(
                    "operation {} of case {} carries no structured args",
                    described["variant"].as_str().unwrap(),
                    string_field(case, "name")
                )
            });
            assert_args_match(operation, args);
        }
        // FK1 §11: every DDL field path resolves through the pinned
        // dictionary, so the pinned bytes and checksum (generated over the
        // historical named paths) must be reproduced EXACTLY — this proves
        // the semantic checksum is spelling-stable.
        assert_eq!(
            hex(&bytes.as_ref().unwrap()[index]),
            migration["expected_canonical_bytes_hex"].as_str().unwrap(),
            "canonical bytes drifted for case {}",
            string_field(case, "name")
        );
        assert_eq!(
            hex(&checksums.as_ref().unwrap()[index]),
            migration["expected_checksum_hex"].as_str().unwrap(),
            "checksum drifted for case {}",
            string_field(case, "name")
        );
    }
}

fn all_nineteen_kinds(case: &serde_json::Value) -> SchemaMigrationBody {
    let operations = vec![
        ddl::create_table("t").build(),
        ddl::drop_table("t")
            .hmac("tag")
            .if_exists()
            .build()
            .unwrap(),
        ddl::rename_table("t", "u").build(),
        ddl::create_index("ix", "t")
            .fts(
                scope().as_ref(),
                vec!["a".to_owned()],
                ddl::Tokenizer::Whitespace,
            )
            .unwrap(),
        ddl::drop_index("ix", "t")
            .hmac("tag")
            .if_exists()
            .build()
            .unwrap(),
        ddl::rename_index("t", "ix", "iy").build(),
        ddl::set_table_schema("t").build(),
        ddl::add_schema_rule("t")
            .rule(ddl::field(["a"]).f64_type().min_f64(1.0).max_f64(-0.0))
            .build(scope().as_ref())
            .unwrap(),
        ddl::remove_schema_rule("t", ["a"])
            .build(scope().as_ref())
            .unwrap(),
        without_lang(
            ddl::create_function("f")
                .source("shamir", "fn f() {}")
                .build()
                .unwrap(),
        ),
        ddl::drop_function("f")
            .hmac("tag")
            .if_exists()
            .build()
            .unwrap(),
        ddl::rename_function("f", "g"),
        without_lang(
            ddl::check_function()
                .source("shamir", "fn f() {}")
                .build()
                .unwrap(),
        ),
        ddl::alter_function("f", "never"),
        without_lang(
            ddl::create_validator("v")
                .source("shamir", "fn validate() {}")
                .build()
                .unwrap(),
        ),
        ddl::drop_validator("v")
            .hmac("tag")
            .if_exists()
            .build()
            .unwrap(),
        ddl::rename_validator("v", "w"),
        ddl::bind_validator("v", "t")
            .db("db")
            .ops([ddl::WriteOp::Insert, ddl::WriteOp::Update])
            .build(),
        ddl::unbind_validator("v", "t").db("db").build(),
    ];
    build_single(case, Vec::new(), operations)
}

fn dependency_ordering(case: &serde_json::Value) -> SchemaMigrationBody {
    let dependencies = vec![
        SchemaMigrationFunctionDependencies {
            function: "zeta_fn".to_owned(),
            depends_on: vec!["b_dep".to_owned(), "a_dep".to_owned()],
        },
        SchemaMigrationFunctionDependencies {
            function: "alpha_fn".to_owned(),
            depends_on: vec!["solo".to_owned()],
        },
    ];
    let operations = vec![
        without_lang(
            ddl::create_function("zeta_fn")
                .source("shamir", "fn zeta_fn() {}")
                .build()
                .unwrap(),
        ),
        without_lang(
            ddl::create_validator("alpha_v")
                .source("shamir", "fn alpha_v() {}")
                .build()
                .unwrap(),
        ),
    ];
    build_single(case, dependencies, operations)
}

fn optional_fields(case: &serde_json::Value) -> SchemaMigrationBody {
    let operations = vec![
        ddl::create_table("opts_t")
            .if_not_exists()
            .retention(Retention {
                max_age_secs: Some(3600),
                max_count: None,
                min_count: Some(10),
            })
            .build(),
        without_lang(
            ddl::create_function("opts_f")
                .source("shamir", "fn opts_f() {}")
                .replace()
                .visibility("public")
                .optimize("now")
                .hmac("tag")
                .build()
                .unwrap(),
        ),
        ddl::set_table_schema("opts_t").expected_version(7).build(),
        ddl::bind_validator("opts_v", "opts_t")
            .db("db")
            .ops([ddl::WriteOp::Delete, ddl::WriteOp::Upsert])
            .priority(2000)
            .build(),
        ddl::drop_table("opts_t").hmac("tag").build().unwrap(),
    ];
    build_single(case, Vec::new(), operations)
}

fn operation_order_set() -> Vec<SchemaMigrationBody> {
    let first = SchemaMigration::new("order-a", 1, "order first")
        .op(ddl::rename_table("oa", "ob").build())
        .unwrap()
        .op(ddl::rename_function("oa_f", "oa_g"))
        .unwrap()
        .op(ddl::unbind_validator("oa_v", "oa_t").db("db").build())
        .unwrap()
        .build()
        .unwrap();
    let second = SchemaMigration::new("order-b", 2, "order second")
        .op(ddl::unbind_validator("ob_v", "ob_t").db("db").build())
        .unwrap()
        .op(ddl::rename_function("ob_f", "ob_g"))
        .unwrap()
        .op(ddl::rename_table("ob", "oc").build())
        .unwrap()
        .build()
        .unwrap();
    vec![first, second]
}

fn build_single(
    case: &serde_json::Value,
    dependencies: Vec<SchemaMigrationFunctionDependencies>,
    operations: Vec<BatchOp>,
) -> SchemaMigrationBody {
    let migration = &case["migrations"][0];
    let mut builder = SchemaMigration::new(
        migration["id"].as_str().unwrap(),
        migration["ordinal"].as_u64().unwrap(),
        migration["display_name"].as_str().unwrap(),
    )
    .dependencies(dependencies);
    for operation in operations {
        builder = builder.op(operation).unwrap();
    }
    builder.build().unwrap()
}

#[test]
fn rust_migration_body_canonical_vectors_match_file() {
    let cases = fixture_cases();
    assert_eq!(cases.len(), 4, "the shared vector file holds four cases");
    for case in &cases {
        let set = SchemaMigrationSet::new(bodies_for_case(case)).unwrap();
        assert_migration_matches(case, &set);
    }
    // Order-isolation control: identical metadata and identical operations
    // with two adjacent operations swapped must produce different checksums,
    // proving the pinned set case distinguishes order and not just identity.
    order_swap_control();
}

/// Identical metadata, identical operation set, two authored orders.
fn order_swap_control() {
    let build = |validator_first: bool| -> SchemaMigrationBody {
        let builder = SchemaMigration::new("order-swap", 1, "same metadata");
        let builder = if validator_first {
            builder.op(ddl::rename_validator("sw_v", "sw_w")).unwrap()
        } else {
            builder
                .op(ddl::rename_table("sw_t", "sw_u").build())
                .unwrap()
        };
        let builder = if validator_first {
            builder
                .op(ddl::rename_table("sw_t", "sw_u").build())
                .unwrap()
        } else {
            builder.op(ddl::rename_validator("sw_v", "sw_w")).unwrap()
        };
        builder
            .op(ddl::rename_function("sw_f", "sw_g"))
            .unwrap()
            .build()
            .unwrap()
    };
    let dictionaries = pinned_dictionaries();
    let straight = canonical_body_checksum_with(&build(false), &dictionaries).unwrap();
    let swapped = canonical_body_checksum_with(&build(true), &dictionaries).unwrap();
    assert_ne!(
        straight, swapped,
        "swapping two operations with identical metadata must change the checksum"
    );
}

#[test]
fn canonical_bytes_refuse_closed_without_the_pinned_dictionary() {
    use shamir_query_types::admin::types::schema_migration::SchemaMigrationCanonicalError;
    let operations = vec![ddl::create_index("ix", "t")
        .fts(
            scope().as_ref(),
            vec!["a".to_owned()],
            ddl::Tokenizer::Whitespace,
        )
        .unwrap()];
    let set = SchemaMigrationSet::new(vec![build_single(
        &fixture_cases()[0],
        Vec::new(),
        operations,
    )])
    .unwrap();
    // Unpinned repo: refuse closed; a submitted hash is never trusted.
    assert!(matches!(
        set.canonical_bytes(&MigrationDictionaries::new()),
        Err(SchemaMigrationCanonicalError::InvalidModel(message))
            if message.contains("pinned repository dictionary")
    ));
    // Pinned repo but the id is missing from the dictionary: refuse closed.
    let mut empty_dictionary = MigrationDictionaries::new();
    empty_dictionary.pin("main", PinnedFieldDictionary::new());
    assert!(matches!(
        set.canonical_bytes(&empty_dictionary),
        Err(SchemaMigrationCanonicalError::InvalidModel(message))
            if message.contains("missing from the pinned repository dictionary")
    ));
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
